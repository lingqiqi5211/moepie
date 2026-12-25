# Invoked with fixed code and environment arguments. Do not emit commands,
# startup values, process names or user paths, even on failure.
$ErrorActionPreference = 'Stop'
if ($env:M_ACTION -eq 'space') {
    $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($env:M_ROOT))
    $drive.AvailableFreeSpace
    exit 0
}
$name = $env:M_NAME
$run = 'Software\Microsoft\Windows\CurrentVersion\Run'
$stash = 'Software\Moepie\Migration'
$hk = [Microsoft.Win32.Registry]::CurrentUser
function Read-StartupEntry($path) {
    $key = $hk.OpenSubKey($path)
    if ($null -eq $key) {return}
    try {
        $value = $key.GetValue($name, $null, 'DoNotExpandEnvironmentNames')
        if ($null -ne $value) {
            if ($key.GetValueKind($name) -ne 'String') {throw 'Unsupported startup type'}
            return $value
        }
    } finally {$key.Close()}
}
function Get-EntryDigest($value) {
    if ($null -eq $value) {return '-'}
    $sha = [Security.Cryptography.SHA256]::Create()
    try {return [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::Unicode.GetBytes($value))).Replace('-', '')}
    finally {$sha.Dispose()}
}
if ($env:M_ACTION -eq 'read') {
    if ($null -ne (Read-StartupEntry $stash)) {exit 3}
    Get-EntryDigest (Read-StartupEntry $run)
    exit 0
}
# Only the entry that this move set aside, never one that is in use.
if ($env:M_ACTION -eq 'discard') {
    $old = Read-StartupEntry $stash
    if ($null -ne $old) {
        if ((Get-EntryDigest $old) -ne $env:M_SAVED) {exit 9}
        $key = $hk.OpenSubKey($stash, $true)
        try {$key.DeleteValue($name, $false); $key.Flush()} finally {$key.Close()}
    }
    exit 0
}
# The snapshot never supplies an executable or command. The original Run
# value remains in HKCU, outside Run. Leave StartupApproved as it was.
if ($env:M_SAVED -ne '-') {
    $src = $run
    $dest = $stash
    if ($env:M_ACTION -eq 'restore') {$src = $stash; $dest = $run}
    $source = Read-StartupEntry $src
    $target = Read-StartupEntry $dest
    if ($null -ne $target -and (Get-EntryDigest $target) -ne $env:M_SAVED) {exit 4}
    if ($null -ne $source) {
        if ((Get-EntryDigest $source) -ne $env:M_SAVED) {exit 5}
        $key = $hk.CreateSubKey($dest)
        try {$key.SetValue($name, $source, 'String'); $key.Flush()} finally {$key.Close()}
        $key = $hk.OpenSubKey($src, $true)
        try {$key.DeleteValue($name, $false)} finally {$key.Close()}
    } elseif ($null -eq $target) {exit 6}
} elseif ($null -ne (Read-StartupEntry $run)) {exit 7}
if ($env:M_ACTION -eq 'restore') {exit 0}
# Request a graceful close only for this installation and user session.
# A hidden tray, another install, or a writer without a window can refuse.
$session = [Diagnostics.Process]::GetCurrentProcess().SessionId
$targets = @(Get-Process -Name magpie,moepie -ErrorAction SilentlyContinue | Where-Object {
    $_.Id -ne [int]$env:M_SELF -and $_.SessionId -eq $session -and $_.Path -and
    [IO.Path]::GetDirectoryName($_.Path) -eq $env:M_BASE
})
foreach ($app in $targets) {if (!$app.HasExited) {[void]$app.CloseMainWindow()}}
# One deadline for all of them, inside the caller's 30 seconds.
$until = [DateTime]::UtcNow.AddSeconds(25)
foreach ($app in $targets) {
    $left = [int][Math]::Max(0, ($until - [DateTime]::UtcNow).TotalMilliseconds)
    if (!$app.WaitForExit($left)) {exit 8}
}
