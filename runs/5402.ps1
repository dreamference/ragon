# est_minutes=2 needs=none platform=windows kit=none scope=platform-specific
# covers: The uninstall's own process list and stop step accept a running ragon-node-night service of the node's folder, and still refuse any other program of that folder. No node is installed.
# Needs an elevated shell and a PC without a ragon-node-night service: it makes one that runs a
# stand-in program from a new folder under TEMP, and removes both.
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Head = $env:RUN_HEAD
$Result = 'FAIL'
$Name = 'ragon-node-night'
$Folder = Join-Path ([IO.Path]::GetTempPath()) "ragon-run-5402-$([guid]::NewGuid().ToString('N'))"
$Owned = $false
$Made = $false
$Other = $null
try {
    if (-not $Head) { $Head = & git -C $Root rev-parse HEAD }
    if ($Head -cnotmatch '^[0-9a-f]{40}$') { throw 'Missing checkout head' }
    $Identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not ([Security.Principal.WindowsPrincipal]$Identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'An elevated shell is needed to make the service' }
    if (Get-Service -Name $Name -ErrorAction SilentlyContinue) { throw "A service $Name is on this PC already; nothing was touched" }

    # The installer's functions, its $Node... names and its own Processes and Hold hooks, as they stand.
    $Tokens = $null; $Errors = $null
    $Tree = [Management.Automation.Language.Parser]::ParseFile((Join-Path $Root 'install.ps1'), [ref]$Tokens, [ref]$Errors)
    if ($Errors.Count) { throw "install.ps1 does not parse: $($Errors[0].Message)" }
    foreach ($Statement in $Tree.EndBlock.Statements) {
        if ($Statement -is [Management.Automation.Language.FunctionDefinitionAst] -or
            ($Statement -is [Management.Automation.Language.AssignmentStatementAst] -and $Statement.Left.Extent.Text -match '^\$Node(Service|Job|Sandbox)')) {
            Invoke-Expression $Statement.Extent.Text
        }
    }
    $Real = @{}
    foreach ($Table in $Tree.FindAll({ param($Node) $Node -is [Management.Automation.Language.HashtableAst] }, $true)) {
        $Keys = @($Table.KeyValuePairs | ForEach-Object { $_.Item1.Extent.Text })
        if ($Keys -notcontains 'Processes' -or $Keys -notcontains 'Hold') { continue }
        foreach ($Pair in $Table.KeyValuePairs) {
            if (@('Processes', 'Hold') -contains $Pair.Item1.Extent.Text) { $Real[$Pair.Item1.Extent.Text] = Invoke-Expression $Pair.Item2.Extent.Text }
        }
    }
    if ($Real.Count -ne 2) { throw 'install.ps1 has no Processes and Hold hooks' }

    # One call that fails over a folder that is there already: only one made here is removed.
    $Native = Add-Type -Name Folder -Namespace Run5402 -PassThru -MemberDefinition '[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] public static extern bool CreateDirectoryW(string path, IntPtr security);'
    if (-not $Native::CreateDirectoryW($Folder, [IntPtr]::Zero)) { throw "$Folder was not made (Windows error $([Runtime.InteropServices.Marshal]::GetLastWin32Error()))" }
    $Owned = $true
    $Bin = Join-Path $Folder 'current\bin'
    New-Item -ItemType Directory -Force -Path $Bin, (Join-Path $Folder 'web') | Out-Null
    $Program = Join-Path $Bin 'ragon.exe'
    Add-Type -ReferencedAssemblies System.ServiceProcess -OutputType ConsoleApplication -OutputAssembly $Program -TypeDefinition @'
public class StandIn : System.ServiceProcess.ServiceBase {
    public static void Main(string[] args) {
        if (args.Length > 0) System.Threading.Thread.Sleep(120000);
        else Run(new StandIn());
    }
}
'@
    New-Service -Name $Name -BinaryPathName "`"$Program`"" -StartupType Manual | Out-Null
    $Made = $true
    Start-Service -Name $Name
    $Service = Get-CimInstance Win32_Service -Filter "Name='$Name'"
    if (-not $Service.ProcessId) { throw 'The stand-in service does not run' }

    $Me = $Identity.User.Value
    $Web = Join-Path $Folder 'web'
    $Paths = @{ Root = $Folder }
    $Hooks = @{
        Processes = $Real.Processes; Hold = $Real.Hold
        Sid = { param($Account) }; Me = { $Me }; WebState = { $Web }; WebTask = { }
    }

    # What -Uninstall does first. It throws "... Nothing was removed." over a program it does not know.
    Stop-NodeProcesses $Paths $Hooks
    Write-Host "ok   the running $Name does not stop the uninstall"
    if ((Get-Service -Name $Name).Status -ne 'Running') { throw "$Name was ended by the check of the folder" }

    $Other = Start-Process -FilePath $Program -ArgumentList 'sleep' -PassThru -WindowStyle Hidden
    $Refusal = ''
    try { Stop-NodeProcesses $Paths $Hooks } catch { $Refusal = $_.Exception.Message }
    if ($Refusal -notlike "*process $($Other.Id) *Nothing was removed.*") { throw "A program of the folder that is no service did not stop the uninstall: $Refusal" }
    if ($Refusal -like "*process $($Service.ProcessId) *") { throw "The refusal names the service's process: $Refusal" }
    Write-Host 'ok   another program of the folder still stops it'
    $Result = 'PASS'
} catch {
    Write-Host "Proof failed: $_"
} finally {
    if ($Other -and -not $Other.HasExited) { $Other.Kill(); $Other.WaitForExit() }
    if ($Made) {
        & sc.exe stop $Name | Out-Null
        & sc.exe delete $Name | Out-Null
        for ($Try = 0; $Try -lt 100 -and (Get-Service -Name $Name -ErrorAction SilentlyContinue); $Try++) { Start-Sleep -Milliseconds 300 }
        if (Get-Service -Name $Name -ErrorAction SilentlyContinue) { Write-Host "Proof failed: the service $Name stays"; $Result = 'FAIL' }
    }
    if ($Owned) {
        for ($Try = 0; $Try -lt 100 -and (Test-Path -LiteralPath $Folder); $Try++) {
            Remove-Item -LiteralPath $Folder -Recurse -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $Folder) { Start-Sleep -Milliseconds 300 }
        }
        if (Test-Path -LiteralPath $Folder) { Write-Host "Proof failed: $Folder stays"; $Result = 'FAIL' }
    }
}
Write-Output "RUN-RESULT issue=5402 result=$Result platform=windows head=$Head needs=none"
exit [int]($Result -ne 'PASS')
