//! The Win32 boundary. File policy and path selection live in fs_store.
//! Existing objects are accessed by handle. Directory creation takes a name
//! so Windows can install a protected DACL before the directory is visible.
#![cfg(windows)]

use std::{
    fs::File,
    io::{self, ErrorKind::InvalidData},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{self, null_mut},
};
use windows_sys::Win32::{
    Security::{
        Authorization::{SE_FILE_OBJECT, SetSecurityInfo},
        *,
    },
    Storage::FileSystem::{
        CreateDirectoryW, FILE_ID_INFO, FileIdInfo, GetDriveTypeW, GetFileInformationByHandleEx,
        GetVolumeInformationByHandleW,
    },
    System::{
        LibraryLoader::{
            LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS, SetDefaultDllDirectories,
        },
        SystemServices::{FILE_PERSISTENT_ACLS, SECURITY_DESCRIPTOR_REVISION},
        Threading::{GetCurrentProcess, OpenProcessToken},
        WindowsProgramming::DRIVE_REMOTE,
    },
};

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/windows_descriptor.rs"]
mod tests;

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Call once at process entry, before dispatching helpers. Only System32 and
/// directories explicitly registered with Windows participate in name lookup.
pub fn restrict_dll_search() -> io::Result<()> {
    let flags = LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_USER_DIRS;
    #[allow(unsafe_code)]
    // SAFETY: the API takes only documented flags and retains no Rust data.
    unsafe {
        check(SetDefaultDllDirectories(flags))
    }
}

pub fn remote_drive(letter: u8) -> bool {
    let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
    #[allow(unsafe_code)]
    // SAFETY: root is a NUL-terminated UTF-16 string, borrowed for this call.
    unsafe {
        GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE
    }
}

pub fn persistent(file: &File) -> io::Result<bool> {
    let mut flags = 0;
    #[allow(unsafe_code)]
    // SAFETY: file outlives the call. Only the flags output is requested.
    unsafe {
        check(GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        ))?;
    }
    Ok(flags & FILE_PERSISTENT_ACLS != 0)
}

/// Compare identities only while the corresponding handles are open.
/// ReFS, unlike NTFS, needs all 128 bits of the file identifier.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FileId {
    volume: u64,
    index: [u8; 16],
}

impl FileId {
    pub fn same_volume(self, other: Self) -> bool {
        self.volume == other.volume
    }
}

pub fn file_id(file: &File) -> io::Result<FileId> {
    let mut info = FILE_ID_INFO::default();
    #[allow(unsafe_code)]
    // SAFETY: FileIdInfo writes one FILE_ID_INFO. The borrowed handle and
    // aligned output buffer remain live until the synchronous call returns.
    unsafe {
        check(GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ))?;
    }
    Ok(FileId {
        volume: info.VolumeSerialNumber,
        index: info.FileId.Identifier,
    })
}

/// A revision-one SID, in aligned little-endian words.
#[derive(Clone, PartialEq, Eq)]
pub struct Sid(Vec<u32>);

impl Sid {
    pub fn system() -> Self {
        Self(vec![0x101, 5 << 24, 18])
    }
    pub fn administrators() -> Self {
        Self(vec![0x201, 5 << 24, 32, 544])
    }
    pub fn words(&self) -> &[u32] {
        &self.0
    }

    fn parse(words: &[u32]) -> io::Result<Self> {
        let head = *words.first().ok_or(InvalidData)?;
        let count = (head >> 8) as u8;
        if head as u8 != 1 || count > 15 {
            return Err(InvalidData.into());
        }
        Ok(Self(
            words.get(..count as usize + 2).ok_or(InvalidData)?.to_vec(),
        ))
    }

    pub fn current() -> io::Result<Self> {
        let mut token = null_mut();
        #[allow(unsafe_code)]
        // SAFETY: OpenProcessToken initializes a fresh closeable handle on success.
        // The process pseudo-handle is borrowed, only the token is owned.
        let token = unsafe {
            check(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                &mut token,
            ))?;
            OwnedHandle::from_raw_handle(token)
        };
        #[repr(C)]
        struct User {
            head: TOKEN_USER,
            tail: [u32; SECURITY_MAX_SID_SIZE as usize / 4],
        }
        let mut user = User {
            head: TOKEN_USER::default(),
            tail: [0; 17],
        };
        let mut used = 0;
        #[allow(unsafe_code)]
        // SAFETY: the token is live and User has TOKEN_USER's alignment and
        // room for SECURITY_MAX_SID_SIZE more bytes. The API retains nothing.
        unsafe {
            check(GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ptr::from_mut(&mut user).cast(),
                size_of::<User>() as u32,
                &mut used,
            ))?;
        }
        // Use the returned pointer only as an offset into the owned tail.
        // A null, misaligned or out-of-range pointer cannot be dereferenced.
        let start = user
            .head
            .User
            .Sid
            .addr()
            .checked_sub(user.tail.as_ptr().addr())
            .ok_or(InvalidData)?;
        let end = (used as usize)
            .checked_sub(std::mem::offset_of!(User, tail))
            .ok_or(InvalidData)?;
        if !start.is_multiple_of(4) || used as usize > size_of::<User>() {
            return Err(InvalidData.into());
        }
        Self::parse(user.tail.get(start / 4..end / 4).ok_or(InvalidData)?)
    }
}

/// Only an OS-supplied ACE or an allow entry built from a valid SID can be
/// passed back to Windows. Unknown types, including their payload, are opaque.
#[derive(Clone)]
pub struct Ace(Vec<u32>);

impl Ace {
    pub fn grant(sid: &Sid, mask: u32, flags: u8) -> Self {
        let mut words = vec![
            ((2 + sid.0.len()) as u32 * 4) << 16 | (flags as u32) << 8,
            mask,
        ];
        words.extend_from_slice(&sid.0);
        Self(words)
    }
    pub fn kind(&self) -> u8 {
        self.0[0] as u8
    }
    pub fn denied(&self) -> bool {
        matches!(self.kind(), 1 | 6 | 10 | 12) // deny, object, callback and callback object
    }
    pub fn flags(&self) -> u8 {
        (self.0[0] >> 8) as u8
    }
    pub fn allowed(&self) -> Option<(&[u32], u32)> {
        if self.kind() != 0 {
            return None;
        }
        Some((self.0.get(2..)?, self.0[1]))
    }
    pub fn explicit(mut self) -> Self {
        self.0[0] &= !(INHERITED_ACE << 8);
        self
    }
    pub fn with_rights(&self, mask: u32, flags: u8) -> Self {
        let mut copy = self.clone();
        if self.allowed().is_some() {
            copy.0[0] = (copy.0[0] & 0xffff_00ff) | (flags as u32) << 8;
            copy.0[1] = mask;
        }
        copy
    }
}

pub struct Access {
    pub owner: Sid,
    pub protected: bool,
    /// An absent or NULL DACL grants full access. An empty ACL grants none.
    pub unrestricted: bool,
    pub entries: Vec<Ace>,
}

// SECURITY_DESCRIPTOR_RELATIVE contains byte offsets, never pointers. Read
// owner and DACL using checked word slices, including the variable-size ACEs.
fn at(words: &[u32], offset: u32) -> io::Result<&[u32]> {
    if offset < 20 || !offset.is_multiple_of(4) {
        return Err(InvalidData.into());
    }
    words.get((offset / 4) as usize..).ok_or(InvalidData.into())
}

pub fn read(file: &File) -> io::Result<Access> {
    let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut words = vec![0_u32; 128];
    let mut used = 0;
    loop {
        let size = size_of_val(words.as_slice()) as u32;
        #[allow(unsafe_code)]
        // SAFETY: the file is borrowed and the complete writable buffer is
        // DWORD-aligned. No pointers to its contents survive a resize.
        let result = unsafe {
            GetKernelObjectSecurity(
                file.as_raw_handle(),
                info,
                words.as_mut_ptr().cast(),
                size,
                &mut used,
            )
        };
        if result != 0 {
            break;
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(122) || used <= size || used > 131072 {
            return Err(err);
        }
        words.resize(used.div_ceil(4) as usize, 0);
    }
    parse(&words, used)
}

fn parse(buffer: &[u32], used: u32) -> io::Result<Access> {
    if used < 20 || !used.is_multiple_of(4) {
        return Err(InvalidData.into());
    }
    let words = buffer.get(..used as usize / 4).ok_or(InvalidData)?;
    let control = (words[0] >> 16) as u16;
    let owner = Sid::parse(at(words, words[1])?)?;
    let unrestricted = words[4] == 0 || control & SE_DACL_PRESENT == 0;
    let mut entries = Vec::new();
    if !unrestricted {
        let acl = at(words, words[4])?;
        let bytes = acl.first().ok_or(InvalidData)? >> 16;
        if !bytes.is_multiple_of(4) {
            return Err(InvalidData.into());
        }
        let mut data = acl.get(2..bytes as usize / 4).ok_or(InvalidData)?;
        let count = acl[1] & 65535;
        for _ in 0..count {
            let size = data.first().ok_or(InvalidData)? >> 16;
            if size < 4 || !size.is_multiple_of(4) {
                return Err(InvalidData.into());
            }
            let (entry, tail) = data
                .split_at_checked(size as usize / 4)
                .ok_or(InvalidData)?;
            entries.push(Ace(entry.to_vec()));
            data = tail;
        }
    }
    Ok(Access {
        owner,
        unrestricted,
        entries,
        protected: control & SE_DACL_PROTECTED != 0,
    })
}

pub enum Scope {
    Protected,
    Inherit,
    FolderOnly,
}

fn acl_words(entries: &[Ace]) -> io::Result<Vec<u32>> {
    let mut words = vec![ACL_REVISION_DS, entries.len() as u32];
    for ace in entries {
        if words.len() + ace.0.len() > u16::MAX as usize / 4 {
            return Err(InvalidData.into());
        }
        words.extend_from_slice(&ace.0);
    }
    let bytes = size_of_val(words.as_slice()) as u32;
    words[0] |= bytes << 16;
    Ok(words)
}

/// Create one new directory. Never replace or change an existing directory.
pub fn create_directory(path: &Path, entries: &[Ace]) -> io::Result<()> {
    let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    name.push(0);
    let mut words = acl_words(entries)?;
    let mut sd = SECURITY_DESCRIPTOR {
        Revision: SECURITY_DESCRIPTOR_REVISION as u8,
        Control: SE_DACL_PRESENT | SE_DACL_PROTECTED,
        Dacl: words.as_mut_ptr().cast(),
        ..Default::default()
    };
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::from_mut(&mut sd).cast(),
        bInheritHandle: 0,
    };
    #[allow(unsafe_code)]
    // SAFETY: name is NUL-terminated. The aligned ACL, absolute descriptor
    // and attributes remain live throughout both calls. No pointer is retained.
    unsafe {
        check(IsValidAcl(sd.Dacl))?;
        check(CreateDirectoryW(name.as_ptr(), &attributes))
    }
}

pub fn apply(file: &File, entries: &[Ace], scope: Scope) -> io::Result<()> {
    let mut words = acl_words(entries)?;
    let acl = words.as_mut_ptr().cast::<ACL>();
    let how = DACL_SECURITY_INFORMATION
        | match scope {
            Scope::Inherit => UNPROTECTED_DACL_SECURITY_INFORMATION,
            _ => PROTECTED_DACL_SECURITY_INFORMATION,
        };
    #[allow(unsafe_code)]
    // SAFETY: words owns the full aligned ACL, with length and count derived
    // from the opaque entries. Neither call retains the ACL or file handle.
    unsafe {
        check(IsValidAcl(acl))?;
        if matches!(scope, Scope::FolderOnly) {
            let mut sd = SECURITY_DESCRIPTOR {
                Revision: SECURITY_DESCRIPTOR_REVISION as u8,
                Control: SE_DACL_PRESENT | SE_DACL_PROTECTED,
                Dacl: acl,
                ..Default::default()
            };
            return check(SetKernelObjectSecurity(
                file.as_raw_handle(),
                how,
                ptr::from_mut(&mut sd).cast(),
            ));
        }
        let error = SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            how,
            null_mut(),
            null_mut(),
            acl,
            null_mut(),
        );
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
    }
    Ok(())
}
