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
};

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

struct Rules {
    full: [Sid; 3],
    access: acl::Access,
}

impl Rules {
    fn read(file: &File) -> io::Result<Option<Self>> {
        if !acl::persistent(file)? {
            return Ok(None);
        }
        let full = [Sid::current()?, Sid::system(), Sid::administrators()];
        let access = acl::read(file)?;
        Ok(full
            .contains(&access.owner)
            .then_some(Self { full, access }))
    }

    fn exposed(&self) -> bool {
        self.access
            .entries
            .iter()
            .any(|e| e.allowed().is_some_and(|(sid, _)| broad(sid)))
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
        keep.sort_by_key(|entry| entry.kind() != 1);
        acl::apply(file, &keep, Scope::FolderOnly)
    }

    fn protect(self, file: &File, directory: bool) -> io::Result<()> {
        let mut keep = Vec::new();
        for entry in self.access.entries {
            if let Some((sid, _)) = entry.allowed()
                && (!directory || entry.flags() & INHERITED != 0)
                && (broad(sid) || self.full.iter().any(|p| p.words() == sid))
            {
                continue;
            }
            keep.push(entry.explicit());
        }
        // Denials must precede grants when inheritance becomes explicit.
        keep.sort_by_key(|entry| entry.kind() != 1);
        let flags = if directory { DOWN } else { 0 };
        for who in self.full {
            if !keep
                .iter()
                .any(|e| e.allowed() == Some((who.words(), FULL)) && e.flags() == flags)
            {
                keep.push(Ace::grant(&who, FULL, flags));
            }
        }
        acl::apply(file, &keep, Scope::Protected)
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
    previous(path).map_or(true, |old| old.is_some_and(|rules| rules.exposed()))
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
    let file = options.open(path)?;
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
        return old.unwrap_or(inherited).protect(file, false);
    }
    if let Some(old) = old {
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

pub(super) fn restrict(path: &Path) -> io::Result<()> {
    if let Some(old) = previous(path)?
        && (!old.access.protected || old.exposed())
    {
        let handle = existing(path, WRITE_DAC)?;
        check(&handle, false)?;
        if let Some(rules) = Rules::read(&handle)? {
            rules.protect(&handle, false)?;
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
        || home.starts_with(path)
        || path.components().any(|p| p == Component::ParentDir)
    {
        return Err(ErrorKind::InvalidInput.into());
    }
    if !local(path)? {
        return Ok(());
    }
    let parts: Vec<_> = path
        .ancestors()
        .take_while(|p| p.file_name().is_some() && !home.starts_with(p))
        .collect();
    let mut held = Vec::with_capacity(parts.len());
    for part in parts.iter().rev() {
        held.push(super::pin_directory_for_read(part)?);
    }
    for parent in parts[1..].iter().rev() {
        let file = existing(parent, 0)?;
        if let Some(old) = Rules::read(&file)?
            && old.access.entries.iter().any(Rules::movable)
        {
            let file = existing(parent, WRITE_DAC)?;
            check(&file, true)?;
            if let Some(current) = Rules::read(&file)? {
                current.hold(&file)?;
            }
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
        && !old.access.protected
    {
        let handle = existing(path, WRITE_DAC)?;
        check(&handle, true)?;
        if let Some(rules) = Rules::read(&handle)?
            && !rules.access.protected
        {
            rules.protect(&handle, true)?;
        }
    }
    Ok(())
}
