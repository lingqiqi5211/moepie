use super::*;

#[test]
fn control_round_trip_leaves_the_first_terminal_byte_unread() {
    let ready = Ready {
        version: VERSION.into(),
        nonce: "a".repeat(43),
        uid: 1001,
        architecture: "x86_64".into(),
        generation: Generation {
            boot_id: "5203e98f-c716-4bbd-9348-d01c77fd383d".into(),
            pid_namespace: 4026531836,
        },
        helper: "/usr/local/bin/moepie".into(),
        program: "/usr/local/bin/claude".into(),
    };
    let mut bytes = encode(&ready).unwrap();
    bytes.extend_from_slice(b"\x1b[200~hello");
    let mut pipe = bytes.as_slice();
    let verified: Ready = read(&mut pipe).unwrap();
    assert_eq!(verified.version, VERSION);
    assert_eq!(verified.nonce, ready.nonce);
    assert_eq!(verified.uid, 1001);
    assert_eq!(verified.generation, ready.generation);
    assert!(verified.generation.valid());
    assert_eq!(pipe, b"\x1b[200~hello");
}

#[test]
fn control_rejects_oversize_truncation_and_unrecognized_fields() {
    let over = ((MAX_RECORD + 1) as u32).to_le_bytes();
    assert!(
        matches!(read::<Stopped>(&mut over.as_slice()), Err(e) if e.kind() == io::ErrorKind::InvalidData)
    );
    let truncated = [10, 0, 0, 0, b'{'];
    assert!(
        matches!(read::<Stopped>(&mut truncated.as_slice()), Err(e) if e.kind() == io::ErrorKind::UnexpectedEof)
    );
    let unknown = encode(&serde_json::json!({"nonce":"unused", "code":0, "other":5})).unwrap();
    assert!(
        matches!(read::<Stopped>(&mut unknown.as_slice()), Err(e) if e.kind() == io::ErrorKind::InvalidData)
    );
}

#[test]
fn legacy_wsl_setting_denies_discovery_on_invalid_values() {
    assert!(settings_allow_wsl(br#"{"noWSLAgents":false,"other":true}"#));
    assert!(settings_allow_wsl(b"{}"));
    for prohibited in [
        br#"{"noWSLAgents":true}"#.as_slice(),
        br#"{"noWSLAgents":null}"#,
        br#"{"noWSLAgents":true,"noWSLAgents":false}"#,
        b"[]",
        b"{",
    ] {
        assert!(!settings_allow_wsl(prohibited));
    }
}

#[test]
fn wsl_lists_accept_utf16_and_utf8_and_prefer_a_running_default() {
    let text = "Other\r\nUbuntu-26.04\r\n开发版\r\n";
    let utf16 = [255, 254]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect::<Vec<_>>();
    let mut names = distros(&utf16).unwrap();
    assert_eq!(names, distros(text.as_bytes()).unwrap());
    prefer_default(&mut names, Some("Ubuntu-26.04"));
    assert_eq!(names, ["Ubuntu-26.04", "Other", "开发版"]);
    prefer_default(&mut names, Some("stopped"));
    assert_eq!(names, ["Ubuntu-26.04", "Other", "开发版"]);
    assert!(distros(b"Other\nother\n").is_none());
    assert!(distros(b"--list\n").is_none());
    assert!(distros(&[255, 254, 65]).is_none());
}

#[test]
fn control_nonce_is_a_single_file_name_component() {
    assert!(valid_nonce(&format!("{}_-", "a".repeat(41))));
    assert!(!valid_nonce(&format!("{}/", "a".repeat(42))));
    assert!(!valid_nonce(&"a".repeat(42)));
}
