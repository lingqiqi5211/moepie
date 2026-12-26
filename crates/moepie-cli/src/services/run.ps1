# The shell receives fixed source only. Startup commands are registry values.
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$hk = [Microsoft.Win32.Registry]::CurrentUser
$run = 'Software\Microsoft\Windows\CurrentVersion\Run'
$approved = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'
$name = $env:M_NAME
if ($env:M_ACTION -eq 'cleanup') {
    $base = 'Software\Classes\magpie'
    $key = $hk.OpenSubKey($base + '\shell\open\command')
    if ($null -eq $key) { exit 0 }
    $cmd = $key.GetValue('', '', 'DoNotExpandEnvironmentNames')
    $key.Close()
    if ($cmd -like '"*"*' -and $cmd.Split('"')[1] -eq $env:M_VALUE) {
        foreach ($suffix in '\shell\open\command', '\shell\open', '\shell', '\DefaultIcon', '') {
            $hk.DeleteSubKey($base + $suffix, $false)
        }
    }
    exit 0
}
if ($env:M_ACTION -in 'read', 'stored') {
    $key = $hk.OpenSubKey($run)
    if ($null -eq $key) { exit 0 }
    $cmd = $key.GetValue($name, '', 'DoNotExpandEnvironmentNames')
    $key.Close()
    if ($env:M_ACTION -eq 'stored') { [Console]::Write($cmd); exit 0 }
    # Only an explicit odd first byte in a binary value means disabled.
    try {
        $key = $hk.OpenSubKey($approved)
        if ($null -ne $key) {
            try { $state = $key.GetValue($name) } finally { $key.Close() }
            if ($state -is [byte[]] -and $state.Length -gt 0 -and ($state[0] -band 1)) { exit 0 }
        }
    } catch {
        # A missing or inaccessible Task Manager marker leaves Run effective.
    }
    [Console]::Write($cmd)
    exit 0
}
if ($env:M_ACTION -eq 'write') {
    $key = $hk.CreateSubKey($run)
    $key.SetValue($name, $env:M_VALUE, 'String')
    $key.Close()
    $key = $hk.OpenSubKey($approved, $true)
    if ($null -ne $key) { $key.DeleteValue($name, $false); $key.Close() }
} elseif ($env:M_ACTION -eq 'remove') {
    $key = $hk.OpenSubKey($run, $true)
    if ($null -ne $key) { $key.DeleteValue($name, $false); $key.Close() }
} else { exit 2 }
