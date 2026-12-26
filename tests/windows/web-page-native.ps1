# The web page of a Windows node on a real Windows: `ragon web stop`, the uninstall and the update end
# this account's page and nothing else (tracker #3737 #3741 #3742 #3749 #3786).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\web-page-native.ps1 -Build DIR `
#       -Released FILE [-Expect red]
#
# DIR has the three files of one version: ragon.exe, install.ps1, and update-proof.exe, the launcher's test
# program (`cargo test --no-run -p ragon-launcher --lib` for Windows in the Codex export, then the program it
# names; it has ragon-rs/src/node_update/native_proof.rs). FILE is the ragon.exe of the release v0.9.11.1 (its
# asset ragon-x86_64-pc-windows-msvc.gz, unpacked); without it the rows "released" are reported as not proven.
# Needs an elevated shell. No GPU, and no node.
#
# What it creates, and removes at the end:
#   - the folder ragon-page-proof-RUN on the system drive; RUN is a random word of this run. A folder that is
#     there already is never used;
#   - two accounts, ragonpA<RUN> and ragonpB<RUN>, members of Administrators, with random passwords, and their
#     profiles. They are known by the SIDs that Windows gave them: an account that was there before is neither
#     used nor removed, whatever its name;
#   - tasks in the root of the Task Scheduler that run as these two SIDs, among them their
#     "Ragon web (...)";
#   - processes of these two SIDs, which are held, looked at again and ended through the same handle;
#   - the service RagonAdvisor, only when the machine has none, and removed only while it runs this run's
#     program. Where the machine has one the Advisor's rows are reported as not proven.
# Nothing else is changed: the uninstall's rows run the installer's Uninstall-RagonNode on this run's folder,
# and what it does to services, the firewall, accounts and the PATH is written down instead of done. What
# could not be removed is named in a line LEFT BEHIND. The passwords and the log are for administrators; what
# an account runs without an elevated token, and says, is in a folder for that account alone.
#
# The first row shows that the script reads how a command ended, which the others go by; when it fails, no other
# row runs.
#
# Expected: one `ok` line per row below and the last line `RESULT green: N rows` (exit 0). -Expect red, for
# a build from before the repair: the rows marked "red before" fail, last line `RESULT red as expected`.
param(
    [Parameter(Mandatory = $true)][string]$Build,
    [string]$Released = "",
    [ValidateSet("green", "red")][string]$Expect = "green",
    # The script passes these to itself.
    [string]$Run = "",
    [switch]$Body
)
$ErrorActionPreference = "Stop"
if (-not $Body) { $Run = [Guid]::NewGuid().ToString("N").Substring(0, 8) }
elseif (-not $Run) { throw "-Body is the script's own" }
$Work = Join-Path $env:SystemDrive "ragon-page-proof-$Run"
$Names = @{ A = "ragonpA$Run"; B = "ragonpB$Run" }
$Rows = [ordered]@{
    "script: how a command ended is read as it was, for both accounts" = ""
    "lan: refused where nothing is shared, with the step that helps" = ""
    "stop: this account's page ends, with its task and its record" = ""
    "stop: one that may not end it says so and keeps the record" = ""
    "stop: the account that may ends it afterwards, and the record goes" = ""
    "stop: a number given out again is not ended" = "red before"
    "stop: another account's page is not ended" = "red before"
    "uninstall: this account's page and task go, others of the same name stay" = "red before"
    "uninstall: another account's page stops it before anything changes" = "red before"
    "uninstall: a task that cannot be removed stops it before anything changes" = "red before"
    "record without a time: a process that does not listen on its port is not ended" = "red before"
    "released page: ``ragon web stop`` ends it" = ""
    "released page: the uninstall ends it" = ""
    "released page: the update ends it and names the command" = ""
    "released page on a second computer: ``ragon web stop`` ends it" = ""
    "released page on a second computer: the uninstall ends it" = ""
    "released page on a second computer: the update ends it and names the command" = ""
    "update: the LAN page comes back from the new version" = ""
    "update: and a second time" = ""
    "update: rolled back, the page comes back from the old version" = ""
    "update: on a second computer the page comes back from the new version" = ""
    "update: another account's page stops it before anything changes" = "red before"
    "advisor: stopped after an update, which names the other box" = ""
    "advisor: runs again after a rollback" = ""
    "advisor: one that ends after its start is said to be stopped" = "red before"
}


# The SID of the account a task runs as; nothing when Windows does not know it.
$Sids = @{}
function Get-Sid([string]$Name) {
    if (-not $Name -or $Name -like "S-1-*") { return $Name }
    if (-not $Sids.ContainsKey($Name)) {
        $Sids[$Name] = try { (New-Object Security.Principal.NTAccount($Name)).Translate([Security.Principal.SecurityIdentifier]).Value } catch { "" }
    }
    return $Sids[$Name]
}
function Get-RunTasks([string[]]$Owners) {
    @(Get-ScheduledTask -TaskPath "\" | Where-Object { $Sid = Get-Sid $_.Principal.UserId; $Sid -and $Owners -contains $Sid })
}
# Ends what runs as one of these SIDs from below a folder (all of theirs without one): held first, so that
# what is looked at is what is ended. Returns the number of those that still run.
function Stop-RunProcesses([string[]]$Owners, [string]$Folder = "") {
    $Left = 0
    foreach ($Row in @(Get-CimInstance Win32_Process)) {
        if ($Row.ProcessId -eq $PID -or ($Folder -and -not ("$($Row.ExecutablePath)".StartsWith("$Folder\", [StringComparison]::OrdinalIgnoreCase)))) { continue }
        try { $Process = [Diagnostics.Process]::GetProcessById($Row.ProcessId); $null = $Process.Handle } catch { continue }
        if ($Process.HasExited) { continue }
        $Now = Get-CimInstance Win32_Process -Filter "ProcessId=$($Row.ProcessId)"
        if (-not $Now) { continue }
        $Sid = "$((Invoke-CimMethod -InputObject $Now -MethodName GetOwnerSid -ErrorAction SilentlyContinue).Sid)"
        if (-not $Sid -or $Owners -notcontains $Sid) { continue }
        if ($Folder -and -not ("$($Now.ExecutablePath)".StartsWith("$Folder\", [StringComparison]::OrdinalIgnoreCase))) { continue }
        try { $Process.Kill() } catch { }
        if (-not $Process.WaitForExit(10000)) { $Left++ }
    }
    return $Left
}

if (-not $Body) {
    if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw "run this from an elevated shell" }
    $Files = "ragon.exe", "update-proof.exe", "install.ps1"
    foreach ($File in $Files) { if (-not (Test-Path (Join-Path $Build $File))) { throw "$Build has no $File" } }
    if ($Released -and -not (Test-Path -LiteralPath $Released -PathType Leaf)) { throw "there is no $Released" }
    if (Test-Path $Work) { throw "$Work is there already: run this again" }
    $Code = 1
    # What this run made, filled in as it is made; the clean-up knows nothing else.
    $Made = @{ Folder = $false; Users = @(); Service = "" }
    try {
        # Without -Force: a folder that somebody made meanwhile is an error.
        New-Item -ItemType Directory $Work | Out-Null
        $Made.Folder = $true
        & icacls.exe $Work /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" /q | Out-Null
        if ($LASTEXITCODE) { throw "the folder could not be closed" }
        foreach ($File in $Files) { Copy-Item (Join-Path $Build $File) $Work }
        if ($Released) { Copy-Item -LiteralPath $Released (Join-Path $Work "released.exe") }
        Copy-Item $PSCommandPath (Join-Path $Work "body.ps1")
        $Accounts = @{}
        foreach ($Key in "A", "B") {
            $Secret = "aA1-" + [Guid]::NewGuid().ToString("N")
            # An account of this name that was there before is an error here, and never among $Made.
            $User = New-LocalUser -Name $Names[$Key] -Password (ConvertTo-SecureString $Secret -AsPlainText -Force) -Description "Ragon page proof $Run"
            $Made.Users += $User.SID.Value
            $Accounts[$Key] = @{ Sid = $User.SID.Value; Secret = $Secret }
            # An administrator may run a task with a password; what runs as B gets no elevated token.
            Add-LocalGroupMember -SID "S-1-5-32-544" -Member $User
        }
        $Accounts | ConvertTo-Json | Set-Content (Join-Path $Work "accounts.json")
        if (-not (Get-Service RagonAdvisor -ErrorAction SilentlyContinue)) {
            $Exe = Join-Path $Work "advisor.exe"
            # Runs until it is stopped; with the file `advisor-ends` beside it, for a second, which is well
            # inside the time that an update watches it (ADVISOR_STAYS in ragon-rs/src/node_update.rs).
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
            $Made.Service = "`"$Exe`""
            Set-Content (Join-Path $Work "advisor-here") ""
        }
        $Arguments = "-NoProfile -ExecutionPolicy Bypass -File `"$Work\body.ps1`" -Build `"$Work`" -Expect $Expect -Run $Run -Body"
        $Action = New-ScheduledTaskAction -Execute (Join-Path $PSHOME "powershell.exe") -Argument $Arguments
        $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 25)
        Register-ScheduledTask -TaskName "ragon-page-proof-$Run" -Action $Action -Settings $Settings -User "$env:COMPUTERNAME\$($Names.A)" -Password $Accounts.A.Secret -RunLevel Highest | Out-Null
        Start-ScheduledTask -TaskName "ragon-page-proof-$Run"
        $Until = (Get-Date).AddMinutes(25)
        while (-not (Test-Path (Join-Path $Work "code")) -and (Get-Date) -lt $Until) { Start-Sleep -Milliseconds 500 }
        if (Test-Path (Join-Path $Work "log")) { Get-Content (Join-Path $Work "log") | ForEach-Object { Write-Host $_ } }
        if (Test-Path (Join-Path $Work "code")) { $Code = [int](Get-Content (Join-Path $Work "code")) } else { Write-Host "RESULT none: the body did not end" }
    } finally {
        $ErrorActionPreference = "Continue"
        $Left = @()
        if ($Made.Users.Count) {
            # The tasks first: they would start something again.
            Get-RunTasks $Made.Users | Unregister-ScheduledTask -Confirm:$false
            for ($Try = 1; (Stop-RunProcesses $Made.Users) -and $Try -lt 3; $Try++) { }
            $Left += @(Get-RunTasks $Made.Users | ForEach-Object { "the task $($_.TaskName)" })
        }
        if ($Made.Service) {
            $Service = Get-CimInstance Win32_Service -Filter "Name='RagonAdvisor'"
            if ($Service -and $Service.PathName -eq $Made.Service) {
                if ($Service.State -ne "Stopped") { Stop-Service RagonAdvisor -Force }
                & sc.exe delete RagonAdvisor | Out-Null
                $Service = Get-CimInstance Win32_Service -Filter "Name='RagonAdvisor'"
                if ($Service -and $Service.PathName -eq $Made.Service) { $Left += "the service RagonAdvisor" }
            }
        }
        foreach ($Sid in $Made.Users) {
            # A profile stays in use for a moment after its last process.
            for ($Try = 1; $Try -le 15; $Try++) {
                $Of = @(Get-CimInstance Win32_UserProfile -Filter "SID='$Sid'")
                if (-not $Of.Count) { break }
                $Of | Remove-CimInstance -ErrorAction SilentlyContinue
                if (Get-CimInstance Win32_UserProfile -Filter "SID='$Sid'") { Start-Sleep -Seconds 2 }
            }
            if (Get-CimInstance Win32_UserProfile -Filter "SID='$Sid'") { $Left += "the profile of $Sid" }
            Remove-LocalGroupMember -SID "S-1-5-32-544" -Member $Sid -ErrorAction SilentlyContinue
            Remove-LocalUser -SID $Sid
            if (Get-LocalUser -SID $Sid -ErrorAction SilentlyContinue) { $Left += "the account $Sid" }
        }
        if ($Made.Folder) {
            # The link first: what it leads to goes with the folder.
            if (Test-Path "$Work\link\bin") { [IO.Directory]::Delete("$Work\link\bin") }
            for ($Try = 1; (Test-Path $Work) -and $Try -le 5; $Try++) { Remove-Item -Recurse -Force $Work -ErrorAction SilentlyContinue; if (Test-Path $Work) { Start-Sleep -Seconds 2 } }
            if (Test-Path $Work) { $Left += "the folder $Work" }
        }
        foreach ($One in $Left) { Write-Host "LEFT BEHIND: $One"; $Code = 1 }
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

$Accounts = Get-Content (Join-Path $Work "accounts.json") -Raw | ConvertFrom-Json
$Ours = @($Accounts.A.Sid, $Accounts.B.Sid)
$Number = 0
# Runs a program as one of the accounts, by a task with its password. -Stay: does not wait for its end.
function Invoke-As([string]$Key, [string]$Level, [string]$Line, [switch]$Stay) {
    $script:Number++
    $File = Join-Path $Work "runs\$Key\$Number"
    # The redirection comes first: a digit right before it ("echo 1> file") would be the number of a stream. The
    # file gets its name once it is whole.
    Set-Content "$File.cmd" "@echo off`r`nset CODEX_HOME=`r`n$Line > `"$File.out`" 2>&1`r`n> `"$File.part`" echo %errorlevel%`r`nmove /y `"$File.part`" `"$File.code`" > nul"
    $Action = New-ScheduledTaskAction -Execute "cmd.exe" -Argument "/c `"$File.cmd`""
    $Settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
    Register-ScheduledTask -TaskName "ragon-page-proof-$Run-$Number" -Action $Action -Settings $Settings -User "$env:COMPUTERNAME\$($Names[$Key])" -Password $Accounts.$Key.Secret -RunLevel $Level | Out-Null
    Start-ScheduledTask -TaskName "ragon-page-proof-$Run-$Number"
    if ($Stay) { return }
    $Until = (Get-Date).AddSeconds(150)
    while (-not (Test-Path "$File.code")) { if ((Get-Date) -gt $Until) { throw "no end: $Line" }; Start-Sleep -Milliseconds 200 }
    $Code = "$([IO.File]::ReadAllText("$File.code"))".Trim()
    if ($Code -notmatch '^-?\d{1,10}$') { throw "how it ended cannot be read ('$Code'): $Line" }
    return @{ Code = [int]$Code; Text = (Get-Content "$File.out" -Raw) }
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
    # Not this script's own task: it is the one that runs it.
    Get-RunTasks $Ours | Where-Object { $_.TaskName -ne "ragon-page-proof-$Run" } | Unregister-ScheduledTask -Confirm:$false
    $null = Wait-For { $null = Stop-RunProcesses $Ours $Work; -not @(Get-Servers $Work).Count } "the servers of the last row still run"
    Remove-Item $Record -Force -ErrorAction SilentlyContinue
    # Also after an uninstall, which takes the folder and the link with it.
    New-Item -ItemType Directory -Force $Paths.Root, $Paths.LinkRoot | Out-Null
    foreach ($Tree in "previous", "staging", "failed", "current") { Remove-Item -Recurse -Force (Join-Path $Paths.Root $Tree) -ErrorAction SilentlyContinue }
    Set-Content (Join-Path $Paths.Root "ragon-page-proof") $Run
    Set-Tree "current" "1"
    if (-not (Test-Path $Paths.LinkBin)) { New-Item -ItemType Junction -Path $Paths.LinkBin -Value (Join-Path $Paths.Root "current\bin") | Out-Null }
    Set-Content (Join-Path $Paths.Root "node-install") "tag=v0.0.1"
    Set-Second $false
}
# Whether this account's home is a second computer, which pins its primary; none is reached here.
function Set-Second([bool]$Second) {
    $Share = Join-Path $env:USERPROFILE ".config\dreamference"
    New-Item -ItemType Directory -Force $Share | Out-Null
    $Pin = if ($Second) { ', "primary": "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"' }
    [IO.File]::WriteAllText("$Share\node-advertise.json", "{`"advertise`": true$Pin}")
}
# A version's tree; the mark after its end makes each version's program another file.
function Set-Tree([string]$Name, [string]$Mark, [switch]$Unhealthy, [string]$Program = "ragon.exe") {
    $Bin = Join-Path $Paths.Root "$Name\bin"
    New-Item -ItemType Directory -Force $Bin, (Join-Path $Paths.Root "$Name\engine") | Out-Null
    Copy-Item (Join-Path $Work $Program) (Join-Path $Bin "ragon.exe")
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
    Register-ScheduledTask -TaskName $TaskName -Xml $Xml.Replace("InteractiveToken", "Password") -User "$env:COMPUTERNAME\$($Names.A)" -Password $Accounts.A.Secret -Force | Out-Null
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
# A page of v0.9.11.1, started as its user did, from the node's folder; it writes no start time.
function Start-Released([switch]$Second) {
    Set-Tree "current" "0" -Program "released.exe"
    Set-Second $Second
    $Port = Get-Port
    $Said = Invoke-As A Highest "`"$(Join-Path $Paths.LinkBin 'ragon.exe')`" web start --port $Port"
    $null = Wait-For { (Test-Path $Record) -and (Get-Page).port -eq $Port } "the page did not start: $($Said.Text)"
    $Id = (Get-Page).pid
    $null = Wait-For { @(Get-NetTCPConnection -State Listen -LocalPort $Port -ErrorAction SilentlyContinue | Where-Object { $_.OwningProcess -eq $Id }).Count } "it does not listen"
    Must ($null -eq (Get-Page).started) "the released record says a start time"
    if ($Second) { Must ((Get-Status $Port) -in 307, 503) "a second computer's page answers $(Get-Status $Port)" }
    return Get-CimInstance Win32_Process -Filter "ProcessId=$Id"
}
# The status of the page's /healthz for its owner's token.
function Get-Status([int]$Port) {
    $Request = [Net.HttpWebRequest]::Create("http://127.0.0.1:$Port/healthz")
    $Request.Proxy = $null; $Request.Timeout = 5000; $Request.AllowAutoRedirect = $false
    $Request.Headers.Add("Authorization", "Bearer " + [IO.File]::ReadAllText((Join-Path (Split-Path $Record) "token")).Trim())
    try { $Reply = $Request.GetResponse() } catch [Net.WebException] { $Reply = $_.Exception.Response; if (-not $Reply) { return 0 } }
    try { return [int]$Reply.StatusCode } finally { $Reply.Close() }
}
# The installer's own uninstall of this run's folder; its error, or nothing. $Done: what it did or would have
# done to the machine, in order.
$Done = New-Object Collections.Generic.List[string]
function Invoke-Uninstall {
    $Done.Clear()
    Remove-Item "$Work\tools.log" -Force -ErrorAction SilentlyContinue
    try { $null = Uninstall-RagonNode $Paths $Tools $Hooks "" $true; $Why = "" } catch { $Why = $_.Exception.Message }
    if (Test-Path "$Work\tools.log") { Get-Content "$Work\tools.log" | ForEach-Object { $Done.Add("$_".Trim()) } }
    return $Why
}
# That an uninstall which was refused changed nothing.
function Must-BeWhole {
    Must (-not $Done.Count) "it went on: $($Done -join '; ')"
    Must ((Test-Path (Join-Path $Paths.Root "current\bin\ragon.exe")) -and (Test-Path $Paths.LinkBin) -and (Test-Path (Join-Path $Paths.Root "node-install"))) "something of the node's folder was removed"
}
function Must-BeGone {
    Must (-not (Test-Path $Paths.Root) -and -not (Test-Path $Paths.LinkBin)) "the node's folder or its link is left"
    Must (@($Done | Where-Object { $_ -like "ragon server uninstall*" }).Count -eq 1) "the rest of the uninstall did not run: $($Done -join '; ')"
}

try {
    New-Item -ItemType Directory "$Work\runs", "$Work\runs\A", "$Work\runs\B", "$Work\pf", "$Work\link", "$Work\apart" | Out-Null
    # What the accounts run without an elevated token. The rest of the folder is for administrators.
    foreach ($Grant in @(@("pf", "RX", "A"), @("pf", "RX", "B"), @("link", "RX", "A"), @("link", "RX", "B"), @("apart", "RX", "B"), @("runs\A", "M", "A"), @("runs\B", "M", "B"))) {
        & icacls.exe "$Work\$($Grant[0])" /grant "*$($Accounts.($Grant[2]).Sid):(OI)(CI)$($Grant[1])" /q | Out-Null
        if ($LASTEXITCODE) { throw "no access for $($Grant[2]) to $($Grant[0])" }
    }

    $Tree = [Management.Automation.Language.Parser]::ParseFile((Join-Path $Work "install.ps1"), [ref]$null, [ref]$null)
    $Pieces = foreach ($Statement in $Tree.EndBlock.Statements) {
        if (($Statement -is [Management.Automation.Language.FunctionDefinitionAst] -and $Statement.Name -match '-(Ragon)?Node') -or
            ($Statement -is [Management.Automation.Language.AssignmentStatementAst] -and $Statement.Left.Extent.Text -match '^\$Node(Service|Job|Sandbox|Sshd)')) { $Statement.Extent.Text }
    }
    . ([scriptblock]::Create($Pieces -join "`n"))
    $Table = @($Tree.FindAll({ param($Node) $Node -is [Management.Automation.Language.AssignmentStatementAst] -and $Node.Left.Extent.Text -eq '$NodeHooks' }, $true))[0]
    if (-not $Table) { throw "install.ps1 has no `$NodeHooks" }
    . ([scriptblock]::Create($Table.Extent.Text))
    # The hooks that look at the page and end it are the installer's own; every other one is written down.
    $Hooks = @{}
    foreach ($Name in $NodeHooks.Keys) {
        $Hooks[$Name] = if ($Name -in "Me", "WebState", "Processes", "Hold", "Answers", "Listens", "Sid", "WebTask", "RemoveTask") { $NodeHooks[$Name] }
        else { { param($What) $Done.Add("$Name $What".Trim()) }.GetNewClosure() }
    }
    # And so is every program it runs.
    $Tools = @{}
    foreach ($Name in "Sc", "Icacls", "Ragon", "Sshd") {
        $Tools[$Name] = Join-Path $Work "$($Name.ToLower()).cmd"
        Set-Content $Tools[$Name] "@echo off`r`necho %~n0 %*>> `"$Work\tools.log`"`r`nexit /b 0"
    }

    $Paths = Get-NodePaths "$Work\pf" "$Work\pd" "$Work\link"
    if (-not ("$($Paths.Root)\".StartsWith("$Work\")) -or -not ("$($Paths.State)\".StartsWith("$Work\")) -or -not ("$($Paths.LinkRoot)\".StartsWith("$Work\"))) { throw "the installer names a folder that is not of this run" }
    # Zero, and others: one digit that is the number of a stream, one that is not, and more digits than one.
    Row "script: how a command ended is read as it was, for both accounts" {
        foreach ($As in @(@("A", "Highest"), @("A", "Limited"), @("B", "Limited"))) {
            foreach ($Code in 0, 1, 2, 7, 23, -1) {
                $Said = Invoke-As $As[0] $As[1] "cmd.exe /d /c `"echo said $Code& exit $Code`""
                Must ($Said.Code -eq $Code -and "$($Said.Text)".Trim() -eq "said $Code") "$($As -join ' '): $Code was read as $($Said.Code), '$("$($Said.Text)".Trim())'"
            }
        }
    }
    if ($Failed.Count) { throw "no other row can be read" }

    $env:CODEX_HOME = $null
    $Record = Join-Path $env:USERPROFILE ".ragon\web\server.json"
    $TaskName = "Ragon web ($((& whoami.exe).Replace('\', ' ')))"
    Reset-Case
    # Nothing is shared at first.
    Remove-Item (Join-Path $env:USERPROFILE ".config\dreamference\node-advertise.json")
    $Ragon = Join-Path $Paths.LinkBin "ragon.exe"
    Row "lan: refused where nothing is shared, with the step that helps" {
        $Said = Invoke-Here $Ragon @("web", "start", "--lan", "--port", "$(Get-Port)")
        Must ($Said.Code -ne 0 -and $Said.Text -match "-Role node" -and $Said.Text -match "ragon web start --lan" -and -not (Test-Path $Record)) $Said.Text
    }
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
        Must-BeGone
    }

    Reset-Case
    Row "uninstall: another account's page stops it before anything changes" {
        $Page = Start-Page
        $Other = Start-Other
        $Why = Invoke-Uninstall
        Say "       said: $Why"
        Must ((Test-Runs $Other) -and (Test-Runs $Page) -and (Test-Task $TaskName) -and (Test-Path $Record)) "something was ended or removed"
        Must ($Why -match "process $($Other.ProcessId) " -and $Why -match [regex]::Escape($Names.B) -and $Why -match "Nothing was removed") "the text does not name it"
        Must-BeWhole
    }

    Reset-Case
    Row "uninstall: a task that cannot be removed stops it before anything changes" {
        $Page = Start-Page
        # Open without leave to delete it: Windows can read the task and cannot remove it.
        $Held = [IO.File]::Open("$env:SystemRoot\System32\Tasks\$TaskName", "Open", "Read", "Read")
        try { $Why = Invoke-Uninstall } finally { $Held.Dispose() }
        Say "       said: $Why"
        Must ($Why -match "the task `"$([regex]::Escape($TaskName))`", which starts the web page, could not be removed: " -and $Why -match "Nothing was removed") "it was not refused for the task"
        Must (Test-Task $TaskName) "the task is gone"
        Must ((Test-Runs $Page) -and (Test-Path $Record)) "the page was ended"
        Must-BeWhole
    }

    Reset-Case
    Row "record without a time: a process that does not listen on its port is not ended" {
        $Page = Start-Page
        # As v0.9.11.1 writes it, for a port on which another program answers with this number.
        $Old = Get-Page
        $Port = Get-Port
        $Liar = '$L = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback, #PORT#); $L.Start(); ' +
            '$T = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 200 OK`r`nConnection: close`r`n`r`n{`"pid`": #PID#}"); $B = New-Object byte[] 4096; ' +
            'while ($true) { $C = $L.AcceptTcpClient(); $S = $C.GetStream(); $null = $S.Read($B, 0, 4096); $S.Write($T, 0, $T.Length); $C.Close() }'
        $Liar = $Liar.Replace("#PORT#", "$Port").Replace("#PID#", "$($Old.pid)")
        Invoke-As A Highest "powershell.exe -NoProfile -EncodedCommand $([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Liar)))" -Stay
        [IO.File]::WriteAllText($Record, (@{ pid = $Old.pid; port = $Port; lan = $false; urls = @(); https_urls = @() } | ConvertTo-Json))
        $null = Wait-For { (Get-Status $Port) -eq 200 } "nothing answers on the port"
        $Said = Invoke-Here $Ragon @("web", "stop")
        Say "       said: $($Said.Text.Trim())"
        Must ($Said.Code -ne 0 -and (Test-Runs $Page) -and (Test-Path $Record) -and (Test-Task $TaskName)) "stop: code $($Said.Code), runs $(Test-Runs $Page)"
        $Why = Invoke-Uninstall
        Must ($Why -match "process $($Old.pid) " -and (Test-Runs $Page) -and (Test-Path $Record) -and (Test-Task $TaskName)) "uninstall: $Why"
        Must-BeWhole
        Set-Tree "staging" "2"
        $Said = Invoke-Update
        Must ($Said -match "nothing was changed" -and (Test-Runs $Page) -and (Test-Path $Record)) "update: $Said"
    }
    Reset-Case

    foreach ($Second in $false, $true) {
        $Kind = if ($Second) { "released page on a second computer" } else { "released page" }
        $Which = "${Kind}: ``ragon web stop`` ends it", "${Kind}: the uninstall ends it", "${Kind}: the update ends it and names the command"
        if (-not (Test-Path "$Work\released.exe")) { $Which | ForEach-Object { $Unproven.Add($_); Say "not proven (no -Released): $_" }; continue }
        Reset-Case
        Row $Which[0] {
            $Page = Start-Released -Second:$Second
            $Said = Invoke-Here "$Work\apart\ragon.exe" @("web", "stop")
            Must ($Said.Code -eq 0 -and -not (Test-Runs $Page) -and -not (Test-Path $Record)) $Said.Text
        }
        Reset-Case
        Row $Which[1] {
            $Page = Start-Released -Second:$Second
            $Why = Invoke-Uninstall
            Must (-not $Why -and -not (Test-Runs $Page) -and -not (Test-Path $Record)) $Why
            Must-BeGone
        }
        Reset-Case
        Row $Which[2] {
            $Page = Start-Released -Second:$Second
            $Port = (Get-Page).port
            Set-Tree "staging" "2"
            $Said = Invoke-Update
            Must ($Said -match "PROOF updated" -and -not (Test-Runs $Page) -and -not (Test-Path $Record)) $Said
            # It made no task that could start it again.
            Must ($Said -match "start it with ``ragon web start --port $Port``") "the command is not named: $Said"
        }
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
    Row "update: on a second computer the page comes back from the new version" {
        Set-Second $true
        $null = Start-Page
        $Before = Get-Page
        $Status = Get-Status $Before.port
        Must ($Status -in 307, 403, 503) "a second computer's page answers $Status"
        Set-Tree "staging" "2"
        $Said = Invoke-Update
        Must ($Said -match "PROOF updated" -and $Said -match "started the web page again") $Said
        $Now = Get-Page
        $Server = @(Get-Servers $Paths.Root)
        Must ($Server.Count -eq 1 -and $Server[0].ProcessId -eq $Now.pid -and $Now.pid -ne $Before.pid -and (Get-Version $Server[0]) -eq "2") "$($Server.Count) servers, record $($Now.pid)"
        # The restart opened nothing of it.
        Must ((Get-Status $Now.port) -in 307, 403, 503) "it answers $(Get-Status $Now.port) now"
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
            Must ($Said -match "PROOF rolled back" -and $Said -match "it was started and ended again" -and $Said -match "sc.exe start RagonAdvisor" -and (& $State) -eq "Stopped") "$(& $State): $Said"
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
