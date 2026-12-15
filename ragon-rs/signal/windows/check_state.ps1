# The signed installer provisions the directory. This read-only check runs before
# either the linking CLI or the service opens the Signal key store.
$ErrorActionPreference = 'Stop'
$dir = Get-Item -LiteralPath $env:RAGON_SIGNAL_CHECK_DIR -Force
if (-not $dir.PSIsContainer -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) { exit 1 }
$sid = [Security.Principal.SecurityIdentifier]
$service = ([Security.Principal.NTAccount]'NT SERVICE\ragon-node').Translate($sid).Value
$trusted = @('S-1-5-18', 'S-1-5-32-544', $service)
$acl = Get-Acl -LiteralPath $dir.FullName
if ($acl.GetOwner($sid).Value -notin $trusted) { exit 1 }
$raw = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(), 0)
if ($null -eq $raw.DiscretionaryAcl) { exit 1 }
foreach ($rule in $acl.GetAccessRules($true, $true, $sid)) {
    if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference.Value -notin $trusted) { exit 1 }
}
exit 0
