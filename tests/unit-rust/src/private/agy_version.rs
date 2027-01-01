use super::opens_window;
use std::fs;

fn image(offset: usize, magic: u16, subsystem: u16) -> Vec<u8> {
    let mut bytes = vec![0; offset + 94];
    bytes[..2].copy_from_slice(b"MZ");
    bytes[60..64].copy_from_slice(&(offset as u32).to_le_bytes());
    bytes[offset..offset + 4].copy_from_slice(b"PE\0\0");
    let optional = offset + 24;
    bytes[optional..optional + 2].copy_from_slice(&magic.to_le_bytes());
    bytes[optional + 68..].copy_from_slice(&subsystem.to_le_bytes());
    bytes
}

async fn windowed(bytes: &[u8]) -> bool {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("quoted agy.exe");
    fs::write(&path, bytes).unwrap();
    opens_window(&path).await
}

#[tokio::test]
async fn only_windows_gui_images_are_skipped() {
    for magic in [0x10b, 0x20b] {
        assert!(windowed(&image(128, magic, 2)).await);
        assert!(!windowed(&image(128, magic, 3)).await);
    }
    assert!(!windowed(&image(128, 0x107, 2)).await);
}

#[tokio::test]
async fn invalid_or_unreadable_headers_do_not_block_the_probe() {
    let root = tempfile::tempdir().unwrap();
    assert!(!opens_window(&root.path().join("missing.exe")).await);
    let bytes = image(128, 0x20b, 2);
    for end in [0, 1, 63, 64, 128, 131, 153, bytes.len() - 1] {
        assert!(!windowed(&bytes[..end]).await, "prefix {end}");
    }
    for index in [0, 1, 128, 129, 130, 131] {
        let mut broken = bytes.clone();
        broken[index] ^= 1;
        assert!(!windowed(&broken).await, "signature byte {index}");
    }
    let mut broken = bytes;
    broken[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(!windowed(&broken).await);
}

#[tokio::test]
async fn the_subsystem_must_fit_in_the_first_four_kib() {
    assert!(!windowed(&image(2, 0x10b, 2)).await);
    assert!(windowed(&image(64, 0x10b, 2)).await);
    assert!(windowed(&image(4096 - 94, 0x20b, 2)).await);
    assert!(!windowed(&image(4096 - 93, 0x20b, 2)).await);
}
