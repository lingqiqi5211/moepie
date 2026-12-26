//! Script boundary checks run on all hosts. Windows also exercises an in-memory Run key.
const SCRIPT: &str = include_str!("../../../../crates/moepie-cli/src/services/run.ps1");

#[test]
fn only_an_explicit_binary_marker_disables_a_run_value() {
    let (read, change) = SCRIPT.split_once("if ($env:M_ACTION -eq 'write')").unwrap();
    let marker = read
        .split_once("if ($env:M_ACTION -eq 'stored')")
        .unwrap()
        .1;
    assert!(marker.contains("try {") && marker.contains("catch {"));
    assert!(
        marker.contains("-is [byte[]]")
            && marker.contains(".Length -gt 0")
            && marker.contains("[0] -band 1")
    );
    let (set, remove) = change
        .split_once("elseif ($env:M_ACTION -eq 'remove')")
        .unwrap();
    assert!(
        set.contains("OpenSubKey($approved, $true)") && set.contains("DeleteValue($name, $false)")
    );
    assert!(!remove.contains("$approved"));
}

#[cfg(windows)]
#[tokio::test]
async fn approval_errors_do_not_disable_or_block_removal() {
    use moepie_cli::platform;
    let fake = r#"
class Memory {
    [bool]$approval
    [object]OpenSubKey([string]$key) { return $this.OpenSubKey($key,$false) }
    [object]OpenSubKey([string]$key,[bool]$write) {
        $this.approval = $key.Contains('StartupApproved')
        if ($this.approval -and $env:CASE -eq 'denied') { throw 'restricted' }
        return $this
    }
    [object]CreateSubKey([string]$key) { return $this }
    [void]SetValue([string]$name,[string]$value,[string]$kind) {}
    [void]Close() {}
    [void]DeleteValue([string]$name,[bool]$missing) { [Console]::Write($this.approval) }
    [object]GetValue([string]$name,[string]$fallback,[string]$opt) { return 'run' }
    [object]GetValue([string]$name) {
        switch ($env:CASE) {
            'bad' { return '3' }
            'read-fails' {throw 'read error'}
            'off' {return [byte[]]@(3,0)}
            'on' {return [byte[]]@(2,0)}
            'empty' {return [byte[]]@()}
        }
        return $null
    }
}
$hk = [Memory]::new()
"#;
    let code = SCRIPT.replace("$hk = [Microsoft.Win32.Registry]::CurrentUser", fake);
    assert!(!code.contains("Win32.Registry") && code.contains("[Memory]::new()"));
    for (act, case, ok, expected) in [
        ("read", "denied", true, "run"),
        ("read", "bad", true, "run"),
        ("read", "read-fails", true, "run"),
        ("read", "off", true, ""),
        ("read", "on", true, "run"),
        ("read", "empty", true, "run"),
        ("stored", "off", true, "run"),
        ("remove", "denied", true, "False"),
        ("write", "on", true, "True"),
        ("write", "denied", false, ""),
    ] {
        let out = platform::powershell(&platform::system_root().unwrap(), &code)
            .env("M_ACTION", act)
            .env("M_NAME", "moepie")
            .env("CASE", case)
            .output(std::time::Duration::from_secs(15))
            .await
            .unwrap();
        assert_eq!(
            out.status.success(),
            ok,
            "{act} {case}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected.as_bytes(), "{act} {case}");
    }
}
