#Requires -Version 5.1
[CmdletBinding(DefaultParameterSetName='Store')]
param([Parameter(ParameterSetName='Undo')][switch]$Undo,
      [Parameter(ParameterSetName='Status')][switch]$Status)

$ErrorActionPreference = 'Stop'
$record = 'search-test-keys.json'

# Use the in-box framework overload that applies the ACL at file creation.
if ($PSVersionTable.PSEdition -eq 'Core') {
    $flags = @()
    if ($Undo) { $flags += '-Undo' }
    if ($Status) { $flags += '-Status' }
    & "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -File $PSCommandPath @flags
    exit $LASTEXITCODE
}

function Assert-RealDirectory([string]$Path) {
    $info = [IO.DirectoryInfo]::new($Path)
    if (-not $info.Exists -or ($info.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Invalid store directory.'
    }
}

function Get-ServiceSid {
    # showsid also works before the I2 service is installed.
    $out = & "$env:SystemRoot\System32\sc.exe" showsid ragon-node
    $match = [regex]::Match(($out -join ' '), 'S-1-5-80-(?:[0-9]+-){4}[0-9]+')
    if ($LASTEXITCODE -ne 0 -or -not $match.Success) { throw 'Service identity unavailable.' }
    return [Security.Principal.SecurityIdentifier]::new($match.Value)
}

function New-StoreAcl($OwnerSid, $ServiceSid, [switch]$Directory) {
    if ($Directory) {
        $acl = [Security.AccessControl.DirectorySecurity]::new()
        $read = [Security.AccessControl.FileSystemRights]::ReadAndExecute
    } else {
        $acl = [Security.AccessControl.FileSecurity]::new()
        $read = [Security.AccessControl.FileSystemRights]::Read
    }
    $acl.SetOwner($OwnerSid)
    $acl.SetAccessRuleProtection($true, $false)
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($OwnerSid, 'FullControl', 'Allow'))
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($ServiceSid, $read, 'Allow'))
    return $acl
}

# A protected file DACL cannot prevent a principal with delete-child rights
# on the parent from replacing the record or its containing directory.
function Assert-StoreAccess($Path, $OwnerSid, $ServiceSid, [switch]$Parent) {
    $acl = [IO.Directory]::GetAccessControl($Path)
    $trusted = @($OwnerSid.Value, $ServiceSid.Value, 'S-1-5-18', 'S-1-5-32-544')
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) {
        throw 'Untrusted store owner.'
    }
    $rights = [Security.AccessControl.FileSystemRights]'DeleteSubdirectoriesAndFiles, Delete, ChangePermissions, TakeOwnership'
    if (-not $Parent) {
        $rights = $rights -bor [Security.AccessControl.FileSystemRights]'CreateFiles, CreateDirectories'
    }
    foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        if ($rule.AccessControlType -eq 'Allow' -and $rule.IdentityReference.Value -notin $trusted -and
            -not ($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -and
            ($rule.FileSystemRights -band $rights)) { throw 'Unsafe store permissions.' }
    }
}

function Show-Configured {
    $port = if ($env:RAGON_SEARCH_STATUS_PORT) { [int]$env:RAGON_SEARCH_STATUS_PORT } else { 8888 }
    $req = [Net.HttpWebRequest]::Create("http://localhost:$port/config")
    $req.Proxy = $null
    $req.AllowAutoRedirect = $false
    $req.Timeout = 3000
    $response = $req.GetResponse()
    try {
        $reader = [IO.StreamReader]::new($response.GetResponseStream())
        try { $cfg = ($reader.ReadToEnd() | ConvertFrom-Json).configured } finally { $reader.Dispose() }
        foreach ($name in 'brave','yep','google') {
            if ($cfg.$name -isnot [bool]) { throw 'Updated service required.' }
        }
        foreach ($name in 'brave','yep','google') {
            $value = if ($cfg.$name) { 'yes' } else { 'no' }
            "$name configured: $value"
        }
    } finally { $response.Dispose() }
}

function Set-SearchKeys {
    $root = if ($env:RAGON_NODE_DIR) { $env:RAGON_NODE_DIR } else { [IO.Path]::Combine($env:ProgramData, 'Ragon') }
    $dir = [IO.Path]::Combine($root, 'secrets')
    $path = [IO.Path]::Combine($dir, $record)
    if ($Undo -and -not [IO.Directory]::Exists($dir)) { return }
    [void][IO.Directory]::CreateDirectory($root)
    Assert-RealDirectory $root
    $ownerSid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $serviceSid = Get-ServiceSid
    Assert-StoreAccess $root $ownerSid $serviceSid -Parent
    if (-not [IO.Directory]::Exists($dir)) {
        [void][IO.Directory]::CreateDirectory($dir, (New-StoreAcl $ownerSid $serviceSid -Directory))
    }
    Assert-RealDirectory $dir
    Assert-StoreAccess $dir $ownerSid $serviceSid
    if ($Undo) { [IO.File]::Delete($path); return }
    if ([IO.File]::Exists($path)) { throw 'Existing record.' }
    if ([Console]::IsInputRedirected) { throw 'Interactive terminal required.' }

    Add-Type -AssemblyName System.Web.Extensions
    $fields = [ordered]@{'brave'='Brave API key'; 'yep'='Yep API key'; 'google cse'='Google CSE API key'; 'google cse cx'='Google CSE engine ID'}
    $values = [Collections.Generic.Dictionary[string,string]]::new()
    foreach ($name in $fields.Keys) {
        $secure = Read-Host -Prompt $fields[$name] -AsSecureString
        try {
            $ptr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
            try { $value = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($ptr) }
            finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($ptr) }
        } finally { $secure.Dispose() }
        if ($value -cnotmatch '\A[!-~]{1,512}\z') { throw 'Invalid input.' }
        $values.Add($name, $value)
    }
    $data = [Text.Encoding]::UTF8.GetBytes([Web.Script.Serialization.JavaScriptSerializer]::new().Serialize($values))
    $temp = [IO.Path]::Combine($dir, '.search-' + [Guid]::NewGuid().ToString('N'))
    $created = $false
    try {
        $acl = New-StoreAcl $ownerSid $serviceSid
        $stream = [IO.FileStream]::new($temp, [IO.FileMode]::CreateNew, [Security.AccessControl.FileSystemRights]::Write, [IO.FileShare]::None, 4096, [IO.FileOptions]::None, $acl)
        $created = $true
        try { $stream.Write($data, 0, $data.Length); $stream.Flush($true) }
        finally { $stream.Dispose() }
        [IO.File]::Move($temp, $path) # Same directory, refuses an existing destination.
        $created = $false
    } finally {
        [Array]::Clear($data, 0, $data.Length)
        if ($created) { [IO.File]::Delete($temp) }
    }
    'stored brave/yep/google: ok'
}

try {
    if ($Status) { Show-Configured } else { Set-SearchKeys }
} catch {
    [Console]::Error.WriteLine('Operation failed. Check the terminal, service version, existing record and store permissions.')
    exit 1
}
