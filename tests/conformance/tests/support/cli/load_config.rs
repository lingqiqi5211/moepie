//! Read the linker result from the CLI that the conformance test will start.
use std::{fs::File, os::windows::fs::FileExt, path::Path};

pub(super) fn dependent_load_flags(binary: &Path) -> u16 {
    let file = File::open(binary).unwrap();
    let dword = |offset: u64| {
        let mut buf = [0; 4];
        assert_eq!(file.seek_read(&mut buf, offset).unwrap(), buf.len());
        u64::from(u32::from_le_bytes(buf))
    };
    let word = |offset| dword(offset) as u16;
    let pe = dword(0x3c);
    assert_eq!(dword(pe), 0x4550);
    let optional = pe + 24;
    // IMAGE_OPTIONAL_HEADER data directories and IMAGE_LOAD_CONFIG_DIRECTORY
    // DependentLoadFlags have different offsets in PE32 and PE32+.
    let (directories, flags) = match word(optional) {
        0x10b => (96, 54),
        0x20b => (112, 78),
        other => panic!("unexpected PE format {other:#x}"),
    };
    let config = optional + directories + 10 * 8;
    let rva = dword(config);
    assert!(dword(config + 4) >= flags + 2);
    let sections = optional + u64::from(word(pe + 20));
    for i in 0..u64::from(word(pe + 6)) {
        let section = sections + 40 * i;
        let Some(offset) = rva.checked_sub(dword(section + 12)) else {
            continue;
        };
        if offset + flags + 2 <= dword(section + 16) {
            let start = dword(section + 20) + offset;
            assert!(dword(start) >= flags + 2);
            return word(start + flags);
        }
    }
    panic!("CLI has no load configuration in a file-backed section");
}
