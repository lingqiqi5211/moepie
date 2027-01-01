//! Windows policy for private files and application-owned directories.
//! Resolve links in the caller when they form part of its public contract.
//! Security queries and updates use the opened object, never its name.
use super::Access;
use moepie_win_acl::{self as acl, Ace, Scope, Sid};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, Prefix},
    time::{Duration, Instant},
};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/windows_volume.rs"]
mod tests;

const INHERITED: u8 = 0x10;
const INHERIT_ONLY: u8 = 8;
const DOWN: u8 = 3; // object and container inheritance
const NO_PROPAGATE: u8 = 4;
const GENERIC_ALL: u32 = 0x1000_0000;
const MAY_MOVE: u32 = 0x10000 | WRITE_DAC | 0x80000 | GENERIC_ALL | 0x40;
const FULL: u32 = 0x1f01ff;
const READ_CONTROL: u32 = 0x20000;
const WRITE_DAC: u32 = 0x40000;
const NO_FOLLOW: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;

fn local(path: &Path) -> io::Result<bool> {
    let absolute = std::path::absolute(path)?;
    let Some(Component::Prefix(prefix)) = absolute.components().next() else {
        return Err(ErrorKind::InvalidInput.into());
    };
    Ok(match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => false,
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => !acl::remote_drive(letter),
        _ => true,
    })
}

// SID revision and subauthority count occupy the low bytes of the first
// word. The 48-bit authority is big-endian, the following RIDs little-endian.
fn broad(sid: &[u32]) -> bool {
    let [header, authority, ids @ ..] = sid else {
        return false;
    };
    if *header != 1 + ((ids.len() as u32) << 8) {
        return false;
    }
    matches!(
        (authority.swap_bytes(), ids),
        (1, [0])
            | (2, [0 | 1])
            | (5, [2 | 3 | 4 | 7 | 11 | 13 | 14 | 15 | 113])
            | (5, [32, 545..=547])
            | (15, [2, 1 | 2])
            | (5, [21, _, _, _, 513..=515])
    )
}

fn unsupported(e: &io::Error) -> bool {
    // Some virtual volume drivers do not implement the volume flags query.
    matches!(e.raw_os_error(), Some(1 | 50)) || e.kind() == ErrorKind::Unsupported
}

fn private_principals() -> io::Result<[Sid; 3]> {
    Ok([Sid::current()?, Sid::system(), Sid::administrators()])
}

/// Install the filtered template before any staging data becomes visible.
/// A directory created without a template is private to the three principals.
pub(crate) fn create_private_dir(path: &Path, template: Option<&Path>) -> io::Result<()> {
    if !local(path)? {
        return fs::create_dir(path);
    }
    let path = std::path::absolute(path)?;
    let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
    // Canonicalizing the parent also supplies the extended prefix for long names.
    let parent = path
        .parent()
        .ok_or(ErrorKind::InvalidInput)?
        .canonicalize()?;
    if !local(&parent)? {
        return fs::create_dir(&path);
    }
    let volume = OpenOptions::new()
        .access_mode(0x80)
        .custom_flags(BACKUP_SEMANTICS)
        .open(&parent)?;
    match acl::persistent(&volume) {
        Ok(true) => (),
        Ok(false) => return fs::create_dir(&path),
        Err(e) if unsupported(&e) => return fs::create_dir(&path),
        Err(e) => return Err(e),
    }
    let entries = match template {
        Some(root) => template_entries(root)?,
        None => Vec::new(),
    };
    let entries = protected_entries(entries, private_principals()?, Target::Staging);
    acl::create_directory(&parent.join(name), &entries)
}

fn template_entries(root: &Path) -> io::Result<Vec<Ace>> {
    // Read only. The owner check in Rules::read applies when changing an
    // existing object, not when copying named exceptions into a new one.
    let read = existing(root, 0).and_then(|file| {
        check(&file, true)?;
        acl::read(&file)
    });
    match read {
        Ok(access) => Ok(access.entries), // No entries for a NULL DACL.
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

enum Target {
    File,
    ExistingDirectory,
    Staging,
}

fn protected_entries(entries: Vec<Ace>, full: [Sid; 3], target: Target) -> Vec<Ace> {
    let mut keep = Vec::new();
    for entry in entries {
        // Only existing directories keep explicit grants to general groups.
        if let Some((sid, _)) = entry.allowed()
            && (!matches!(target, Target::ExistingDirectory) || entry.flags() & INHERITED != 0)
            && (broad(sid) || full.iter().any(|p| p.words() == sid))
        {
            continue;
        }
        keep.push(entry.explicit());
    }
    // Denials must precede grants when inheritance becomes explicit.
    keep.sort_by_key(|entry| !entry.denied());
    let flags = if matches!(target, Target::File) {
        0
    } else {
        DOWN
    };
    for who in full {
        if !keep
            .iter()
            .any(|e| e.allowed() == Some((who.words(), FULL)) && e.flags() == flags)
        {
            keep.push(Ace::grant(&who, FULL, flags));
        }
    }
    keep
}

struct Rules {
    full: [Sid; 3],
    access: acl::Access,
}

impl Rules {
    fn read(file: &File) -> io::Result<Option<Self>> {
        match acl::persistent(file) {
            Ok(true) => (),
            Ok(false) => return Ok(None),
            Err(e) if unsupported(&e) => return Ok(None),
            Err(e) => return Err(e),
        }
        let full = private_principals()?;
        let access = acl::read(file)?;
        Ok(full
            .contains(&access.owner)
            .then_some(Self { full, access }))
    }

    fn exposed(&self, directory: bool) -> bool {
        self.access.unrestricted
            || self.access.entries.iter().any(|e| {
                (!directory || e.flags() & INHERITED != 0)
                    && e.allowed().is_some_and(|(sid, _)| broad(sid))
            })
    }

    // Only inherited grants to general groups can be narrowed on an
    // ancestor. Explicit grants and the rights of its children stay intact.
    fn movable(entry: &Ace) -> bool {
        entry.flags() & (INHERITED | INHERIT_ONLY) == INHERITED
            && entry
                .allowed()
                .is_some_and(|(sid, mask)| mask & MAY_MOVE != 0 && broad(sid))
    }

    fn hold(self, file: &File) -> io::Result<()> {
        if !self.access.entries.iter().any(Self::movable) {
            return Ok(());
        }
        let mut keep = vec![Ace::grant(&self.full[0], FULL, 0)];
        for entry in self.access.entries {
            if !Self::movable(&entry) {
                keep.push(entry.explicit());
                continue;
            }
            let (_, mask) = entry.allowed().ok_or(ErrorKind::InvalidData)?;
            let mut rights = mask & !MAY_MOVE;
            if mask & GENERIC_ALL != 0 {
                rights |= 0xe000_0000; // GENERIC_READ | GENERIC_WRITE | GENERIC_EXECUTE
            }
            let flags = entry.flags() & !INHERITED;
            if rights != 0 {
                keep.push(entry.with_rights(rights, flags & !(DOWN | NO_PROPAGATE)));
            }
            if flags & DOWN != 0 {
                keep.push(entry.with_rights(mask, flags | INHERIT_ONLY));
            }
        }
        keep.sort_by_key(|entry| !entry.denied());
        acl::apply(file, &keep, Scope::FolderOnly)
    }

    fn protect(self, file: &File, target: Target) -> io::Result<()> {
        let entries = protected_entries(self.access.entries, self.full, target);
        acl::apply(file, &entries, Scope::Protected)
    }
}

pub(super) fn check_file(file: &File) -> io::Result<()> {
    check(file, false)
}

fn check(file: &File, directory: bool) -> io::Result<()> {
    let info = file.metadata()?;
    if info.file_attributes() & 0x400 != 0 || info.is_dir() != directory {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

fn existing(path: &Path, rights: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(READ_CONTROL | 0x80 | rights)
        .custom_flags(BACKUP_SEMANTICS | NO_FOLLOW)
        .open(path)
}

fn previous(path: &Path) -> io::Result<Option<Rules>> {
    if !local(path)? {
        return Ok(None);
    }
    match existing(path, 0) {
        Ok(handle) => {
            check(&handle, false)?;
            Rules::read(&handle)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub(super) fn exposed(path: &Path) -> bool {
    // A failed inspection cannot justify skipping a private replacement.
    previous(path).map_or(true, |old| old.is_some_and(|rules| rules.exposed(false)))
}

/// An exclusive CREATE_NEW. No data is written until the handle's DACL is
/// ready. The caller owns cleanup and closes the handle before publication.
pub(super) fn create(path: &Path, replaces: Option<&Path>, access: Access) -> io::Result<File> {
    let here = local(path)?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(NO_FOLLOW);
    if here {
        // GENERIC_READ | GENERIC_WRITE plus the right to set the new DACL.
        options.access_mode(0xc000_0000 | WRITE_DAC);
    }
    let file = match options.open(path) {
        // Retry an unsupported access mask, never a denial. initialize still
        // enforces the full policy on a volume that actually supports ACLs.
        Err(e) if here && (unsupported(&e) || e.kind() == ErrorKind::InvalidInput) => {
            options.access_mode(0xc000_0000).open(path)?
        }
        result => result?,
    };
    if here && let Err(error) = initialize(&file, replaces, access) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(file)
}

fn initialize(file: &File, replaces: Option<&Path>, access: Access) -> io::Result<()> {
    check(file, false)?;
    let Some(inherited) = Rules::read(file)? else {
        return Ok(());
    };
    let old = replaces.map(previous).transpose()?.flatten();
    if access == Access::Private {
        return old.unwrap_or(inherited).protect(file, Target::File);
    }
    // A NULL DACL has no explicit permissions to copy. A shared replacement
    // takes the directory's defaults in this case, as in 0.1.x.
    if let Some(old) = old.filter(|rules| !rules.access.unrestricted) {
        let mut entries = old.access.entries;
        if old.access.protected {
            return acl::apply(file, &entries, Scope::Protected);
        }
        entries.retain(|e| e.flags() & INHERITED == 0);
        if !entries.is_empty() {
            acl::apply(file, &entries, Scope::Inherit)?;
        }
    }
    Ok(())
}

// A lock or append handle must continue to admit concurrent opens. Reserve
// new files exclusively, then let the caller use its normal sharing protocol.
pub(super) fn reserve(path: &Path) -> io::Result<bool> {
    match create(path, None, Access::Private) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn wait_for_creator(
    wait: Duration,
    open: impl Fn() -> io::Result<File>,
) -> io::Result<File> {
    let start = Instant::now();
    loop {
        match open() {
            Err(e) if super::atomic::is_sharing_violation(&e) => {
                let left = wait.saturating_sub(start.elapsed());
                if left.is_zero() {
                    return Err(ErrorKind::TimedOut.into());
                }
                std::thread::sleep(left.min(Duration::from_millis(5)));
            }
            result => return result,
        }
    }
}

pub(super) fn restrict(path: &Path) -> io::Result<()> {
    if let Some(old) = previous(path)?
        && (!old.access.protected || old.exposed(false))
    {
        let handle = existing(path, WRITE_DAC)?;
        check(&handle, false)?;
        if let Some(rules) = Rules::read(&handle)? {
            rules.protect(&handle, Target::File)?;
        }
    }
    Ok(())
}

// Compare components without resolving directory links. A verbatim disk
// prefix and a plain one name the same drive, even with different casing.
fn same_part(a: Component<'_>, b: Component<'_>) -> bool {
    match (a, b) {
        (Component::Prefix(a), Component::Prefix(b)) => match (a.kind(), b.kind()) {
            (
                Prefix::Disk(x) | Prefix::VerbatimDisk(x),
                Prefix::Disk(y) | Prefix::VerbatimDisk(y),
            ) => x.eq_ignore_ascii_case(&y),
            _ => a == b,
        },
        (Component::Normal(a), Component::Normal(b)) => {
            a == b || a.to_string_lossy().to_uppercase() == b.to_string_lossy().to_uppercase()
        }
        _ => a == b,
    }
}

fn pin(part: &Path) -> io::Result<File> {
    match super::pin_directory_for_read(part) {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            // A traverse-only parent need not be listable. Request execute
            // access so Windows still enforces the no-delete share mode.
            let file = OpenOptions::new()
                .access_mode(0x20 | 0x80) // FILE_TRAVERSE | FILE_READ_ATTRIBUTES
                .share_mode(3)
                .custom_flags(BACKUP_SEMANTICS | NO_FOLLOW)
                .open(part)?;
            check(&file, true)?;
            Ok(file)
        }
        result => result,
    }
}

// The caller may supply a profile that has not been created yet. Its
// existing parents still delimit the area we must leave alone. Pin from the
// drive root down, including shared components, before opening any child.
fn pin_chain(path: &Path, allow_missing: bool) -> io::Result<Vec<(&Path, File)>> {
    let parts: Vec<_> = path.ancestors().collect();
    let mut held = Vec::with_capacity(parts.len());
    for part in parts.into_iter().rev() {
        match pin(part) {
            Ok(handle) => held.push((part, handle)),
            Err(e) if allow_missing && !held.is_empty() && e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    Ok(held)
}

// A short name, a verbatim prefix or another drive letter may change the
// spelling or depth of a shared directory. Only compare the pinned objects.
fn first_private(path: &[(&Path, File)], home: &[(&Path, File)]) -> io::Result<usize> {
    let protected = home
        .iter()
        .map(|(_, file)| acl::file_id(file))
        .collect::<io::Result<Vec<_>>>()?;
    for (i, (_, file)) in path.iter().enumerate().rev() {
        let id = acl::file_id(file)?;
        if protected.contains(&id) {
            if i + 1 == path.len() {
                return Err(ErrorKind::InvalidInput.into());
            }
            return Ok(i + 1);
        }
        // A substituted drive may hide the common ancestor. On the same
        // volume, no overlap means we cannot establish a safe boundary.
        if i == 0 && protected.first().is_some_and(|root| root.same_volume(id)) {
            return Err(ErrorKind::InvalidInput.into());
        }
    }
    Ok(1) // Different volumes. Never narrow permissions on a drive root.
}

fn hold_above(path: &Path) -> io::Result<()> {
    let file = existing(path, 0)?;
    check(&file, true)?;
    if let Some(old) = Rules::read(&file)?
        && old.access.entries.iter().any(Rules::movable)
    {
        let file = existing(path, WRITE_DAC)?;
        check(&file, true)?;
        if let Some(current) = Rules::read(&file)? {
            current.hold(&file)?;
        }
    }
    Ok(())
}

/// Secure the selected application directory after it exists. The profile
/// and its parents are outside the application's directory tree. Hold each
/// lower component open without delete sharing until the update is done.
pub fn protect_root(path: &Path, home: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || !home.is_absolute()
        || path.file_name().is_none()
        || path
            .components()
            .chain(home.components())
            .any(|p| matches!(p, Component::ParentDir | Component::CurDir))
    {
        return Err(ErrorKind::InvalidInput.into());
    }
    let common = path
        .components()
        .zip(home.components())
        .take_while(|&(a, b)| same_part(a, b))
        .count();
    let depth = path.components().count() - common;
    if depth == 0 {
        return Err(ErrorKind::InvalidInput.into());
    }
    // Preserve the lexical check for storage where we never inspect ACLs.
    if !local(path)? {
        return Ok(());
    }
    let held = pin_chain(path, false)?;
    let (_, root) = held.last().ok_or(ErrorKind::InvalidInput)?;
    match acl::persistent(root) {
        Ok(true) => (),
        Ok(false) => return Ok(()),
        Err(e) if unsupported(&e) => return Ok(()),
        Err(e) => return Err(e),
    }
    let profile = if local(home)? {
        pin_chain(home, true)?
    } else {
        Vec::new()
    };
    let start = first_private(&held, &profile)?;
    for (parent, _) in &held[start..held.len() - 1] {
        // Installed parents may be administered by someone else. Inability
        // to narrow one must not prevent protecting the application root.
        if let Err(e) = hold_above(parent)
            && e.kind() != ErrorKind::PermissionDenied
        {
            return Err(e);
        }
    }
    directory(path)
}

/// An application directory gives its children the narrowed permissions.
/// Keep explicit exceptions the user placed on the directory itself.
pub(crate) fn directory(path: &Path) -> io::Result<()> {
    if !local(path)? {
        return Ok(());
    }
    let handle = existing(path, 0)?;
    check(&handle, true)?;
    if let Some(old) = Rules::read(&handle)?
        && old.exposed(true)
    {
        let handle = existing(path, WRITE_DAC)?;
        check(&handle, true)?;
        if let Some(rules) = Rules::read(&handle)?
            && rules.exposed(true)
        {
            rules.protect(&handle, Target::ExistingDirectory)?;
        }
    }
    Ok(())
}
