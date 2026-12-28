use super::*;

#[test]
fn command_builder_keeps_only_the_explicit_launch_inputs() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().join("working directory");
    std::fs::create_dir(&cwd).unwrap();
    let program = env::current_exe().unwrap();
    let args = [
        "argument with spaces".into(),
        r#"two\"quoted\\arguments"#.into(),
        "字".into(),
        "".into(),
    ];
    let command = command(&program, &args, &cwd, |name| match name {
        "HOME" => Some(cwd.as_os_str().into()),
        "TERM" => Some("xterm".into()),
        "ANTHROPIC_API_KEY" | "ComSpec" => {
            panic!("looked up an environment value outside the whitelist")
        }
        _ => None,
    })
    .unwrap();
    assert_eq!(command.get_argv()[0], program.as_os_str());
    assert_eq!(&command.get_argv()[1..], &args);
    assert_eq!(
        command.get_cwd().map(OsString::as_os_str),
        Some(cwd.as_os_str())
    );
    assert_eq!(command.get_env("HOME"), Some(cwd.as_os_str()));
    assert_eq!(command.get_env("TERM"), Some(OsStr::new("xterm")));
    assert_eq!(command.iter_full_env_as_str().count(), 2);
}

#[test]
fn terminal_rejects_invalid_command_and_directory_before_conpty() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path();
    let program = env::current_exe().unwrap();
    for invalid in [
        Path::new(""),
        Path::new("relative.exe"),
        &cwd.join("absent.exe"),
    ] {
        assert_eq!(
            command(invalid, &[], cwd, |_| None).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let file = cwd.join("file");
    std::fs::write(&file, b"synthetic").unwrap();
    for invalid in [Path::new("relative"), &cwd.join("absent"), &file] {
        assert_eq!(
            command(&program, &[], invalid, |_| None)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
