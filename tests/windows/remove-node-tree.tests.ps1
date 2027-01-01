# The installer's Remove-NodeTree on real NTFS access lists (#4697): a paired node's key is private
# to the service's account, so an administrator may delete it through its folder but may not change
# its attributes. The function is taken from install.ps1 as it stands.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\remove-node-tree.tests.ps1
#
# It works in a new folder under TEMP and needs no elevation. Plain PowerShell 5.1, no Pester.
# It turns the backup and restore privileges of its own process off, where the token holds them.
param([string]$Script)
$ErrorActionPreference = "Stop"
if (-not $Script) { $Script = Join-Path $PSScriptRoot "..\..\install.ps1" }

function Check([string]$Name, $Actual, $Expected) {
    if ("$Actual" -cne "$Expected") { throw "FAIL $Name`n   expected: $Expected`n   actual:   $Actual" }
    Write-Host "ok   $Name"
}

$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile((Resolve-Path $Script).Path, [ref]$Tokens, [ref]$Errors)
$Pieces = @($Tree.EndBlock.Statements | Where-Object {
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -eq "Remove-NodeTree"
} | ForEach-Object { $_.Extent.Text })
Check "install.ps1 has the function under test" $Pieces.Count 1
Invoke-Expression ($Pieces -join "`n")

# Windows opens a file with backup intent to set its attributes, so an enabled restore privilege
# passes over any access list, a deny entry included. An administrator's SSH logon has it enabled;
# the console an administrator elevates to run the installer has it disabled, as this process has
# from here on. Disabling takes no elevation and changes nothing outside this process.
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class RagonTestPrivilege {
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    struct State { public int Count; public long Luid; public int Attributes; }
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr process, int access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool LookupPrivilegeValue(string system, string name, out long luid);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool AdjustTokenPrivileges(IntPtr token, bool all, ref State state, int size, IntPtr old, IntPtr length);
    // A privilege the token does not hold is not an error: it is not enabled either.
    public static void Disable(string name) {
        IntPtr token;
        if (!OpenProcessToken(GetCurrentProcess(), 0x28, out token)) throw new Win32Exception();
        try {
            State state = new State();
            state.Count = 1;
            if (!LookupPrivilegeValue(null, name, out state.Luid)) throw new Win32Exception();
            if (!AdjustTokenPrivileges(token, false, ref state, 0, IntPtr.Zero, IntPtr.Zero)) throw new Win32Exception();
        } finally { CloseHandle(token); }
    }
}
'@
[RagonTestPrivilege]::Disable("SeBackupPrivilege")
[RagonTestPrivilege]::Disable("SeRestorePrivilege")

$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon tree " + [Guid]::NewGuid().ToString("N"))
$Node = Join-Path $Temp "node"
$Outside = Join-Path $Temp "outside"
$Private = Join-Path $Node "cluster-tls\node.key"
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Private), $Outside | Out-Null
try {
    Set-Content -LiteralPath $Private -Value "key"
    Set-Content -LiteralPath (Join-Path $Node "read-only") -Value "old"
    (Get-Item -LiteralPath (Join-Path $Node "read-only")).IsReadOnly = $true
    Set-Content -LiteralPath (Join-Path $Outside "kept") -Value "kept"
    & "$env:SystemRoot\System32\cmd.exe" /c mklink /J (Join-Path $Node "link") $Outside | Out-Null
    # As ragon-rs/supervisor/src/private_file.rs leaves it: one account named, nothing inherited.
    # LOCAL SERVICE (LS) stands for the service's account: nobody running this test is it. The list is
    # set whole: icacls /inheritance:r takes away inherited entries only, and in GitHub's TEMP the
    # new file holds entries of its own for the administrators and the runner's account (#6617).
    $Acl = New-Object Security.AccessControl.FileSecurity
    $Acl.SetSecurityDescriptorSddlForm("D:P(A;;FA;;;LS)", [Security.AccessControl.AccessControlSections]::Access)
    [IO.File]::SetAccessControl($Private, $Acl)
    $Named = [IO.File]::GetAccessControl($Private).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
    Check "the private file is closed" (@($Named | ForEach-Object { $_.IdentityReference.Value }) -join " ") "S-1-5-19"
    $Refused = $false
    try { [IO.File]::SetAttributes($Private, [IO.FileAttributes]::Normal) } catch [UnauthorizedAccessException] { $Refused = $true }
    catch [Management.Automation.MethodInvocationException] { $Refused = $_.Exception.InnerException -is [UnauthorizedAccessException] }
    Check "its attributes may not be changed here (else this test proves nothing)" $Refused $true

    Remove-NodeTree $Node

    Check "the tree with the private and the read-only file is gone" (Test-Path -LiteralPath $Node) $false
    Check "what a junction in it points to stays" (Test-Path -LiteralPath (Join-Path $Outside "kept")) $true
} finally {
    if (Test-Path -LiteralPath $Private) { & "$env:SystemRoot\System32\icacls.exe" $Private /reset | Out-Null }
    if (Test-Path -LiteralPath (Join-Path $Node "link")) { [IO.Directory]::Delete((Join-Path $Node "link")) }
    Remove-Item -Recurse -Force -LiteralPath $Temp -ErrorAction SilentlyContinue
    Write-Host "fixture left behind: $(Test-Path -LiteralPath $Temp)"
}
