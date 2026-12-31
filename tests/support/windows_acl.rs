use std::{
    path::{Path, PathBuf},
    process::Command,
};

// Use a non-existent account for an explicit grant. No local user or group is created.
pub const NAMED: &str = "S-1-5-21-1-2-3-1234";

pub fn powershell(path: &Path, script: &str) -> String {
    let program = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let result = Command::new(program)
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!("$ErrorActionPreference='Stop'; $p=$env:ACL_TEST_PATH; function ReadRules($path) {{ [IO.File]::GetAccessControl($path,'Access').GetSecurityDescriptorSddlForm('Access') }}; {script}"))
        .env("ACL_TEST_PATH", path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

pub fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    powershell(
        dir.path(),
        r#"
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetSecurityDescriptorSddlForm("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;$me)(A;OICI;FA;;;AU)(A;OICI;FR;;;BU)(A;OICI;FR;;;S-1-5-21-1-2-3-1234)",'Access')
[IO.Directory]::SetAccessControl($p,$acl)
"#,
    );
    dir
}

pub fn rules(path: &Path) -> String {
    powershell(path, "ReadRules $p")
}

pub fn closed(acl: &str) {
    assert!(!acl.contains(";;;AU)") && !acl.contains(";;;BU)"), "{acl}");
    assert!(acl.contains(NAMED), "lost named grant: {acl}");
}
