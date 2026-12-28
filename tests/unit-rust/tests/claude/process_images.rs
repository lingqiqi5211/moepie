//! A terminal that needs a separate paste for every image, like 0.1.17's
//! TestShimPastesImages. Report the bytes actually opened, not just the path.
use super::program::{FIRST, NEXT};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const FLAG: &str = "synthetic-image-turn";
const REPORT: &str = "synthetic-image-paths";

pub(super) fn enable(root: &Path) {
    fs::write(root.join(FLAG), b"images").unwrap();
}

pub(super) fn enabled(root: &Path) -> bool {
    root.join(FLAG).exists()
}

pub(super) fn content(follow: bool) -> Value {
    let first = if follow { NEXT } else { FIRST };
    json!([
        {"type":"text","text":first},
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"cmVk"}},
        {"type":"text","text":"and [Image #9] still text"},
        {"type":"image","source":{"type":"base64","media_type":"image/gif","data":"Ymx1ZQ=="}},
        {"type":"text","text":"now"}
    ])
}

pub(super) fn raw_input() {
    // The normal text fixture can wait for Enter. This one must read each
    // path before Enter, just like the Windows console relay.
    #[cfg(unix)]
    assert!(
        std::process::Command::new("/bin/stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success()
    );
}

fn byte(input: &mut impl Read) -> u8 {
    let mut byte = [0];
    input.read_exact(&mut byte).unwrap();
    byte[0]
}

fn piece(input: &mut impl Read) -> String {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\x1b[201~") {
        assert!(bytes.len() < 4096);
        bytes.push(byte(input));
    }
    let bytes = bytes.strip_prefix(b"\x1b[200~").unwrap();
    let text = std::str::from_utf8(bytes.strip_suffix(b"\x1b[201~").unwrap()).unwrap();
    text.replace("\r\n", "\n")
}

pub(super) fn receive(root: &Path, input: &mut impl Read, follow: bool) -> Value {
    let cwd = env::current_dir().unwrap().canonicalize().unwrap();
    let mut parts = content(follow);
    let mut paths = Vec::new();
    for (index, part) in parts.as_array_mut().unwrap().iter_mut().enumerate() {
        let piece = piece(input);
        if part["type"] == "text" {
            let expected = part["text"].as_str().unwrap();
            assert!(piece.trim().ends_with(expected), "{index}: {piece:?}");
            assert!(!piece.contains("base64"));
            if index == 2 {
                assert_eq!(piece, "and [Image #9] still text\n");
                print!("{piece}");
                io::stdout().flush().unwrap();
            } else {
                assert!(!piece.contains("[Image #"));
            }
            part["text"] = piece.into();
            continue;
        }
        let path = PathBuf::from(piece);
        assert!(path.is_absolute());
        assert!(path.canonicalize().unwrap().starts_with(&cwd));
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        }
        let (ext, bytes) = if index == 1 {
            ("png", "red")
        } else {
            ("gif", "blue")
        };
        assert_eq!(path.extension().unwrap(), ext);
        assert_eq!(fs::read(&path).unwrap(), bytes.as_bytes());
        paths.push(path);
        let number = if index == 1 { 2 } else { 10 };
        print!("\x1b[32m[Image #{number}]\x1b[0m");
        io::stdout().flush().unwrap();
    }
    assert!(matches!(byte(input), b'\r' | b'\n'));
    fs::write(root.join(REPORT), serde_json::to_vec(&paths).unwrap()).unwrap();
    // Windows Claude Code 2.1.358 collapses the first multi-line paste,
    // numbers the files around literal markers, then appends the images.
    let text = format!(
        "\n\n<pasted_content id=\"5f26\">\n{}</pasted_content id=\"5f26\">\n\n[Image #2] {}[Image #10] {}",
        parts[0]["text"].as_str().unwrap(),
        parts[2]["text"].as_str().unwrap(),
        parts[4]["text"].as_str().unwrap()
    );
    json!([{"type":"text","text":text},parts[1],parts[3]])
}

pub(super) fn assert_cleaned(root: &Path) {
    let paths: Vec<PathBuf> =
        serde_json::from_slice(&fs::read(root.join(REPORT)).unwrap()).unwrap();
    assert_eq!(paths.len(), 2);
    assert_ne!(paths[0], paths[1]);
    for path in paths {
        assert!(path.parent().unwrap().parent().unwrap().is_dir());
        assert!(
            !path.parent().unwrap().try_exists().unwrap(),
            "retained image directory"
        );
        assert!(
            !path.try_exists().unwrap(),
            "retained pasted image {path:?}"
        );
    }
}
