# The web page of a Windows node on a real Windows: `ragon web stop`, the uninstall and the update end
# this account's page and nothing else (tracker #3737 #3741 #3742 #3749 #3786).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\web-page-native.ps1 -Build DIR [-Expect red]
#
# DIR has the three files of one version: ragon.exe, install.ps1, and update-proof.exe, the launcher's test
# program (`cargo test --no-run -p ragon-launcher --lib` for Windows in the Codex export, then the program it
# names; it has ragon-rs/src/node_update/native_proof.rs). Needs an elevated shell. No GPU, and no
# node: it makes two accounts, a folder and tasks with the name of this run, does everything as those
# accounts, and removes them. The node's own folder, service, accounts and tasks are never named, with one
# exception: the Advisor's rows need a service RagonAdvisor, which is made here only when the machine has
# none; where it has one these rows are reported as not proven.
#
# Expected: one `ok` line per row below and the last line `RESULT green: 16 rows` (exit 0). -Expect red, for
# a build from before the repair: the rows marked "red before" fail, last line `RESULT red as expected`.
param(
    [Parameter(Mandatory = $true)][string]$Build,
    [ValidateSet("green", "red")][string]$Expect = "green",
    [string]$Run = [Guid]::NewGuid().ToString("N").Substring(0, 6),
    [switch]$Body
)
$ErrorActionPreference = "Stop"
$Work = Join-Path $env:SystemDrive "ragon-page-proof-$Run"
$Names = @{ A = "ragonpA$Run"; B = "ragonpB$Run" }
$Rows = [ordered]@{
    "lan: refused where nothing is shared, with the step that helps" = ""
    "stop: this account's page ends, with its task and its record" = ""
    "stop: one that may not end it says so and keeps the record" = ""
    "stop: the account that may ends it afterwards, and the record goes" = ""
    "stop: a number given out again is not ended" = "red before"
    "stop: another account's page is not ended" = "red before"
    "uninstall: this account's page and task go, others of the same name stay" = "red before"
    "uninstall: another account's page stops it before anything changes" = "red before"
    "uninstall: a task that cannot be removed stops it before anything changes" = "red before"
    "update: the LAN page comes back from the new version" = ""
    "update: and a second time" = ""
    "update: rolled back, the page comes back from the old version" = ""
    "update: another account's page stops it before anything changes" = "red before"
    "advisor: stopped after an update, which names the other box" = ""
    "advisor: runs again after a rollback" = ""
    "advisor: one that ends after its start is said to be stopped" = "red before"
}

if (-not $Body) {
    if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw "run this from an elevated shell" }
    foreach ($File in "ragon.exe", "update-proof.exe", "install.ps1") { if (-not (Test-Path (Join-Path $Build $File))) { throw "$Build has no $File" } }
    if (Test-Path $Work) { throw "$Work is there already: pass another -Run" }
    $Code = 1
    $Advisor = $false
    try {
        New-Item -ItemType Directory $Work | Out-Null
        # Only the administrators and Windows; the body opens what the accounts need.
        & icacls.exe $Work /inheritance:r /grant "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" /q | Out-Null
        Copy-Item (Join-Path $Build "*") $Work
        Copy-Item $PSCommandPath (Join-Path $Work "body.ps1")
        $Secrets = @{}
        foreach ($Key in "A", "B") {
            $Secrets[$Key] = "aA1-" + [Guid]::NewGuid().ToString("N")
            New-LocalUser -Name $Names[$Key] -Password (ConvertTo-SecureString $Secrets[$Key] -AsPlainText -Force) -Description "Ragon page proof $Run" | Out-Null
            # An administrator may run a task with a password; what runs as B gets no elevated token.
            Add-LocalGroupMember -SID "S-1-5-32-544" -Member $Names[$Key]
        }
        $Secrets | ConvertTo-Json | Set-Content (Join-Path $Work "secrets.json")
        if (-not (Get-Service RagonAdvisor -ErrorAction SilentlyContinue)) {
            $Exe = Join-Path $Work "advisor.exe"
            # Runs until it is stopped; with the file `advisor-ends` beside it, for a second.
            Add-Type -OutputAssembly $Exe -OutputType ConsoleApplication -ReferencedAssemblies System.ServiceProcess -TypeDefinition @"
using System; using System.IO; using System.Threading; using System.ServiceProcess;
class Advisor : ServiceBase {
    static void Main() { Run(new Advisor()); }
    protected override void OnStart(string[] args) {
        if (File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "advisor-ends")))
            new Thread(() => { Thread.Sleep(1000); Stop(); }).Start();
    }
}
"@
            New-Service -Name RagonAdvisor -BinaryPathName "`"$Exe`"" -DisplayName "Ragon page proof $Run" -StartupType Manual | Out-Null
            $Advisor = $true
            Set-Content (Join-Path $Work "advisor-here") ""
        }
        $Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$Work\body.ps1`" -Build `"$Work`" -Expect $Expect -Run $Run -Body"
        $Action = New-ScheduledTaskAction -Execute (Join-Path $PSHOME "powershell.exe") -Argument $Arguments
        $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 15)
        Register-ScheduledTask -TaskName "ragon-page-proof-$Run" -Action $Action -Settings $Settings -User "$env:COMPUTERNAME\$($Names.A)" -Password $Secrets.A -RunLevel Highest | Out-Null
        Start-ScheduledTask -TaskName "ragon-page-proof-$Run"
        $Until = (Get-Date).AddMinutes(15)
        while (-not (Test-Path (Join-Path $Work "code")) -and (Get-Date) -lt $Until) { Start-Sleep -Milliseconds 500 }
        if (Test-Path (Join-Path $Work "log")) { Get-Content (Join-Path $Work "log") | ForEach-Object { Write-Host $_ } }
        if (Test-Path (Join-Path $Work "code")) { $Code = [int](Get-Content (Join-Path $Work "code")) } else { Write-Host "RESULT none: the body did not end" }
    } finally {
        $ErrorActionPreference = "Continue"
        # Everything here has the name of this run.
        Get-ScheduledTask | Where-Object { $_.TaskName -like "ragon-page-proof-$Run*" -or ($_.TaskName -like "Ragon web (*" -and $_.TaskName -match "$Run\)$") } | Unregister-ScheduledTask -Confirm:$false
        if ($Advisor) { & sc.exe stop RagonAdvisor | Out-Null; & sc.exe delete RagonAdvisor | Out-Null }
        Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith("$Work\", [StringComparison]::OrdinalIgnoreCase) } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
        Start-Sleep -Seconds 2
        foreach ($Name in $Names.Values) {
            $User = Get-LocalUser -Name $Name -ErrorAction SilentlyContinue
            if (-not $User) { continue }
            Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq $User.SID.Value } | Remove-CimInstance
            Remove-LocalUser -Name $Name
        }
        # The link first: what it leads to goes with the folder.
        if (Test-Path "$Work\link\bin") { [IO.Directory]::Delete("$Work\link\bin") }
        Remove-Item -Recurse -Force $Work
        foreach ($Left in @($Work) + @($Names.Values | Where-Object { Get-LocalUser -Name $_ -ErrorAction SilentlyContinue })) { if ($Left -ne $Work -or (Test-Path $Work)) { Write-Host "LEFT BEHIND: $Left"; $Code = 1 } }
    }
    exit $Code
}

# From here on as the account A, elevated.
$Failed = New-Object Collections.Generic.List[string]
$Unproven = New-Object Collections.Generic.List[string]
function Say([string]$Text) { Add-Content (Join-Path $Work "log") $Text }
function Row([string]$Name, [scriptblock]$Test) {
    if (-not $Rows.Contains($Name)) { throw "no row: $Name" }
    try { & $Test; Say "ok   $Name" }
    catch { $Failed.Add($Name); Say "FAIL $Name`r`n       $($_.Exception.Message)" }
}
function Must([bool]$What, [string]$Why) { if (-not $What) { throw $Why } }

$Secrets = Get-Content (Join-Path $Work "secrets.json") -Raw | ConvertFrom-Json
$Number = 0
# Runs a program as one of the accounts, by a task with its password. -Stay: does not wait for its end.
function Invoke-As([string]$Key, [string]$Level, [string]$Line, [switch]$Stay) {
    $script:Number++
    $File = Join-Path $Work "runs\$Number"
    Set-Content "$File.cmd" "@echo off`r`nset CODEX_HOME=`r`n$Line > `"$File.out`" 2>&1`r`necho %errorlevel%> `"$File.code`""
    $Action = New-ScheduledTaskAction -Execute "cmd.exe" -Argument "/c `"$File.cmd`""
    $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    Register-ScheduledTask -TaskName "ragon-page-proof-$Run-$Number" -Action $Action -Settings $Settings -User "$env:COMPUTERNAME\$($Names[$Key])" -Password $Secrets.$Key -RunLevel $Level | Out-Null
    Start-ScheduledTask -TaskName "ragon-page-proof-$Run-$Number"
    if ($Stay) { return }
    $Until = (Get-Date).AddSeconds(150)
    while (-not (Test-Path "$File.code")) { if ((Get-Date) -gt $Until) { throw "no end: $Line" }; Start-Sleep -Milliseconds 200 }
    Start-Sleep -Milliseconds 200
    return @{ Code = [int](Get-Content "$File.code"); Text = (Get-Content "$File.out" -Raw) }
}
function Invoke-Here([string]$Exe, [string[]]$Arguments) {
    $ErrorActionPreference = "Continue"
    $Text = & $Exe @Arguments 2>&1 | ForEach-Object { "$_" } | Out-String
    return @{ Code = $LASTEXITCODE; Text = $Text }
}
$Paths = $null
# The servers that run a program of a folder, as Windows lists them.
function Get-Servers([string]$Folder) {
    @(Get-CimInstance Win32_Process -Filter "Name='ragon.exe'" | Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith("$Folder\", [StringComparison]::OrdinalIgnoreCase) -and $_.CommandLine -match ' web serve' })
}
function Wait-For([scriptblock]$What, [string]$Why, [int]$Seconds = 30) {
    $Until = (Get-Date).AddSeconds($Seconds)
    while ($true) {
        $Found = & $What
        if ($Found) { return $Found }
        if ((Get-Date) -gt $Until) { throw $Why }
        Start-Sleep -Milliseconds 250
    }
}
function Test-Runs($Server) {
    $Now = Get-CimInstance Win32_Process -Filter "ProcessId=$($Server.ProcessId)"
    return [bool]($Now -and $Now.CreationDate -eq $Server.CreationDate)
}
function Get-Port { $Listener = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback, 0); $Listener.Start(); $Port = $Listener.LocalEndpoint.Port; $Listener.Stop(); return $Port }
function Get-Page { Get-Content $Record -Raw | ConvertFrom-Json }

function Reset-Case {
    foreach ($Server in @(Get-Servers $Work)) { Stop-Process -Id $Server.ProcessId -Force -ErrorAction SilentlyContinue }
    $null = Wait-For { -not @(Get-Servers $Work).Count } "the servers of the last row still run"
    Get-ScheduledTask | Where-Object { $_.TaskName -like "ragon-page-proof-$Run-*" -or $_.TaskName -eq $TaskName } | Unregister-ScheduledTask -Confirm:$false
    Remove-Item $Record -Force -ErrorAction SilentlyContinue
    foreach ($Tree in "previous", "staging", "failed", "current") { Remove-Item -Recurse -Force (Join-Path $Paths.Root $Tree) -ErrorAction SilentlyContinue }
    Set-Tree "current" "1"
    Set-Content (Join-Path $Paths.Root "node-install") "tag=v0.0.1"
}
# A version's tree; the mark after its end makes each version's program another file.
function Set-Tree([string]$Name, [string]$Mark, [switch]$Unhealthy) {
    $Bin = Join-Path $Paths.Root "$Name\bin"
    New-Item -ItemType Directory -Force $Bin, (Join-Path $Paths.Root "$Name\engine") | Out-Null
    Copy-Item (Join-Path $Work "ragon.exe") $Bin
    [IO.File]::AppendAllText((Join-Path $Bin "ragon.exe"), "proof $Mark")
    Set-Content (Join-Path $Paths.Root "$Name\engine\ragon-serve.exe") $Mark
    if ($Unhealthy) { Set-Content (Join-Path $Bin "proof-unhealthy") "" }
}
function Get-Version($Server) { $Text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($Server.ExecutablePath)); return $Text.Substring($Text.Length - 1) }

# This account's page, through the link on the PATH, as a person starts it.
function Start-Page([switch]$Lan) {
    $Port = Get-Port
    $Arguments = @("web", "start", "--port", "$Port") + $(if ($Lan) { "--lan" })
    $Said = Invoke-Here (Join-Path $Paths.LinkBin "ragon.exe") $Arguments
    $null = Wait-For { (Test-Path $Record) -and (Get-Page).port -eq $Port } "the page did not start: $($Said.Text)"
    $Id = (Get-Page).pid
    # A task of a person who is not signed in at the screen starts nothing: with a password it does.
    $Xml = Export-ScheduledTask -TaskName $TaskName
    Register-ScheduledTask -TaskName $TaskName -Xml $Xml.Replace("InteractiveToken", "Password") -User "$env:COMPUTERNAME\$($Names.A)" -Password $Secrets.A -Force | Out-Null
    return Get-CimInstance Win32_Process -Filter "ProcessId=$Id"
}
# The other account's page, run from the same folder.
function Start-Other([string]$Exe = (Join-Path $Paths.Root "current\bin\ragon.exe")) {
    $Before = @(Get-Servers $Work | ForEach-Object { $_.ProcessId })
    Invoke-As B Limited "`"$Exe`" web serve --port $(Get-Port)" -Stay
    return Wait-For { @(Get-Servers $Work | Where-Object { $Before -notcontains $_.ProcessId })[0] } "the other account's page did not start"
}
function Test-Task([string]$Name) { return [bool](Get-ScheduledTask -TaskName $Name -ErrorAction SilentlyContinue) }
function Invoke-Update {
    $env:RAGON_PAGE_PROOF_ROOT = $Paths.Root
    # Without this the program leaves the service RagonAdvisor of the machine alone.
    if (Test-Path "$Work\advisor-here") { $env:RAGON_PAGE_PROOF_ADVISOR = "1" }
    return (Invoke-Here (Join-Path $Work "update-proof.exe") @("native_proof", "--ignored", "--nocapture", "--test-threads", "1")).Text
}
# What the uninstall does first, with the installer's own code and hooks; its error, or nothing.
function Invoke-Uninstall { try { Stop-NodeProcesses $Paths $Hooks; return "" } catch { return $_.Exception.Message } }

try {
    New-Item -ItemType Directory "$Work\runs", "$Work\link", "$Work\apart" | Out-Null
    & icacls.exe "$Work\secrets.json" /inheritance:r /grant:r "*S-1-5-32-544:F" "*S-1-5-18:F" /q | Out-Null
    # The other account runs these without an elevated token.
    & icacls.exe $Work /grant "*S-1-5-32-545:(OI)(CI)RX" /q | Out-Null
    & icacls.exe "$Work\runs" /grant "*S-1-5-32-545:(OI)(CI)M" /q | Out-Null

    $Tree = [Management.Automation.Language.Parser]::ParseFile((Join-Path $Work "install.ps1"), [ref]$null, [ref]$null)
    $Pieces = foreach ($Statement in $Tree.EndBlock.Statements) {
        if (($Statement -is [Management.Automation.Language.FunctionDefinitionAst] -and $Statement.Name -match '^(Get-Node|Test-Node|Stop-Node)') -or
            ($Statement -is [Management.Automation.Language.AssignmentStatementAst] -and $Statement.Left.Extent.Text -match '^\$Node(Service|Job|Sandbox)')) { $Statement.Extent.Text }
    }
    . ([scriptblock]::Create($Pieces -join "`n"))
    $Table = @($Tree.FindAll({ param($Node) $Node -is [Management.Automation.Language.HashtableAst] -and @($Node.KeyValuePairs | Where-Object { "$($_.Item1)" -in "Processes", "RemoveTask" }).Count -eq 2 }, $true))[0]
    $Hooks = . ([scriptblock]::Create($Table.Extent.Text))

    $Paths = Get-NodePaths "$Work\pf" "$Work\pd" "$Work\link"
    New-Item -ItemType Directory -Force $Paths.Root | Out-Null
    Set-Content (Join-Path $Paths.Root "ragon-page-proof") $Run
    $env:CODEX_HOME = $null
    $Record = Join-Path $env:USERPROFILE ".ragon\web\server.json"
    $TaskName = "Ragon web ($((& whoami.exe).Replace('\', ' ')))"
    Set-Tree "current" "1"
    New-Item -ItemType Junction -Path $Paths.LinkBin -Value (Join-Path $Paths.Root "current\bin") | Out-Null
    $Ragon = Join-Path $Paths.LinkBin "ragon.exe"
    Row "lan: refused where nothing is shared, with the step that helps" {
        $Said = Invoke-Here $Ragon @("web", "start", "--lan", "--port", "$(Get-Port)")
        Must ($Said.Code -ne 0 -and $Said.Text -match "-Role node" -and $Said.Text -match "ragon web start --lan" -and -not (Test-Path $Record)) $Said.Text
    }
    $Share = Join-Path $env:USERPROFILE ".config\dreamference"
    New-Item -ItemType Directory -Force $Share | Out-Null
    [IO.File]::WriteAllText("$Share\node-advertise.json", '{"advertise": true}')
    Copy-Item "$Work\ragon.exe" "$Work\apart\ragon.exe"

    Reset-Case
    Row "stop: this account's page ends, with its task and its record" {
        $Page = Start-Page
        Must (Test-Task $TaskName) "no task was made"
        $Said = Invoke-Here $Ragon @("web", "stop")
        Must ($Said.Code -eq 0 -and -not (Test-Runs $Page) -and -not (Test-Task $TaskName) -and -not (Test-Path $Record)) $Said.Text
    }

    Reset-Case
    $Page = Start-Page
    Row "stop: one that may not end it says so and keeps the record" {
        $Said = Invoke-As A Limited "`"$Ragon`" web stop"
        Say "       said: $($Said.Text.Trim())"
        Must ($Said.Code -ne 0 -and (Test-Runs $Page) -and (Test-Path $Record)) "code $($Said.Code), runs $(Test-Runs $Page), record $(Test-Path $Record)"
        Must ($Said.Text -match 'ragon web stop' -and $Said.Text -match 'elevated') "the text names no command"
    }
    Row "stop: the account that may ends it afterwards, and the record goes" {
        $Said = Invoke-Here $Ragon @("web", "stop")
        Must ($Said.Code -eq 0 -and -not (Test-Runs $Page) -and -not (Test-Path $Record)) $Said.Text
    }

    Reset-Case
    Row "stop: a number given out again is not ended" {
        $Page = Start-Page
        $Old = Get-Page
        # The record of a server that has ended, whose number another ragon.exe of this account has now.
        $Old | Add-Member -Force started "1"
        [IO.File]::WriteAllText($Record, ($Old | ConvertTo-Json))
        $Said = Invoke-Here $Ragon @("web", "stop")
        Must (Test-Runs $Page) "it was ended: $($Said.Text)"
    }

    Reset-Case
    Row "stop: another account's page is not ended" {
        $Other = Start-Other
        New-Item -ItemType Directory -Force (Split-Path $Record) | Out-Null
        [IO.File]::WriteAllText($Record, (@{ pid = $Other.ProcessId; port = 1; started = [string][Diagnostics.Process]::GetProcessById($Other.ProcessId).StartTime.ToFileTimeUtc() } | ConvertTo-Json))
        $Said = Invoke-Here $Ragon @("web", "stop")
        Say "       said: $($Said.Text.Trim())"
        Must (Test-Runs $Other) "it was ended"
        Must ($Said.Code -ne 0 -and $Said.Text -match [regex]::Escape($Names.B) -and (Test-Path $Record)) "code $($Said.Code), record $(Test-Path $Record), or the account is not named"
    }

    Reset-Case
    Row "uninstall: this account's page and task go, others of the same name stay" {
        $Page = Start-Page
        $Apart = Start-Other "$Work\apart\ragon.exe"
        $Named = "Ragon web (a backup of $Run)"
        $Action = New-ScheduledTaskAction -Execute "cmd.exe" -Argument "/c dir `"$($Paths.Root)\current\bin\ragon.exe`""
        Register-ScheduledTask -TaskName $Named -Action $Action | Out-Null
        $Why = Invoke-Uninstall
        $Kept = Test-Task $Named
        if ($Kept) { Unregister-ScheduledTask -TaskName $Named -Confirm:$false }
        Must (-not $Why) $Why
        Must (-not (Test-Runs $Page) -and -not (Test-Task $TaskName) -and -not (Test-Path $Record)) "the page or its task or record is left"
        Must (Test-Runs $Apart) "a ragon.exe of another folder was ended"
        Must $Kept "another task, which only names the folder, was removed"
        Remove-Item (Join-Path $Paths.Root "current\bin\ragon.exe")
    }

    Reset-Case
    Row "uninstall: another account's page stops it before anything changes" {
        $Page = Start-Page
        $Other = Start-Other
        $Why = Invoke-Uninstall
        Say "       said: $Why"
        Must ((Test-Runs $Other) -and (Test-Runs $Page) -and (Test-Task $TaskName) -and (Test-Path $Record)) "something was ended or removed"
        Must ($Why -match "process $($Other.ProcessId) " -and $Why -match [regex]::Escape($Names.B) -and $Why -match "Nothing was removed") "the text does not name it"
    }

    Reset-Case
    Row "uninstall: a task that cannot be removed stops it before anything changes" {
        $Page = Start-Page
        # Open without leave to delete it: Windows can read the task and cannot remove it.
        $Held = [IO.File]::Open("$env:SystemRoot\System32\Tasks\$TaskName", "Open", "Read", "Read")
        try { $Why = Invoke-Uninstall } finally { $Held.Dispose() }
        Say "       said: $Why"
        Must ((Test-Runs $Page) -and (Test-Path $Record)) "the page was ended"
        Must ($Why -match "Nothing was removed") "it was not refused"
    }

    Reset-Case
    $null = Start-Page -Lan
    foreach ($Turn in @(@("update: the LAN page comes back from the new version", "2"), @("update: and a second time", "3"))) {
        Row $Turn[0] {
            $Before = Get-Page
            Remove-Item -Recurse -Force (Join-Path $Paths.Root "previous") -ErrorAction SilentlyContinue
            Set-Tree "staging" $Turn[1]
            $Said = Invoke-Update
            Must ($Said -match "PROOF updated" -and $Said -match "started the web page again") $Said
            $Now = Get-Page
            $Server = @(Get-Servers $Paths.Root)
            Must ($Server.Count -eq 1 -and $Server[0].ProcessId -eq $Now.pid -and $Now.pid -ne $Before.pid) "$($Server.Count) servers, record $($Now.pid)"
            Must ($Now.lan -and $Now.port -eq $Before.port -and (Get-Version $Server[0]) -eq $Turn[1]) "lan $($Now.lan), port $($Now.port), version $(Get-Version $Server[0])"
        }
    }
    Row "update: rolled back, the page comes back from the old version" {
        Remove-Item -Recurse -Force (Join-Path $Paths.Root "previous") -ErrorAction SilentlyContinue
        Set-Tree "staging" "4" -Unhealthy
        $Said = Invoke-Update
        Must ($Said -match "PROOF rolled back, restarted true" -and $Said -match "started the web page again") $Said
        $Server = @(Get-Servers $Paths.Root)
        Must ($Server.Count -eq 1 -and (Get-Version $Server[0]) -eq "3" -and (Get-Page).lan) "not the old version's page"
    }

    Reset-Case
    Row "update: another account's page stops it before anything changes" {
        $Page = Start-Page
        $Other = Start-Other
        Set-Tree "staging" "2"
        $Said = Invoke-Update
        Must ((Test-Runs $Other) -and (Test-Runs $Page)) "a page was ended: $Said"
        Must ($Said -match "nothing was changed" -and $Said -match [regex]::Escape($Names.B)) $Said
    }

    $Advisor = "advisor: stopped after an update, which names the other box", "advisor: runs again after a rollback", "advisor: one that ends after its start is said to be stopped"
    if (-not (Test-Path "$Work\advisor-here")) { $Advisor | ForEach-Object { $Unproven.Add($_); Say "not proven (this machine has its own RagonAdvisor): $_" } }
    else {
        $State = { (Get-Service RagonAdvisor).Status }
        Reset-Case
        Start-Service RagonAdvisor
        Row $Advisor[0] {
            Set-Tree "staging" "2"
            $Said = Invoke-Update
            Must ($Said -match "PROOF updated" -and $Said -match "Update the other box too" -and (& $State) -eq "Stopped") "$(& $State): $Said"
        }
        Reset-Case
        Start-Service RagonAdvisor
        Row $Advisor[1] {
            Set-Tree "staging" "2" -Unhealthy
            $Said = Invoke-Update
            Must ($Said -match "PROOF rolled back" -and $Said -notmatch "Update the other box too" -and (& $State) -eq "Running") "$(& $State): $Said"
        }
        Reset-Case
        if ((& $State) -ne "Running") { Start-Service RagonAdvisor }
        Row $Advisor[2] {
            Set-Content "$Work\advisor-ends" ""
            Set-Tree "staging" "2" -Unhealthy
            $Said = Invoke-Update
            Must ($Said -match "PROOF rolled back" -and $Said -match "sc.exe start RagonAdvisor" -and (& $State) -eq "Stopped") "$(& $State): $Said"
        }
    }
    Reset-Case
} catch { $Failed.Add("the script itself"); Say "ERROR $($_.Exception.Message) (line $($_.InvocationInfo.ScriptLineNumber))" }

$Before = @($Rows.Keys | Where-Object { $Rows[$_] -and -not $Unproven.Contains($_) })
if ($Expect -eq "red") {
    $Wrong = @($Before | Where-Object { -not $Failed.Contains($_) }) + @($Failed | Where-Object { $_ -eq "the script itself" })
    if ($Wrong.Count) { Say "RESULT not red: $($Wrong -join '; ')" } else { Say "RESULT red as expected: $($Before.Count) rows" }
} else {
    $Wrong = @($Failed) + @($Unproven)
    if ($Wrong.Count) { Say "RESULT failed or not proven: $($Wrong -join '; ')" } else { Say "RESULT green: $($Rows.Count) rows" }
}
[IO.File]::WriteAllText((Join-Path $Work "code.new"), "$([int][bool]$Wrong.Count)")
Move-Item (Join-Path $Work "code.new") (Join-Path $Work "code")
