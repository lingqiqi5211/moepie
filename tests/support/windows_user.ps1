function Format-TestAcl {
    param(
        [string]$Sddl,
        [Security.Principal.SecurityIdentifier]$User = [Security.Principal.WindowsIdentity]::GetCurrent().User
    )
    $Sddl = $Sddl.Replace(';' + $User.Value + ')', ';ME)')
    # SDDL can spell the local Administrator's SID as LA, even on a domain member.
    if ($User.Equals([Security.Principal.SecurityIdentifier]::new('LA'))) {
        $Sddl = $Sddl.Replace(';LA)', ';ME)')
    }
    $Sddl
}
