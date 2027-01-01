# install.ps1 -Role node, the install, update-record and uninstall logic, against a temp prefix.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\install-node.tests.ps1
#
# The functions are taken out of install.ps1 by syntax tree (the script itself is not run). The
# service manager, icacls and ragon are fake .cmd files that append their arguments to a log; the
# accounts are scriptblocks that record. Nothing here touches a real service, account, firewall
# rule or ACL. Plain PowerShell 5.1, no Pester (the box has 3.x).
param([string]$Script = (Join-Path $PSScriptRoot "..\..\install.ps1"), [switch]$SshConsentOnly, [switch]$KindOnly, [switch]$ProcessesOnly, [switch]$PublicServiceOnly, [int]$Regression,
      [switch]$FreshSidecarsOnly, [switch]$LateSshOnly, [switch]$UnavailableProcessLink)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.IO.Compression.FileSystem

$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile((Resolve-Path $Script).Path, [ref]$Tokens, [ref]$Errors)
if ($Errors.Count) { throw "install.ps1 does not parse: $($Errors[0].Message)" }
$Pieces = @()
foreach ($Statement in $Tree.EndBlock.Statements) {
    if ($Statement -is [Management.Automation.Language.FunctionDefinitionAst] -and $Statement.Name -match '^(Get-Node|Test-Zip|Expand-Node|Invoke-Node|Set-Node|Remove-Node|Test-Node|Find-Node|Stop-Node|Close-Node|Save-Node|New-Node|Install-RagonNode|Uninstall-RagonNode|Replace-ClientBinary)') {
        $Pieces += $Statement.Extent.Text
    } elseif ($Statement -is [Management.Automation.Language.AssignmentStatementAst] -and $Statement.Left.Extent.Text -match '^\$Node(Service|Job|Sandbox|Sshd|Trusted)') {
        $Pieces += $Statement.Extent.Text
    }
}
Invoke-Expression ($Pieces -join "`n")

$Failures = 0
$Count = 0
function Check([string]$Name, $Actual, $Expected) {
    $script:Count++
    if ("$Actual" -ne "$Expected") { $script:Failures++; Write-Host "FAIL $Name`n   expected: $Expected`n   actual:   $Actual" -ForegroundColor Red }
    else { Write-Host "ok   $Name" }
}
function Throws([string]$Name, [scriptblock]$Body, [string]$Pattern) {
    $script:Count++
    try { & $Body | Out-Null; $script:Failures++; Write-Host "FAIL $Name (no error)" -ForegroundColor Red }
    catch {
        if ($_.Exception.Message -match $Pattern) { Write-Host "ok   $Name" }
        else { $script:Failures++; Write-Host "FAIL $Name`n   error: $($_.Exception.Message)" -ForegroundColor Red }
    }
}

if ($PublicServiceOnly) {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-public-service-test-" + [Guid]::NewGuid().ToString("N"))
    $Calls = [Collections.Generic.List[string]]::new()
    $Name = "ragon-public-web"
    # Stand in for the service manager. Record whether the distribution still exists when it stops.
    function Invoke-NodeNative([string]$Tool, [string[]]$Arguments) {
        if ($Arguments[1] -eq $Name) {
            $Calls.Add("$($Arguments[0]) before removal: $(Test-Path -LiteralPath $Paths.Root)")
        }
        return 0
    }
    try {
        $Root = Join-Path $Temp "node with spaces"
        $Programs = @(
            @{ Path = (Join-Path $Root "current/bin/ragon.exe"); Owned = $true },
            @{ Path = (Join-Path $Root "ragon.exe"); Owned = $true },
            @{ Path = (Join-Path $Temp "node with spaces-other/ragon.exe"); Owned = $false },
            @{ Path = (Join-Path $Root "../other/ragon.exe"); Owned = $false }
        )
        foreach ($Program in $Programs) {
            $Owned = $Program.Owned
            $Paths = @{
                Root = $Root; Bin = (Join-Path $Root "current/bin"); State = (Join-Path $Temp "state")
                Record = (Join-Path $Root "node-install"); Rescue = (Join-Path $Temp "rescue.exe")
                UpdateRecord = (Join-Path $Temp "update-record"); NodeState = (Join-Path $Temp "state/node")
            }
            New-Item -ItemType Directory -Path $Paths.Bin | Out-Null
            Set-Content -LiteralPath (Join-Path $Paths.Bin "ragon.exe") -Value "fixture"
            $Exe = $Program.Path
            $Service = @{ Line = "`"$Exe`" server public-service --config `"service.json`""; Account = "NT SERVICE\$Name" }
            $Hooks = @{
                Processes = { @() }; WebTask = { $null }; Me = { "test" }; Sid = { $null }; WebState = { $Temp }
                JobService = { param($ServiceName) if ($ServiceName -eq $Name) { $Service } }
                RemoveFirewall = {}; Busy = { @() }
            }
            $Calls.Clear()
            Uninstall-RagonNode $Paths @{ Sc = "sc"; Ragon = "ragon" } $Hooks "" $false | Out-Null
            Check "removed the node distribution (owned service: $Owned)" (Test-Path -LiteralPath $Root) $false
            $Expected = if ($Owned) { "stop before removal: True,delete before removal: True" } else { "" }
            Check "node_uninstall_stops_its_public_web_service_before_removing_tree (owned service: $Owned)" ($Calls -join ",") $Expected
        }
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $Temp -ErrorAction SilentlyContinue
    }
    if ($Failures) { exit 1 }
    Write-Host "All $Count public service uninstall checks passed."
    return
}

# This account's web page is ended before anything of the node is removed, and nothing else is (#3742).
# The process list, the handles and the task are stood in for, so this runs on Linux PowerShell too.
function Test-NodeProcesses {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-node-processes-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $Temp | Out-Null
    $Link = Join-Path $Temp "link"
    try {
        $Paths = Get-NodePaths (Join-Path $Temp "pf") (Join-Path $Temp "pd") $Link
        $Bin = Join-Path (Join-Path $Paths.Root "current") "bin"
        $State = Join-Path $Temp "web"
        New-Item -ItemType Directory -Path $Bin, $State, (Split-Path -Parent $Paths.LinkBin) -Force | Out-Null
        # The junction on the machine's PATH; a link where there are no junctions.
        $Kind = if ([Environment]::OSVersion.Platform -eq "Win32NT") { "Junction" } else { "SymbolicLink" }
        $LinkTarget = $Bin
        if ($UnavailableProcessLink) {
            # Reproduce a link that can be created but cannot expose ragon.exe.
            $LinkTarget = (New-Item -ItemType Directory -Path (Join-Path $Temp "empty")).FullName
        }
        New-Item -ItemType $Kind -Path $Paths.LinkBin -Value $LinkTarget | Out-Null
        $Exe = Join-Path $Bin "ragon.exe"
        $Linked = Join-Path $Paths.LinkBin "ragon.exe"
        # Every program that runs is a file, and a way to the node's folder whose links do not end for the installer.
        $Far = Join-Path $Temp "far"
        New-Item -ItemType Directory -Path "$($Paths.Root)X", $Far, (Join-Path $Paths.Root "current/engine") | Out-Null
        foreach ($Program in $Exe, (Join-Path $Paths.Root "current/engine/ragon-serve.exe"), "$($Paths.Root)X/ragon.exe", (Join-Path $Temp "ragon.exe"), (Join-Path $Temp "cmd.exe"), (Join-Path $Temp "other.exe")) { [IO.File]::WriteAllText($Program, "") }
        if (-not (Get-Item -Force -LiteralPath $Linked -ErrorAction SilentlyContinue)) {
            # Uninstall itself requires elevation. A restricted token can create a junction
            # but still fail to read a file through it. Keep failures visible in elevated runs.
            $Restricted = $false
            if ($Kind -eq "Junction") {
                $Principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
                $Restricted = -not $Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
            }
            if ($Restricted -or $UnavailableProcessLink) {
                Write-Host "SKIP node process checks: the fixture link cannot expose ragon.exe"
                return
            }
        }
        $To = $Bin
        foreach ($Hop in 1..17) { $To = (New-Item -ItemType $Kind -Path (Join-Path $Far "$Hop") -Value $To).FullName }
        $Endless = Join-Path $To "ragon.exe"
        $Me = "S-1-5-21-1-2-3-1001"
        $Him = "S-1-5-21-1-2-3-1002"
        $File = Join-Path $State "server.json"
        $W = @{ List = @(); Task = $null; Answer = 0; Stubborn = @(); Refuse = $false; Events = (New-Object Collections.Generic.List[string]); Gone = @{}; Restart = $null; Swap = @{}; Listens = @{}; After = $null }
        function New-Row($Id, $Parent, $Path, $Start, $Owner = $Me, $User = "u", $Service = $false) {
            @{ Id = $Id; Parent = $Parent; Path = $Path; Start = "$Start"; Owner = $Owner; User = $User; Service = $Service; Name = "$Path".Replace("\", "/").Split("/")[-1] }
        }
        # A process whose program Windows does not say.
        function New-Closed($Id, $Name, $Start = 1) { return (New-Row $Id 0 "" $Start "" "") + @{ Closed = $true } | ForEach-Object { $_.Name = $Name; $_ } }
        $Hooks = @{
            Me = { $Me }.GetNewClosure()
            WebState = { $State }.GetNewClosure()
            Processes = { @($W.List | Where-Object { -not $W.Gone[$_.Id] }) }.GetNewClosure()
            Hold = {
                param($Id)
                $Row = if ($W.Swap[$Id]) { $W.Swap[$Id] } else { @($W.List | Where-Object { $_.Id -eq $Id })[0] }
                if ($Row.Closed) { throw "Access is denied" }
                # The closure below takes only what is this block's own.
                $World = $W
                @{
                    Id = $Id; Parent = $Row.Parent; Path = $Row.Path; Started = $Row.Start; Owner = $Row.Owner; User = $Row.User
                    End = {
                        if ($World.Stubborn -contains $Id) { throw "Access is denied" }
                        $World.Events.Add("end $Id"); $World.Gone[$Id] = $true
                        if ($World.After) { $Next = $World.After; $World.After = $null; & $Next }
                    }.GetNewClosure()
                }
            }.GetNewClosure()
            Answers = { param($State, $Port) $W.Answer }.GetNewClosure()
            Listens = { param($Id, $Port) if ($null -eq $W.Listens) { throw "no table" }; $W.Listens[[int]$Port] -eq $Id }.GetNewClosure()
            Sid = { param($Name) if ($Name -eq $NodeJobAccount) { "S-1-5-21-1-2-3-1009" } }.GetNewClosure()
            WebTask = { $W.Task }.GetNewClosure()
            RemoveTask = {
                param($Task)
                if ($W.Refuse) { throw "Access is denied" }
                $W.Events.Add("removetask $($Task.Name)"); $W.Task = $null
                if ($W.Restart) { $W.List += $W.Restart; [IO.File]::WriteAllText($File, "{`"pid`": $($W.Restart.Id), `"started`": `"$($W.Restart.Start)`"}") }
            }.GetNewClosure()
        }
        function Reset($List, $Record) {
            $W.List = @($List); $W.Answer = 0; $W.Stubborn = @(); $W.Refuse = $false; $W.Gone = @{}; $W.Restart = $null; $W.Swap = @{}; $W.Listens = @{}; $W.After = $null
            $W.Events.Clear()
            $W.Task = @{ Name = "Ragon web (PC u)"; Owner = $Me; Execute = "conhost.exe"; Arguments = "--headless `"$Linked`" web serve --lan --port 3101 --log `"$(Join-Path $State 'web.log')`"" }
            [IO.File]::WriteAllText($File, $Record)
        }
        # An error is among the events, so the check that follows shows it.
        function Stop-It { try { Stop-NodeProcesses $Paths $Hooks } catch { $W.Events.Add("error: $($_.Exception.Message)") } }
        function Events { $W.Events -join "|" }
        $Record = '{"pid": 10, "port": 3101, "started": "110"}'
        $Service = @((New-Row 20 4 $Exe 20 "S-1-5-80-1" "ragon-node" $true), (New-Row 21 20 (Join-Path $Paths.Root "current/engine/ragon-serve.exe") 21 "S-1-5-80-1" "ragon-node"))
        $Page = @((New-Row 10 5 $Linked 110), (New-Row 11 10 $Exe 111))
        $Apart = @(
            # The same name elsewhere, a folder whose name only begins with the node's, a session's shell.
            (New-Row 12 1 (Join-Path $Temp "ragon.exe") 112), (New-Row 13 1 "$($Paths.Root)X/ragon.exe" 113), (New-Row 14 11 (Join-Path $Temp "cmd.exe") 114),
            (New-Row 22 1 $Exe 122 "S-1-5-21-1-2-3-1009" $NodeJobAccount))

        Reset ($Service + $Page + $Apart) $Record
        Stop-It
        Check "the page, what it started and its task go, and nothing else" (Events) "removetask Ragon web (PC u)|end 10|end 11"
        Check "with the record of the server that was ended" "$(Test-Path -LiteralPath $File)" "False"

        Reset ($Service + $Page) $Record
        $W.Restart = New-Row 15 5 $Exe 150
        Stop-It
        Check "one that the task started just before it went is ended too" (Events) "removetask Ragon web (PC u)|end 10|end 11|end 15"

        Reset $Service $Record
        $W.Restart = New-Row 15 5 $Exe 150
        Stop-It
        Check "also when none ran before" (Events) "removetask Ragon web (PC u)|end 15"

        # What cannot be proven to be this account's page stops the uninstall before it changes anything.
        $Name = [regex]::Escape($Exe)
        $Refused = @(
            @("another account's page", @((New-Row 10 5 $Exe 110 $Him "other")), $Record, "process 10 \($Name, run by other\).*ragon web stop.*as that user"),
            @("a page whose account cannot be read", @((New-Row 10 5 $Exe 110 "" "")), $Record, "process 10 \($Name, its account cannot be read\)"),
            @("a session of this account", ($Page + (New-Row 30 1 $Exe 130)), $Record, "process 30 \($Name\)"),
            @("a number that was given out again", @((New-Row 10 5 $Exe 999)), $Record, "process 10 "),
            @("a record without a time that nothing proves", $Page, '{"pid": 10, "port": 3101}', "process 10 .*process 11 "),
            @("a child older than the page", @((New-Row 10 5 $Exe 110), (New-Row 11 10 $Exe 90)), $Record, "process 11 "),
            @("a page whose program is not listed", @((New-Closed 10 "ragon.exe" 110)), $Record, "process 10 "),
            @("a program of the node that is not listed and is in no record", @((New-Closed 40 "RAGON.exe" 140)), "", "process 40 "),
            @("the process of the record under any name", @((New-Closed 10 "System" 110)), $Record, "process 10 "),
            @("another account with the name of the job account", @((New-Row 22 1 $Exe 122 $Him $NodeJobAccount)), $Record, "process 22 .*run by $NodeJobAccount"),
            @("a page behind links that do not end", @((New-Row 10 5 $Endless 110)), $Record, "process 10 .*it may be one of the folder: the real place of .*its links do not end"),
            @("a page of another account behind such links, in no record", @((New-Row 10 5 $Endless 110 $Him "other")), "", "process 10 .*run by other; it may be one of the folder"),
            @("a page whose path is not there any more", @((New-Row 10 5 (Join-Path $Temp "unplugged/ragon.exe") 110)), $Record, "process 10 .*the real place of .*cannot be read"),
            @("a program with another name behind such links", @((New-Row 41 5 (Join-Path $To "tool.exe") 110)), "", "process 41 .*it may be one of the folder"),
            @("a record that cannot be read", $Page, '{"pid": 10', "server.json.*process 10 "),
            @("a process that cannot be opened", @(((New-Row 10 5 $Exe 110) + @{ Closed = $true })), $Record, "process 10 .*Access is denied")
        )
        foreach ($Case in $Refused) {
            Reset $Case[1] $Case[2]
            Throws "$($Case[0]) stops the uninstall" { Uninstall-RagonNode $Paths @{} $Hooks "" $true } "$($Case[3]).*Nothing was removed"
            Check "$($Case[0]): nothing ended, the task and the record stay" "$(Events)|$([bool]$W.Task)|$(Test-Path -LiteralPath $File)|$(Test-Path -LiteralPath $Paths.Root)" "|True|True|True"
        }

        Reset $Page '{"pid": 10, "port": 3101}'
        $W.Answer = 10
        $W.Listens = @{ 3101 = 10 }
        Stop-It
        Check "a record without a time is proven by the process that listens on its port" (Events) "removetask Ragon web (PC u)|end 10|end 11"

        # The record of v0.9.11.1, which made no task. On a second computer of the home its port sends
        # everybody to the primary, so no answer names the process.
        $Released = '{"https_urls":["https://pc.local:3101/"],"lan":true,"pid":10,"port":3101,"urls":["http://127.0.0.1:3101/"]}'
        Reset $Page $Released
        $W.Task = $null
        $W.Listens = @{ 3101 = 10 }
        Stop-It
        Check "the released page on a second computer" "$(Events)|$(Test-Path -LiteralPath $File)" "end 10|end 11|False"

        Reset $Page $Released
        $W.Listens = @{ 3101 = 77 }
        $W.Answer = 10
        Stop-It
        Check "an answer of another program on the port proves nothing" "$($W.Events.Count) $("$($W.Events[0])".Substring(0, 6))" "1 error:"

        # Written before the process started, which listens all the same (the clock was set back); nobody says
        # who listens; it started later and does not listen, but runs from the folder.
        foreach ($Case in @(@("a clock that was set back", 1, 10), @("a list of listeners that cannot be read", -1, $null), @("a later process with the number", 1, 77))) {
            Reset @(New-Row 10 5 $Linked ([DateTime]::UtcNow.AddHours($Case[1]).ToFileTimeUtc())) $Released
            $W.Listens = if ($null -eq $Case[2]) { $null } else { @{ 3101 = $Case[2] } }
            Throws "$($Case[0]) stops the uninstall" { Stop-NodeProcesses $Paths $Hooks } "process 10 .*Nothing was removed"
        }

        # Nobody may look at the process that has the number now; the list says that it is another one.
        Reset @((New-Closed 10 "svchost.exe" 999)) $Record
        Stop-It
        Check "a number that Windows gave to a program of its own" (Events) "removetask Ragon web (PC u)"
        Reset @((New-Closed 10 "svchost.exe" "")) $Record
        Throws "a number whose process has no start time stops the uninstall" { Stop-NodeProcesses $Paths $Hooks } "process 10 .*Nothing was removed"

        # A server writes its record between the look at the file and its removal.
        Reset @() $Record
        $Seen = Get-NodeWebRecord $File
        & {
            $script:Raced = 0
            function Get-NodeWebRecord([string]$At) {
                $script:Raced++
                if ($script:Raced -eq 2) { return @{ Text = "newer"; Written = [long]1 } }
                return $Seen
            }
            Remove-NodeWebRecord $Seen
        }
        Check "a record that took the place of the examined one is put back" "$(Test-Path -LiteralPath $File) $(@(Get-ChildItem -LiteralPath $State -Filter 'server.json*').Count)" "True 1"
        # And one that cannot be: the record of a server that is alive is kept, and the uninstall says where. A
        # folder has the name meanwhile, which fails on every system, or a third server's record, which stays.
        $Read = ${function:Get-NodeWebRecord}
        $Second = '{"pid": 50, "port": 3101, "started": "900"}'
        $Third = '{"pid": 60, "port": 3101, "started": "950"}'
        # Not $Record and $File, which the installer's functions name their own.
        $First, $Place = $Record, $File
        foreach ($Case in @(@("nothing", { New-Item -ItemType Directory -Path $Place | Out-Null }, "could not be put back \((?s:.+?)\)\. It is kept as .+: rename it to server\.json"), @("a third record", { [IO.File]::WriteAllText($Place, $Third) }, "The later one's is there"))) {
            foreach ($Entry in "Remove-NodeWebRecord", "Uninstall-RagonNode") {
                Reset $Page $Record
                $Seen = Get-NodeWebRecord $File
                $script:Between = $Case[1]
                $Why = & {
                    # The second server writes between the look at the record and its move, the third after it.
                    function Get-NodeWebRecord([string]$At) {
                        if ($At -ne $Place) { if ($script:Between) { $Put = $script:Between; $script:Between = $null; & $Put } ; return (& $Read $At) }
                        $Now = & $Read $At
                        if (($W.Gone[10] -or $Entry -like "Remove-*") -and $Now -and $Now.Text -ceq $First) { [IO.File]::WriteAllText($Place, $Second) }
                        return $Now
                    }
                    try { if ($Entry -like "Remove-*") { Remove-NodeWebRecord $Seen } else { Uninstall-RagonNode $Paths @{} $Hooks "" $true } } catch { $_.Exception.Message }
                }
                $Aside = @(Get-ChildItem -LiteralPath $State -File | Where-Object { $_.Name -like "server.json.*" -and $_.Name -ne "server.json" })
                Check "${Entry}: a record that cannot be put back over $($Case[0]) is kept" (@($Aside | ForEach-Object { [IO.File]::ReadAllText($_.FullName) }) -join "|") $Second
                Check "${Entry}: and named, over $($Case[0])" "$("$Why" -match $Case[2]) $($Aside.Count -and "$Why".Contains($Aside[0].FullName))" "True True"
                if ($Case[0] -eq "nothing") {
                    Check "${Entry}: the directory stays and the instruction names the saved copy" "$(Test-Path -LiteralPath $File -PathType Container) $($Aside.Count -eq 1 -and "$Why".Contains("It is kept as $($Aside[0].FullName): rename it to server.json"))" "True True"
                }
                if ($Case[0] -eq "a third record") { Check "${Entry}: the third record stays" ([IO.File]::ReadAllText($File)) $Third }
                if ($Entry -like "Uninstall-*") { Check "${Entry}: over $($Case[0]), what the page started has ended and the folder stays" "$(Events)|$(Test-Path -LiteralPath $Paths.Root)|$("$Why" -match 'was removed .*nothing else was')" "removetask Ragon web (PC u)|end 10|end 11|True|True" }
                $Aside | Remove-Item -Force
                if (Test-Path -LiteralPath $File -PathType Container) { [IO.Directory]::Delete($File) }
            }
        }
        Reset @() $Record
        $Seen = Get-NodeWebRecord $File
        [IO.File]::SetLastWriteTimeUtc($File, [DateTime]::UtcNow.AddHours(-1))
        Remove-NodeWebRecord $Seen
        Check "the same text written again is another record" "$(Test-Path -LiteralPath $File)" "True"

        # Windows does not say the program of its own processes; none of them has a name of the node's.
        Reset ($Page + (New-Closed 4 "System") + (New-Closed 100 "Registry") + (New-Closed 200 "Memory Compression") + (New-Closed 300 "vmmemWSL")) $Record
        Stop-It
        Check "Windows' own processes do not stop the uninstall" (Events) "removetask Ragon web (PC u)|end 10|end 11"

        Reset $Page $Record
        $Late = New-Row 16 10 $Exe 160
        $W.After = { $W.List += $Late }.GetNewClosure()
        Stop-It
        Check "what the page started while it was ended goes too" (Events) "removetask Ragon web (PC u)|end 10|end 11|end 16"

        Reset $Page $Record
        $Next = '{"pid": 10, "port": 3101, "started": "990"}'
        $W.After = { [IO.File]::WriteAllText($File, $Next) }.GetNewClosure()
        Stop-It
        Check "a record that was written after the look stays" "$(if (Test-Path -LiteralPath $File) { [IO.File]::ReadAllText($File) })" $Next

        Reset ($Page + (New-Row 30 1 (Join-Path $Temp "cmd.exe") 130)) $Record
        $Late = New-Row 31 30 $Exe 170
        $W.After = { $W.List += $Late }.GetNewClosure()
        Throws "a session that starts meanwhile stops the uninstall" { Uninstall-RagonNode $Paths @{} $Hooks "" $true } "process 31 .*removed.*web page was ended"

        Reset $Page $Record
        # Between the list and the handle the number went to a program elsewhere.
        $W.Swap = @{ 10 = (New-Row 10 1 (Join-Path $Temp "other.exe") 500); 11 = (New-Row 11 1 (Join-Path $Temp "other.exe") 501) }
        $W.Task = $null
        Stop-It
        Check "what is ended is what was held, not what the list said" (Events) ""

        # What `ragon web start` writes (the_task_that_web_start_writes_is_the_page_s in
        # ragon-rs/web/src/page_process/tests.rs has the same lines), for a node in the folder of this test.
        foreach ($Line in '--headless "C:\Program Files\Ragon\current\bin\ragon.exe" web serve --lan --port 3101 --log "C:\Users\u v\.ragon\web\web.log"',
            '--headless "C:\Program Files\Ragon\current\bin\ragon.exe" web serve --log "C:\Users\u v\.ragon\web\web.log"') {
            Reset @() $Record
            $W.Task = @{ Name = "Ragon web (PC u)"; Owner = $Me; Execute = "conhost.exe"; Arguments = $Line.Replace('C:\Program Files\Ragon\current\bin\ragon.exe', $Exe) }
            Stop-It
            Check "the task that the page's start writes goes" (Events) "removetask Ragon web (PC u)"
        }

        # Both mount folders expose the same files. Only the volume metadata is supplied by the fixture.
        $Mounts = @((Join-Path $Temp "mount-a"), (Join-Path $Temp "mount-b"))
        $Device = '\\?\Volume{0b0f6c1e-0000-0000-0000-1000000000ab}\'
        $MountPaths = $Paths.Clone()
        $MountPaths.Root = $Mounts[0]
        $Image = Join-Path $Mounts[1] "current/bin/ragon.exe"
        try {
            foreach ($Mount in $Mounts) { New-Item -ItemType $Kind -Path $Mount -Value $Paths.Root | Out-Null }
            & {
                function Get-Item {
                    param([switch]$Force, [string]$LiteralPath, $ErrorAction)
                    if ($LiteralPath -in $Mounts) {
                        return [pscustomobject]@{ Attributes = [IO.FileAttributes]::ReparsePoint; Target = $MountTarget }
                    }
                    Microsoft.PowerShell.Management\Get-Item @PSBoundParameters
                }
                function Get-CimInstance { param($ClassName, $ErrorAction) & $VolumeList }
                function Remove-NodeRollback { $W.Events.Add("rollback"); throw "unexpected rollback" }
                $DriveStandIn = $Paths.Root
                $MountTarget = $Device.Substring(4)
                $VolumeRow = [pscustomobject]@{ DeviceID = $Device.ToUpperInvariant(); DriveLetter = $DriveStandIn }
                $VolumeList = { $VolumeRow }
                Check "both mount folders resolve to the installed image" (Get-NodeRealPath $Image) (Get-NodeRealPath $Exe)
                Reset @((New-Row 30 1 $Image 130 $Him "other")) $Record
                Throws "uninstall sees the other account through the second mount" { Uninstall-RagonNode $MountPaths @{} $Hooks "" $true } 'process 30 .*run by other.*Nothing was removed'
                foreach ($Case in @(
                    @("no drive letter", { [pscustomobject]@{ DeviceID = $Device; DriveLetter = $null } }, $Device),
                    @("no volume row", { }, $Device),
                    @("a different volume row", { [pscustomobject]@{ DeviceID = "$Device-extra"; DriveLetter = $DriveStandIn } }, $Device),
                    @("ambiguous volume rows", { @($VolumeRow, $VolumeRow) }, $Device),
                    @("an unreadable volume list", { throw "no list" }, $Device),
                    @("no reparse target", { }, $null)
                )) {
                    $VolumeList = $Case[1]; $MountTarget = $Case[2]
                    foreach ($EntryPaths in $Paths, $MountPaths) {
                        Reset @((New-Row 30 1 $Image 130 $Him "other")) $Record
                        Throws "uninstall refuses $($Case[0]) under $($EntryPaths.Root)" { Uninstall-RagonNode $EntryPaths @{} $Hooks "" $true } 'the real place of .*cannot be read.*Nothing was removed'
                        Check "no change before refusal" "$(Events)|$([bool]$W.Task)|$([IO.File]::ReadAllText($File))|$([IO.File]::Exists($Exe))" "|True|$Record|True"
                    }
                }
            }
        } finally {
            foreach ($Mount in $Mounts) { if ([IO.Directory]::Exists($Mount)) { [IO.Directory]::Delete($Mount) } }
        }

        if ([Environment]::OSVersion.Platform -eq "Win32NT") {
            # Ask Windows for the second name of the test volume. No mount, service or process is changed.
            $Drive = [IO.Path]::GetPathRoot($Exe)
            $Volume = Get-CimInstance Win32_Volume -Filter "DriveLetter = '$($Drive.TrimEnd('\'))'" -ErrorAction Stop
            $VolumeImage = $Volume.DeviceID + $Exe.Substring($Drive.Length)
            Check "Windows drive and volume names resolve to the same image" (Get-NodeRealPath $VolumeImage) (Get-NodeRealPath $Exe)
            & {
                function Get-CimInstance { throw "volume identity unavailable" }
                function Remove-NodeRollback { $W.Events.Add("rollback"); throw "unexpected rollback" }
                Reset @((New-Row 30 1 $VolumeImage 130 $Him "other")) $Record
                Throws "uninstall refuses the unreadable Windows volume" { Uninstall-RagonNode $Paths @{} $Hooks "" $true } 'the real place of .*cannot be read.*Nothing was removed'
                Check "the native refusal precedes all changes" "$(Events)|$([bool]$W.Task)|$([IO.File]::ReadAllText($File))|$([IO.File]::Exists($Exe))" "|True|$Record|True"
            }
        }

        # The installer's own list of processes, over a machine that is made up: a row without a creation date
        # or a program stays in it.
        $Table = @($Tree.FindAll({ param($Node) $Node -is [Management.Automation.Language.HashtableAst] -and @($Node.KeyValuePairs | Where-Object { "$($_.Item1)" -in "Processes", "RemoveTask" }).Count -eq 2 }, $true))[0]
        $Asked = & {
            function Get-CimInstance([string]$Class, [string]$Filter) {
                if ($Class -eq "Win32_Service") { return [pscustomobject]@{ Name = $NodeServiceName; ProcessId = 20 } }
                foreach ($Id in 4, 10, 20) { [pscustomobject]@{ ProcessId = $Id; ParentProcessId = 1; Name = "p$Id.exe"; ExecutablePath = $(if ($Id -eq 20) { $Exe }); CreationDate = $(if ($Id -ne 10) { [DateTime]::FromFileTimeUtc(500) }) } }
            }
            & (. ([scriptblock]::Create($Table.Extent.Text))).Processes
        }
        Check "every process is in the list" (@($Asked | ForEach-Object { "$($_.Id) $($_.Name) $($_.Start) $($_.Service)" }) -join "|") "4 p4.exe 500 False|10 p10.exe  False|20 p20.exe 500 True"

        # Tasks that are not this account's page for this node.
        $Task = { param($Owner, $Execute, $Arguments) @{ Name = "Ragon web (PC u)"; Owner = $Owner; Execute = $Execute; Arguments = $Arguments } }
        $Serve = "--headless `"$Exe`" web serve"
        foreach ($Case in @(
                @("another account's", (& $Task $Him "conhost.exe" $Serve)), @("one of no account", (& $Task "" "conhost.exe" $Serve)),
                @("another program's", (& $Task $Me "cmd.exe" $Serve)), @("one that only names the folder", (& $Task $Me "conhost.exe" "--headless C:\Tools\backup.exe `"$Exe`" web serve")),
                @("one with more words", (& $Task $Me "conhost.exe" "$Serve --other")), @("the client's", (& $Task $Me "conhost.exe" "--headless C:\Users\u\ragon.exe web serve")))) {
            Reset @() $Record
            $W.Task = $Case[1]
            Stop-It
            Check "$($Case[0]) task stays" "$(Events)|$([bool]$W.Task)" "|True"
        }
        Reset $Page $Record
        $W.Task = & $Task $Me "conhost.exe" "--headless `"$Endless`" web serve"
        Throws "a task whose program may be anywhere stops the uninstall" { Uninstall-RagonNode $Paths @{} $Hooks "" $true } "the real place of .*its links do not end.*Nothing was removed"
        Check "and nothing has ended" "$(Events)|$([bool]$W.Task)|$(Test-Path -LiteralPath $Paths.Root)" "|True|True"

        Reset $Page $Record
        $W.Refuse = $true
        Throws "a task that cannot be removed stops the uninstall" { Uninstall-RagonNode $Paths @{} $Hooks "" $true } 'the task "Ragon web \(PC u\)".*could not be removed: Access is denied\. Nothing was removed\.'
        Check "and the page runs on" "$(Events)|$(Test-Path -LiteralPath $File)|$(Test-Path -LiteralPath $Paths.Root)" "|True|True"

        Reset $Page $Record
        $W.Stubborn = @(10)
        Throws "a page that does not end stops the uninstall, which says what has gone" { Uninstall-RagonNode $Paths @{} $Hooks "" $true } "process 10 .*could not be ended: Access is denied.*ragon web stop.*The task `"Ragon web \(PC u\)`".*was removed.*nothing else was"
        Check "and the folder and the record stay" "$(Events)|$(Test-Path -LiteralPath $File)|$(Test-Path -LiteralPath $Paths.Root)" "removetask Ragon web (PC u)|True|True"
    } finally {
        # The junction first: what it leads to is removed below.
        foreach ($Junction in @($Paths.LinkBin) + @(17..1 | ForEach-Object { Join-Path $Far "$_" })) { if (Test-Path -LiteralPath $Junction) { [IO.Directory]::Delete($Junction) } }
        Remove-Item -Recurse -Force $Temp -ErrorAction SilentlyContinue
    }
}
if ($ProcessesOnly) {
    Test-NodeProcesses
    if ($Failures) { throw "$Failures of $Count node process checks failed" }
    if ($Count) { Write-Host "All $Count node process checks passed." }
    return
}

# The same consent path on Linux PowerShell and Windows PowerShell, with only
# temporary files and a recording adapter. This never runs the installer body.
function Test-SshConsent {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-ssh-consent-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $Temp | Out-Null
    try {
        $Sshd = Join-Path $Temp "sshd.fixture"
        $Config = Join-Path $Temp "sshd_config"
        $Record = Join-Path $Temp "node-ssh-consent"
        $Original = "Port 22`n"
        Set-Content -LiteralPath $Sshd -Value "recorded executable"
        [IO.File]::WriteAllText($Config, $Original)
        $Events = New-Object Collections.Generic.List[string]
        $State = @{ Status = "Stopped"; Startup = "Disabled"; CanAsk = $true; Answer = "no"; FailStart = $false; Account = $false; Enabled = $true }
        $Control = @{
            Read = { $Events.Add("read"); @{ Status = $State.Status; Startup = $State.Startup } }.GetNewClosure()
            Tell = { param($Line) $Events.Add("tell $Line") }.GetNewClosure()
            Ask = { param($Line) $Events.Add("ask $Line"); $State.Answer }.GetNewClosure()
            CanAsk = { $State.CanAsk }.GetNewClosure()
            Enabled = { param($Program) $State.Asked = $Program; $State.Enabled }.GetNewClosure()
            RequireConsole = { $Events.Add("console") }.GetNewClosure()
            Startup = { param($Mode) $Events.Add("startup $Mode"); $State.Startup = $Mode }.GetNewClosure()
            Start = {
                $Events.Add("start")
                if ($State.FailStart) { throw "recorded start failure" }
                $State.Status = "Running"
            }.GetNewClosure()
            Stop = { $Events.Add("stop"); $State.Status = "Stopped" }.GetNewClosure()
            Restart = { $Events.Add("restart") }.GetNewClosure()
            AccountSid = { param($Name) "S-1-5-21-1-2-3-1001" }
            EnableAccount = { param($Name) $Events.Add("enable $Name"); $State.Account = $true }.GetNewClosure()
            DisableAccount = { param($Name) $Events.Add("disable $Name"); $State.Account = $false }.GetNewClosure()
        }
        # The switch is what the installed ragon says of it; its own reader is checked in
        # ragon-rs/web/tests/primary_only.rs. Nothing but a clear yes is on.
        $OnWindows = $env:OS -eq "Windows_NT"
        $Number = 0
        foreach ($Case in @(
                @("yes", $true, '{"node_pairing_v2": true}', 0), @("no", $false, '{"node_pairing_v2": false}', 0),
                @("yes, then an error", $false, '{"node_pairing_v2": true}', 1),
                @("the usage of an older release", $false, 'Usage: ragon node', 2))) {
            $Number++
            $Ragon = Join-Path $Temp "ragon-$Number$(if ($OnWindows) { '.cmd' })"
            $Body = if ($OnWindows) { "@if not `"%1 %2`"==`"node features`" exit /b 9`r`n@echo $($Case[2])`r`n@exit /b $($Case[3])`r`n" }
                    else { "#!/bin/sh`n[ `"`$1 `$2`" = 'node features' ] || exit 9`necho '$($Case[2])'`nexit $($Case[3])`n" }
            [IO.File]::WriteAllText($Ragon, $Body)
            if (-not $OnWindows) { & chmod 755 $Ragon }
            $Said = Test-NodeSshConsentEnabled $Ragon
            Check "the switch, where ragon says $($Case[0])" ([bool]$Said) $Case[1]
            Check "no answer is told from a no, where ragon says $($Case[0])" ($null -eq $Said) ($Case[3] -ne 0)
        }
        Check "the switch, where ragon does not start" ($null -eq (Test-NodeSshConsentEnabled (Join-Path $Temp "absent.exe"))) $true

        $Validation = @{}
        function Invoke-NodeNative($Tool, $Arguments) {
            if ($Tool -ne $Sshd -or $Arguments.Count -ne 3 -or ($Arguments[0..1] -join " ") -ne "-t -f") {
                throw "Unexpected executable in SSH consent fixture"
            }
            $Validation.Path = $Arguments[2]
            $Validation.Live = [IO.File]::ReadAllText($Config)
            $Validation.Candidate = [IO.File]::ReadAllText($Validation.Path)
            $Events.Add("validate")
            return 0
        }

        $Enabled = $false
        Get-NodeSshConsent $Enabled $Config $Sshd $Control | Out-Null
        Check "off never touches the consent adapter" $Events.Count 0
        $Enabled = $true

        # Turned off while the question stood there: the yes changes nothing (tracker #385).
        $State.Answer = "yes"; $State.Enabled = $false
        Check "switched off during the question: a yes is no consent" ($null -eq (Get-NodeSshConsent $true $Config $Sshd $Control "client ragon")) $true
        Check "switched off during the question: it was asked, and the ragon given says so" "$(@($Events | Where-Object { $_ -like 'ask *' }).Count) $($State.Asked)" "1 client ragon"
        $State.Answer = "no"; $State.Enabled = $true
        $Events.Clear()

        $State.CanAsk = $false
        Check "noninteractive is declined" ($null -eq (Get-NodeSshConsent $Enabled $Config $Sshd $Control)) $true
        Check "noninteractive never reads or changes SSH" $Events.Count 0
        $State.CanAsk = $true
        Check "-NoSshd does not ask or read SSH state" ($null -eq (Get-NodeSshConsent $Enabled "" $Sshd $Control)) $true
        Check "-NoSshd does not call the adapter" $Events.Count 0
        $State.Answer = ""
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Check "blank answer declines" ($null -eq $Prior) $true
        $BeforePrompt = ($Events -join "|").Split("|") | Select-Object -First ($Events.Count - 1)
        Check "consent names the service and inbound access before asking" (($BeforePrompt -join " ") -match 'OpenSSH Server \(sshd\).*SSH logins.*firewall.*port 22') $true
        Check "consent prompt states the default" ($Events[$Events.Count - 1] -like 'ask *default: no*') $true
        Check "decline leaves sshd stopped with its prior startup" "$($State.Status) $($State.Startup)" "Stopped Disabled"
        Check "decline writes neither an sshd block nor an undo record" (([IO.File]::ReadAllText($Config) -eq $Original) -and -not (Test-Path $Record)) $true

        $State.Answer = "yes"
        $Events.Clear()
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $true
        Check "consent validates then starts sshd and enables the new account" ($Events.GetRange($Events.Count - 5, 5) -join ",") "read,validate,startup Automatic,start,enable RagonJob"
        Check "consent enables SSH for this run" "$($State.Status) $($State.Startup) $($State.Account)" "Running Automatic True"
        $Journal = [IO.File]::ReadAllText($Record)
        $Live = [IO.File]::ReadAllText($Config)
        Check "the validated content contains the new block and is installed" ($Validation.Candidate -ceq $Live -and $Live.Contains($NodeSshdBegin)) $true
        $CheckedBesideLive = $Validation.Path -cne $Config -and
            (Split-Path -Parent $Validation.Path) -ceq (Split-Path -Parent $Config) -and
            $Validation.Live -ceq $Original
        Check "the live configuration stays unchanged during validation" $CheckedBesideLive $true
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Throws "reapplying consent refuses to overwrite the previous state" { Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false } "already exists|file exists"
        Check "rerun keeps the first rollback record and config" (([IO.File]::ReadAllText($Record) -eq $Journal) -and ([IO.File]::ReadAllText($Config) -eq $Live)) $true

        $Events.Clear()
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "undo disables the new account and restores service state" "$($State.Status) $($State.Startup) $($State.Account)" "Stopped Disabled False"
        Check "undo removes only the owned SSH configuration and receipt" (([IO.File]::ReadAllText($Config) -eq $Original) -and -not (Test-Path $Record)) $true
        $Events.Clear()
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "repeating undo has no effect" $Events.Count 0

        $State.Status = "Running"
        $State.Startup = "Automatic"
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false
        $Events.Clear()
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "undo of an already running SSH service only reloads it" ($Events -join ",") "console,read,validate,restart"
        Check "undo preserves preexisting running and automatic SSH" "$($State.Status) $($State.Startup)" "Running Automatic"

        $Existing = "$Original$NodeSshdBegin`nMatch User RagonJob`n$NodeSshdEnd`n"
        [IO.File]::WriteAllText($Config, $Existing)
        $Events.Clear()
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "an existing SSH block is neither rewritten nor removed" ([IO.File]::ReadAllText($Config)) $Existing
        Check "an existing matching configuration does not restart SSH" ($Events -contains "restart") $false
        [IO.File]::WriteAllText($Config, $Original)

        # An administrator's later edit inside the block is theirs: undo keeps it and says so.
        foreach ($Edit in @(
                @{ Name = "a line added inside the block"; From = $NodeSshdEnd; To = "    AllowUsers admin`r`n$NodeSshdEnd" },
                @{ Name = "a value changed inside the block"; From = "PermitTTY no"; To = "PermitTTY yes" },
                @{ Name = "a block whose end marker is gone"; From = $NodeSshdEnd; To = "# mine now" },
                @{ Name = "a block whose begin marker is gone"; From = $NodeSshdBegin; To = "# mine now" },
                @{ Name = "a block with text behind its begin marker"; From = $NodeSshdBegin; To = "$NodeSshdBegin mine now" },
                @{ Name = "a block with text behind its end marker"; From = $NodeSshdEnd; To = "$NodeSshdEnd mine now" },
                @{ Name = "a block turned into the installer's other text"; From = "    DisableForwarding yes`r`n"; To = "" })) {
            [IO.File]::WriteAllText($Config, $Original)
            $State.Status = "Stopped"
            $State.Startup = "Manual"
            $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
            Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $true
            $Edited = [IO.File]::ReadAllText($Config).Replace($Edit.From, $Edit.To)
            [IO.File]::WriteAllText($Config, $Edited)
            $Events.Clear()
            Remove-NodeSshConsent $Record $Control $Sshd
            Check "undo keeps $($Edit.Name)" ([IO.File]::ReadAllText($Config)) $Edited
            Check "undo reports $($Edit.Name)" (@($Events | Where-Object { $_ -like "tell *$Config*changed after*" }).Count) 1
            Check "undo still restores the service and the account with $($Edit.Name)" "$($State.Status) $($State.Startup) $($State.Account) $(Test-Path $Record)" "Stopped Manual False False"
        }

        # Undo is refused away from the local console, before anything is read or changed.
        [IO.File]::WriteAllText($Config, $Original)
        $State.Status = "Running"
        $State.Startup = "Automatic"
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false
        $Live = [IO.File]::ReadAllText($Config)
        $Away = $Control.Clone()
        $Away.RequireConsole = { throw "run it from an elevated local console" }
        $Events.Clear()
        Throws "undo away from the console is refused" { Remove-NodeSshConsent $Record $Away $Sshd } "local console"
        Check "and touches neither service, account, block nor receipt" "$($Events -join ',') $([IO.File]::ReadAllText($Config) -ceq $Live) $(Test-Path $Record)" " True True"
        Remove-NodeSshConsent $Record $Control $Sshd

        # Edits around the block, and an editor's other line ends, do not make the block theirs.
        [IO.File]::WriteAllText($Config, $Original)
        $State.Status = "Running"
        $State.Startup = "Automatic"
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false
        [IO.File]::WriteAllText($Config, "# before`n" + [IO.File]::ReadAllText($Config).Replace("`r`n", "`n") + "# after`n")
        $Events.Clear()
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "undo removes the unchanged block and keeps the edits around it" ([IO.File]::ReadAllText($Config)) "# before`n$Original# after`n"
        Check "and reports no conflict" ($Events -join ",") "console,read,validate,restart"

        # The receipt names the one block that was installed. Cut short before that, it names both
        # texts, and undo leaves the block rather than guess.
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false
        $Receipt = Get-Content -LiteralPath $Record -Raw | ConvertFrom-Json
        Check "the receipt names the installed block alone" "$(@($Receipt.Blocks).Count) $([IO.File]::ReadAllText($Config).Contains(@($Receipt.Blocks)[0]))" "1 True"
        $Receipt.Blocks = @((Get-NodeSshdBlockText $NodeJobAccount $true), (Get-NodeSshdBlockText $NodeJobAccount $false))
        [IO.File]::WriteAllText($Record, ($Receipt | ConvertTo-Json -Compress))
        $Live = [IO.File]::ReadAllText($Config)
        $Events.Clear()
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "undo with an unclear receipt keeps the block" ([IO.File]::ReadAllText($Config)) $Live
        Check "and says what to remove" (@($Events | Where-Object { $_ -like "tell *$Config*cut short*$NodeSshdBegin*$NodeSshdEnd*" }).Count) 1
        Check "and restarts nothing" "$($Events -contains 'restart') $(Test-Path $Record)" "False False"

        # A file without a line end at its end is the same bytes again.
        [IO.File]::WriteAllText($Config, "Port 22")
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "undo adds no line end to the file" ([IO.File]::ReadAllText($Config)) "Port 22"
        [IO.File]::WriteAllText($Config, $Original)

        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        $State.Status = "Stopped"
        Throws "changed service state invalidates recorded consent" { Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $false } "changed while waiting"
        Check "stale consent writes no rollback receipt" (Test-Path $Record) $false

        $State.Status = "Stopped"
        $State.Startup = "Manual"
        $State.FailStart = $true
        $Prior = Get-NodeSshConsent $Enabled $Config $Sshd $Control
        Throws "start failure leaves a rollback receipt" { Invoke-NodeSshConsent $Prior $Config $Sshd $Record $Control $true } "recorded start failure"
        Check "partial application leaves its receipt for rollback" (Test-Path $Record) $true
        Remove-NodeSshConsent $Record $Control $Sshd
        Check "partial rollback restores original service and config" ("$($State.Status) $($State.Startup)" -eq "Stopped Manual" -and [IO.File]::ReadAllText($Config) -eq $Original) $true
    } finally { Remove-Item -LiteralPath $Temp -Recurse -Force }
}

# The pairing offer after the install: only behind the switch, with consent for SSH and at a console.
# Undo and uninstall must still take the block out where sshd cannot check the result: the server
# was removed (ProgramData\ssh\sshd_config stays), or the file fails sshd -t without the block too.
function Test-SshdRemoval {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-sshd-removal-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $Temp | Out-Null
    try {
        $Sshd = Join-Path $Temp "sshd.fixture"
        Set-Content -LiteralPath $Sshd -Value "recorded executable"
        $Config = Join-Path $Temp "sshd_config"
        $Record = Join-Path $Temp "node-ssh-consent"
        $Block = Get-NodeSshdBlockText "RagonJob" $true
        $Own = "Port 22`r`n"
        $Mode = @{ Rejects = ""; Consent = $false }
        function Invoke-NodeNative($Tool, $Arguments) {
            $script:NodeNativeOutput = @()
            if ($Tool -ne $Sshd) { return 0 }
            $Checked = [IO.File]::ReadAllText($Arguments[2])
            if ($Mode.Rejects -eq "every file") { return 255 }
            if ($Mode.Rejects -eq "without the block" -and -not $Checked.Contains($NodeSshdBegin)) { return 255 }
            return 0
        }
        function Stop-NodeProcesses { }
        function Remove-NodeRollback { }
        function Remove-NodeNightTimer { }
        function Save-NodeWayBack { }
        function Remove-NodeChoice { }
        function Start-Sleep { }
        $Control = @{
            Read = { $null }
            Tell = { }
            RequireConsole = { }
        }
        # Uninstall is followed to its first step after the block is gone, and ends there.
        $Hooks = @{
            SshControl = $Control
            JobService = { $null }
            RevokeCounters = { }
            RemoveFirewall = { if ($Mode.Consent) { throw "past the undo" } }
            RestartSshd = { throw "past the removal" }
        }
        $Paths = @{ Record = (Join-Path $Temp "record"); SshConsent = $Record; Bin = (Join-Path $Temp "bin"); Rescue = $Temp }
        function Reset-Sshd([bool]$Consent) {
            $Mode.Consent = $Consent
            [IO.File]::WriteAllText($Config, $Own + $Block)
            Remove-Item -LiteralPath $Record -ErrorAction SilentlyContinue
            if ($Consent) {
                New-NodeSshConsentRecord $Record @{ AddedBlock = $true; Config = $Config; Blocks = @($Block); AddedNewline = $false; CreatedUserSid = ""; Started = $false; Startup = "Disabled" }
            }
        }

        foreach ($Case in @(@("sshd.exe is gone", $null, ""), @("the file fails sshd -t by itself", $Sshd, "every file"))) {
            $Name = $Case[0]
            $Tool = $Case[1]
            $Mode.Rejects = $Case[2]
            $Tools = @{ Sc = "sc"; Ragon = "ragon"; Sshd = $Tool }

            Reset-Sshd $true
            $Said = try { Remove-NodeSshConsent $Record $Control $Tool; "" } catch { $_.Exception.Message }
            Check "undo where ${Name}: no error" $Said ""
            Check "undo where ${Name}: the block and the receipt are gone" "$([IO.File]::ReadAllText($Config) -ceq $Own) $(Test-Path -LiteralPath $Record)" "True False"

            Reset-Sshd $true
            Throws "uninstall with a consent where ${Name}: goes past the undo" { Uninstall-RagonNode $Paths $Tools $Hooks $Config $false } "past the undo"
            Check "uninstall with a consent where ${Name}: the block is gone" ([IO.File]::ReadAllText($Config)) $Own

            Reset-Sshd $false
            Throws "uninstall of a paired node where ${Name}: goes past the removal" { Uninstall-RagonNode $Paths $Tools $Hooks $Config $false } "past the removal"
            Check "uninstall of a paired node where ${Name}: the block is gone" ([IO.File]::ReadAllText($Config)) $Own
            Check "where ${Name}: no candidate file is left" (@(Get-ChildItem -LiteralPath $Temp -Filter "*.tmp").Count) 0
        }

        # What stays refused: a removal that would break a file sshd accepts, and any install edit unchecked.
        $Mode.Rejects = "without the block"
        Reset-Sshd $false
        Throws "a removal that breaks a file sshd accepted is refused" { Remove-NodeSshdBlock $Config $Sshd } "was not changed: sshd -t rejected it \(255\)"
        Check "and the file stays" ([IO.File]::ReadAllText($Config)) ($Own + $Block)
        [IO.File]::WriteAllText($Config, $Own)
        Throws "an install without sshd.exe still refuses" { Set-NodeSshdBlock $Config "RagonJob" $null } "not found"
        Check "and leaves the file" ([IO.File]::ReadAllText($Config)) $Own
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $Temp
    }
}

function Test-PairingRequest {
    $Record = [IO.Path]::GetTempFileName()
    try {
        $Events = New-Object Collections.Generic.List[string]
        $State = @{ CanAsk = $true; Answer = "yes"; Fail = $false; Enabled = $true }
        $Control = @{
            CanAsk = { $State.CanAsk }.GetNewClosure()
            Tell = { param($Line) $Events.Add("tell $Line") }.GetNewClosure()
            Ask = { param($Line) $Events.Add("ask"); if ($State.Off) { $State.Enabled = $false }; $State.Answer }.GetNewClosure()
            RunAs = {
                param($Name, $Password, $Program, $Words)
                if ($State.Fail) { throw "recorded logon failure" }
                $Events.Add("run $Name $Password $Program $Words")
            }.GetNewClosure()
            Paired = { [bool]$State.Paired }.GetNewClosure()
            Enabled = { param($Program) $State.Enabled }.GetNewClosure()
        }
        $ByHand = "tell To ask a primary to pair with this PC: runas /user:RagonJob `"cmd /k ragon node request --switched-on`""
        $Run = "run RagonJob fixture-word C:\r\ragon.exe node request --switched-on"

        Invoke-NodePairingRequest $false $Record "C:\r\ragon.exe" "fixture-word" $Control
        Check "switched off: no pairing offer" ($Events -join "|") ""
        $State.Enabled = $false
        Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "fixture-word" $Control
        Check "switched off while the install ran: no pairing offer" ($Events -join "|") ""
        $State.Enabled = $true
        Invoke-NodePairingRequest $true "$Record.absent" "C:\r\ragon.exe" "fixture-word" $Control
        Check "without consent for SSH: no pairing offer" ($Events -join "|") ""
        $State.CanAsk = $false
        Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "fixture-word" $Control
        Check "no console: no pairing offer" ($Events -join "|") ""
        $State.CanAsk = $true
        $State.Paired = $true
        Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "fixture-word" $Control
        Check "a paired PC is asked nothing" ($Events -join "|") ""
        $State.Paired = $false

        Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "fixture-word" $Control
        Check "yes makes the request as the job account" ($Events -join "|") "ask|$Run"
        $Events.Clear()
        # Turned off while the question stood there (tracker #385).
        $State.Off = $true
        Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "fixture-word" $Control
        Check "switched off during the question: a yes makes no request" ($Events -join "|") "ask|tell No primary was asked: node pairing was switched off in $env:USERPROFILE\.config\dreamference\config.toml."
        $State.Off = $false; $State.Enabled = $true
        $Events.Clear()
        foreach ($Answer in @("", "y", "no")) {
            $State.Answer = $Answer
            Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "fixture-word" $Control
            Check "answer '$Answer' makes no request and names the command" ($Events -join "|") "ask|$ByHand"
            $Events.Clear()
        }
        $State.Answer = "yes"
        Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "" $Control
        Check "a kept account: the command alone" ($Events -join "|") $ByHand
        $Events.Clear()
        $State.Fail = $true
        Invoke-NodePairingRequest $true $Record "C:\r\ragon.exe" "fixture-word" $Control
        Check "a failed login does not fail the install" ($Events -join "|") "ask|tell The pairing request did not start: recorded logon failure|$ByHand"
    } finally { Remove-Item -LiteralPath $Record }
}

# The installer's question (FRONTDOOR R2, OP25), through a recording adapter: nothing is read from the
# network or the console.
function Test-InstallKind {
    $Said = New-Object Collections.Generic.List[string]
    $Answers = New-Object Collections.Generic.Queue[string]
    $State = @{ CanAsk = $true; Look = 0; Code = 1; Fail = $false; Paired = $false; Typed = "typed-word"; Enabled = $true }
    $Control = @{
        CanAsk = { $State.CanAsk }.GetNewClosure()
        Tell = { param($Text) $Said.Add($Text) }.GetNewClosure()
        Ask = { param($Text) $Said.Add("ask $Text"); if ($Answers.Count -eq 0) { throw "no more answers" }; $Answers.Dequeue() }.GetNewClosure()
        Look = {
            param($Program, $Words)
            if ($null -eq $State.Look) { throw "recorded start failure" }
            $Said.Add("look $Program $Words"); if ($State.Off -eq "look") { $State.Enabled = $false }; $State.Look
        }.GetNewClosure()
        RunAs = {
            param($Name, $Password, $Program, $Words)
            if ($State.Fail) { throw "recorded logon failure" }
            $Said.Add("run $Name $Password $Program $Words"); $State.Code
        }.GetNewClosure()
        AskSecret = { param($Text) $Said.Add("secret $Text"); if ($State.Off -eq "password") { $State.Enabled = $false }; $State.Typed }.GetNewClosure()
        Paired = { $State.Paired }.GetNewClosure()
        Enabled = { param($Program) $Program -eq "C:\r\ragon.exe" -and $State.Enabled }.GetNewClosure()
    }
    $Reply = { param([string[]]$Lines) $Said.Clear(); $Answers.Clear(); foreach ($Line in $Lines) { $Answers.Enqueue($Line) } }.GetNewClosure()
    $Contract = [IO.File]::ReadAllText((Join-Path $PSScriptRoot "..\..\contracts\install-question.json")) | ConvertFrom-Json
    $Words = Get-NodeKindWords
    foreach ($Key in $Words.Keys) { Check "the words of every installer: $Key" $Words[$Key] $Contract.$Key }

    $Folder = Join-Path ([IO.Path]::GetTempPath()) ("ragon-join-" + [Guid]::NewGuid().ToString("N"))
    $Joining = Join-Path $Folder "joins-cluster"
    $Record = Join-Path $Folder "node-ssh-consent"
    & $Reply @("")
    Check "Enter is a first machine" (Get-NodeInstallKind $Control $Joining $false) "first"
    Check "the question comes first" $Said[0] $Contract.question
    Check "a first Windows machine is told it works alone" $Said[1] "  1. $($Contract.first): $($Contract.alone_note)"
    & $Reply @()
    Check "a closed console is no answer" ($null -eq (Get-NodeInstallKind $Control $Joining $false)) $true
    & $Reply @("2")
    Check "a node that was set up before is not asked" ($null -eq (Get-NodeInstallKind $Control $Joining $true)) $true
    $State.CanAsk = $false
    Check "nobody to ask: no question" ($null -eq (Get-NodeInstallKind $Control $Joining $false)) $true
    Check "and nothing is said" $Said.Count 0
    Check "and nothing is kept" (Test-Path -LiteralPath $Joining) $false
    $State.CanAsk = $true
    try {
        & $Reply @("what", "2")
        Check "another answer is asked again" (Get-NodeInstallKind $Control $Joining $false) "join"
        Check "the answer is kept at once" (Test-Path -LiteralPath $Joining) $true
        & $Reply @("1")
        Check "a stopped install goes on with it" (Get-NodeInstallKind $Control $Joining $true) "join"
        Check "without a question" ($Said -join "|") "Going on with `"$($Contract.join)`", as answered before (to leave it a machine that works alone: Remove-Item '$Joining')."

        $State.Paired = $true
        & $Reply @()
        Check "paired by hand since: nothing to go on with" ($null -eq (Get-NodeInstallKind $Control $Joining $true)) $true
        Check "and the answer is done with after that pairing" ("$(Test-Path -LiteralPath $Joining) $($Said.Count)") "False 0"
        [IO.File]::WriteAllText($Joining, "join"); $State.Paired = $false

        $Run = "run RagonJob fixture-word C:\r\ragon.exe node request --join --switched-on"
        $ByHand = "runas /user:RagonJob `"cmd /k ragon node request --switched-on`""
        $Look = "look C:\r\ragon.exe node request --join --switched-on"
        & $Reply @()
        Check "without SSH it stays a join" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
        Check "looks for a primary first" $Said[0] $Look
        Check "names the way back, and makes no request" ($Said.Count -eq 2 -and $Said[1] -match "-Role node -Uninstall \(.*\), then run this install again at this PC and allow the SSH change") $true
        Check "and goes on later" (Test-Path -LiteralPath $Joining) $true
        # No primary on the network: a first machine after all, with or without SSH, and whether or not
        # this run knows the job account's password (tracker #1408, #1412).
        foreach ($Ssh in @($false, $true)) {
            if ($Ssh) { [IO.File]::WriteAllText($Record, "{}") }
            foreach ($Secret in @("fixture-word", "")) {
                $Case = "(SSH $Ssh, password known $([bool]$Secret))"
                [IO.File]::WriteAllText($Joining, "join")
                & $Reply @(); $State.Look = 4
                Check "no primary: a first machine instead $Case" (Invoke-NodeJoin $Record "C:\r\ragon.exe" $Secret $Control $Joining) "first"
                Check "only the look was made $Case" ($Said -join "|") $Look
                Check "is not a join at the next run $Case" (Test-Path -LiteralPath $Joining) $false
            }
        }
        [IO.File]::WriteAllText($Joining, "join")
        & $Reply @(); $State.Look = 1
        Check "no primary, but a join all the same" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
        Check "is not offered the first machine twice" $Said[1] "run RagonJob fixture-word C:\r\ragon.exe node request --switched-on"
        Check "and keeps the answer" (Test-Path -LiteralPath $Joining) $true
        & $Reply @(); $State.Look = $null
        Check "a look that does not start does not end the install" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
        Check "and the request offers it instead" ($Said -join "|").Contains("recorded start failure|$Run") $true
        $State.Look = 0

        # Switched off, an answer of this run or of an earlier one starts nothing (tracker #385).
        $State.Enabled = $false
        foreach ($Secret in @("fixture-word", "")) {
            & $Reply @()
            Check "switched off: still a join" (Invoke-NodeJoin $Record "C:\r\ragon.exe" $Secret $Control $Joining) "join"
            Check "switched off: no look, no password and no request" ($Said.Count -eq 1 -and $Said[0] -match "^Not paired yet: node pairing is off in .*then run this install again at this PC\.$") $true
            Check "switched off: the answer stays" (Test-Path -LiteralPath $Joining) $true
        }
        & $Reply @()
        Invoke-NodeJoin "$Record.absent" "C:\r\ragon.exe" "fixture-word" $Control $Joining | Out-Null
        Check "switched off without SSH: names the way back" ($Said.Count -eq 1 -and $Said[0] -match "remove the node with install.ps1 -Role node -Uninstall") $true
        $State.Enabled = $true
        # Turned off at the last question, the look's own or the password: no request goes out.
        foreach ($Case in @(@("look", "fixture-word", 2), @("password", "", 4))) {
            & $Reply @(); $State.Off = $Case[0]
            Check "switched off at the $($Case[0]): still a join" (Invoke-NodeJoin $Record "C:\r\ragon.exe" $Case[1] $Control $Joining) "join"
            Check "switched off at the $($Case[0]): no request, and it says why" ("$($Said.Count) $(($Said -join '|') -match 'run RagonJob') $($Said[$Said.Count - 1] -match '^Not paired yet: node pairing is off in ')") "$($Case[2]) False True"
            Check "switched off at the $($Case[0]): the answer stays" (Test-Path -LiteralPath $Joining) $true
            $State.Off = ""; $State.Enabled = $true
        }
        # A node of an earlier release does not know `node features`: this release's ragon.exe is asked,
        # and the node's own makes the request.
        $Older = $Control.Clone()
        $Older.Enabled = { param($Program) if ($Program -eq "C:\new\ragon.exe") { $State.Enabled } }.GetNewClosure()
        & $Reply @()
        Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Older $Joining "C:\new\ragon.exe" | Out-Null
        Check "an older node: this release is asked, the request goes out" ($Said[0] -eq $Look -and $Said[1] -eq $Run) $true
        $State.Enabled = $false; & $Reply @()
        Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Older $Joining "C:\new\ragon.exe" | Out-Null
        Check "an older node, switched off: names the file" ($Said.Count -eq 1 -and $Said[0] -match "node pairing is off in ") $true
        $State.Enabled = $true; & $Reply @()
        Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Older $Joining | Out-Null
        Check "no answer is not called switched off" ($Said.Count -eq 1 -and $Said[0] -match "did not say whether node pairing is on" -and $Said[0] -notmatch "node_pairing_v2") $true

        & $Reply @(); $State.Code = 1
        Check "not approved: still a join" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
        Check "asks as the job account" $Said[1] $Run
        Check "names the command that asks again" ($Said[2].EndsWith($ByHand)) $true
        Check "never says it was added" (($Said -join "|") -match "was added") $false
        Check "the answer stays" (Test-Path -LiteralPath $Joining) $true
        # Stopped with Ctrl-C, or left with Enter at the list, which a request without --join calls 0.
        foreach ($Code in @(130, 0)) {
            & $Reply @(); $State.Code = $Code
            Check "a request that ended with $Code is no pairing" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
            Check "the answer stays after $Code" ((Test-Path -LiteralPath $Joining) -and -not (($Said -join "|") -match "was added")) $true
        }
        $State.Code = 1

        & $Reply @(); $State.Fail = $true
        Check "a failed login does not end the install" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
        Check "and says why" $Said[1] "The pairing request did not start: recorded logon failure"
        $State.Fail = $false

        & $Reply @()
        Check "a kept account asks for its password" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "" $Control $Joining) "join"
        Check "at this console" $Said[2] "secret Password of RagonJob"
        Check "and makes the same request with it" $Said[3] $Run.Replace("fixture-word", "typed-word")
        & $Reply @(); $State.Typed = ""
        Check "no password: no request" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "" $Control $Joining) "join"
        Check "and the command that asks later" ($Said.Count -eq 5 -and $Said[3].EndsWith($ByHand)) $true
        Check "a skipped password keeps the answer" (Test-Path -LiteralPath $Joining) $true
        & $Reply @(); $State.Typed = "typed-word"; $State.Code = 4
        Check "a resumed request can end as a first machine" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "" $Control $Joining) "first"
        Check "which ends the join" (Test-Path -LiteralPath $Joining) $false
        [IO.File]::WriteAllText($Joining, "join"); $State.Code = 1
        $State.CanAsk = $false; & $Reply @()
        Check "nobody to ask: the command alone" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
        Check "and no request" $Said.Count 2
        $State.CanAsk = $true

        & $Reply @(); $State.Code = 0; $State.Paired = $true
        Check "paired is a join" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "join"
        Check "and it says so" $Said[2] "This PC was added to the cluster."
        Check "and the answer is done with" (Test-Path -LiteralPath $Joining) $false
        # tracker #1456: a resumed join. The request is a program of its own that waits for the admin, and
        # is paired some seconds after its window opened: the real wait, only without another account.
        if ($env:SystemRoot) {
            $Pin = Join-Path $Folder "pin"; $Request = Join-Path $Folder "request.cmd"
            [IO.File]::WriteAllText($Request, "@echo off`r`nping -n 4 127.0.0.1 >nul`r`necho key>`"$Pin`"`r`nexit /b 0`r`n")
            $Slow = $Control.Clone()
            $Slow.RunAs = { param($Name, $Password, $Program, $Words) Invoke-NodeWindow $Program "$Words & exit 0" $null }
            $Slow.RunAsAsked = { param($Name, $Line) Start-Process -FilePath $Request -WindowStyle Hidden; 0 }.GetNewClosure()
            $Slow.Enabled = { $true }
            $Slow.Paired = { Test-Path -LiteralPath $Pin }.GetNewClosure()
            [IO.File]::WriteAllText($Joining, "join")
            & $Reply @()
            Check "a resumed join waits for its request" (Invoke-NodeJoin $Record $Request "" $Slow $Joining) "join"
            Check "hears that the admin approved" ($Said -join "|").EndsWith("|This PC was added to the cluster.") $true
            Check "and its answer is done with" (Test-Path -LiteralPath $Joining) $false
        }
        # tracker #1568: the installer's own look, not a stand-in, wherever the key is kept.
        $Hook = $Tree.Find({ param($Node) $Node -is [Management.Automation.Language.HashtableAst] -and
            @($Node.KeyValuePairs | Where-Object { $_.Item1.Extent.Text -eq "Paired" }).Count -eq 1 }, $true)
        $Body = @($Hook.KeyValuePairs | Where-Object { $_.Item1.Extent.Text -eq "Paired" })[0].Item2.Extent.Text
        $Real = $Control.Clone(); $Real.Paired = [scriptblock]::Create($Body.Trim().Substring(1).TrimEnd("}"))
        $NodePaths = @{ NodeState = (Join-Path $Folder "ProgramData\Ragon\node") }
        $Profile1 = Join-Path $Folder "RagonJob"
        $Account = $null
        function Get-LocalUser { $Account }
        function Get-ItemProperty { @{ ProfileImagePath = $Profile1 } }
        $User = @{ SID = @{ Value = "S-1-5-21-1" } }
        foreach ($Case in @(@("the service", $NodePaths.NodeState, $null), @("the service, beside the account", $NodePaths.NodeState, $User), @("the job account", $Profile1, $User))) {
            $Account = $Case[2]
            $Key = Join-Path $Case[1] ".config\dreamference\primary-jwt.pub.pem"
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Key) | Out-Null
            [IO.File]::WriteAllText($Joining, "join"); & $Reply @(); $State.Code = 1
            Check "no key with $($Case[0]): not paired" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Real $Joining) "join"
            Check "and the join goes on without $($Case[0])" ("$(Test-Path -LiteralPath $Joining) $(($Said -join '|') -match 'was added')") "True False"
            [IO.File]::WriteAllText($Key, "key"); & $Reply @()
            Check "a key with $($Case[0]) ends the join" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Real $Joining) "join"
            Check "$($Case[0]): it says so, and what is missing" ("$(Test-Path -LiteralPath $Joining) $($Said -contains 'This PC was added to the cluster.') $(($Said -join '|') -match 'certificates --renew')") "False True True"
            [IO.File]::WriteAllText($Joining, "join"); & $Reply @()
            Check "$($Case[0]): the next run goes on with nothing" ($null -eq (Get-NodeInstallKind $Real $Joining $true)) $true
            Check "$($Case[0]): and keeps no answer" ("$(Test-Path -LiteralPath $Joining) $($Said.Count)") "False 0"
            # Closed to whoever installs, as the service writes it: there all the same.
            if ($env:SystemRoot) {
                & "$env:SystemRoot\System32\icacls.exe" $Key /inheritance:r /grant:r "*S-1-5-18:(F)" | Out-Null
                Check "$($Case[0]): a closed key counts" (& $Real.Paired) $true
            }
            Remove-Item -Force -LiteralPath $Key
        }

        [IO.File]::WriteAllText($Joining, "join"); $State.Code = 4; $State.Paired = $false
        Check "a first machine after all" (Invoke-NodeJoin $Record "C:\r\ragon.exe" "fixture-word" $Control $Joining) "first"
        Check "is not a join at the next run" (Test-Path -LiteralPath $Joining) $false
    } finally { Remove-Item -Recurse -Force -LiteralPath $Folder -ErrorAction SilentlyContinue }

    # The window ends with the program's own code, after the key that lets the person read it.
    if ($env:SystemRoot) {
        $Info = New-Object Diagnostics.ProcessStartInfo "$env:SystemRoot\System32\cmd.exe", (Get-NodeWindowWords "$env:SystemRoot\System32\cmd.exe" "/c exit 4")
        $Info.UseShellExecute = $false; $Info.RedirectStandardInput = $true; $Info.RedirectStandardOutput = $true
        $Window = [Diagnostics.Process]::Start($Info)
        $Window.StandardInput.WriteLine(""); $Window.StandardInput.Close()
        $Window.StandardOutput.ReadToEnd() | Out-Null; $Window.WaitForExit()
        Check "the window's exit code is the request's" $Window.ExitCode 4
        Check "the look's exit code is the program's" (Invoke-NodeLook "$env:SystemRoot\System32\cmd.exe" "/c exit 4") 4
    }

    $File = Join-Path ([IO.Path]::GetTempPath()) ("ragon-kind-" + [Guid]::NewGuid().ToString("N") + "\sub\install-kind")
    try {
        Save-NodeInstallKind $File "join"
        Check "the answer is one plain word" ([IO.File]::ReadAllText($File)) "join`n"
    } finally { Remove-Item -Recurse -Force -LiteralPath (Split-Path -Parent (Split-Path -Parent $File)) -ErrorAction SilentlyContinue }
}
function Test-LateSshModelRollback {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-model-rollback-" + [Guid]::NewGuid().ToString("N"))
    $Paths = Get-NodePaths (Join-Path $Temp "programs") (Join-Path $Temp "data")
    New-Item -ItemType Directory -Path $Paths.Models -Force | Out-Null
    try {
        $Model = Join-Path $Paths.Models "model.bin"
        $Backup = Join-Path $Paths.Models "old-model.bin"
        [IO.File]::WriteAllText($Model, "kept model")
        $EngineSource = (New-Item -ItemType Directory -Path (Join-Path $Temp "engine-source")).FullName
        [IO.File]::WriteAllText((Join-Path $EngineSource "ragon-serve.exe"), "engine")
        $Zip = Join-Path $Temp "engine.zip"
        [IO.Compression.ZipFile]::CreateFromDirectory($EngineSource, $Zip)
        $Archive = Join-Path $Temp "sidecars.zip"
        Copy-Item -LiteralPath $Zip -Destination $Archive
        $Expect = @{
            Engine = (Get-FileHash $Zip).Hash.ToLowerInvariant()
            SidecarZip = $Archive
            Sidecars = (Get-FileHash $Archive).Hash.ToLowerInvariant()
        }
        $Sshd = Join-Path $Temp "sshd.fixture"
        $Config = Join-Path $Temp "sshd_config"
        [IO.File]::WriteAllText($Sshd, "fixture")
        [IO.File]::WriteAllText($Config, "Port 22")
        $Tools = @{ Ragon = "ragon"; Sc = "sc"; Icacls = "icacls"; Sshd = $Sshd }
        $Reads = [Collections.Generic.Queue[string]]::new()
        $Reads.Enqueue("Stopped")
        $Reads.Enqueue("Running")
        $Told = [Collections.Generic.List[string]]::new()
        # After the yes, and before the change is made.
        $Switch = [Collections.Generic.Queue[bool]]::new([bool[]]@($true, $true))
        $Hooks = @{
            UserExists = { $true }
            JobService = { $null }
            SshControl = @{
                CanAsk = { $true }; Ask = { "yes" }; Tell = { param($Text) $Told.Add($Text) }.GetNewClosure()
                Enabled = { $Switch.Dequeue() }.GetNewClosure()
                Read = { @{ Status = $Reads.Dequeue(); Startup = "Manual" } }.GetNewClosure()
            }
        }

        # Stand-ins for Windows ACLs, service commands and the external sidecar program.
        function Test-NodePreflight { }
        function New-NodeClosedDir { }
        # The fixture builds the archive itself; the production path check is Windows-specific.
        function Expand-NodeZip($ArchivePath, $Destination) {
            [IO.Compression.ZipFile]::ExtractToDirectory($ArchivePath, $Destination)
        }
        function Uninstall-RagonNode($UninstallPaths, $UninstallTools, $UninstallHooks, $SshdConfig, $RemoveData) {
            $Calls.Add("uninstall keep-data=$(-not $RemoveData)")
        }
        $Calls = [Collections.Generic.List[string]]::new()
        function Invoke-NodeNative($Tool, $Arguments) {
            $script:NodeNativeOutput = @()
            if ($Tool -eq $Tools.Ragon) {
                $Calls.Add(($Arguments[0..1] -join " "))
                if ($Arguments[0] -eq "sidecars") {
                    switch ($Arguments[1]) {
                        "apply-models" {
                            [IO.File]::Move($Model, $Backup)
                            [IO.File]::WriteAllText($Model, "sidecar model")
                        }
                        "commit-models" { [IO.File]::Delete($Backup) }
                        "rollback-models" {
                            [IO.File]::Delete($Model)
                            [IO.File]::Move($Backup, $Model)
                        }
                    }
                }
            }
            return 0
        }

        Throws "reinstall reaches the late SSH check" {
            Install-RagonNode $Paths "v0.9.13" @() $Zip $Tools $Hooks @() @() $Config 8000 5 $Expect @() @{} $true
        } "changed while waiting for consent"
        Check "replacement and health check ran before cleanup" (($Calls -join "|") -like "*sidecars apply-models*sidecars health*uninstall keep-data=True") $true
        if ($script:Failures) { return }
        $Restored = [IO.File]::ReadAllText($Model) -ceq "kept model" -and
            -not $Calls.Contains("sidecars commit-models") -and $Calls.Contains("sidecars rollback-models")
        Check "a late SSH failure puts the replaced models back" $Restored $true

        # Turned off between the yes and the change (tracker #385): SSH stays as it is, the node is installed.
        $Paths = Get-NodePaths (Join-Path $Temp "programs2") (Join-Path $Temp "data2")
        New-Item -ItemType Directory -Path $Paths.Models -Force | Out-Null
        $Model = Join-Path $Paths.Models "model.bin"
        $Backup = Join-Path $Paths.Models "old-model.bin"
        [IO.File]::WriteAllText($Model, "kept model")
        $Calls.Clear(); $Told.Clear(); $Reads.Clear(); $Reads.Enqueue("Running")
        $Switch.Clear(); $Switch.Enqueue($true); $Switch.Enqueue($false)
        Check "switched off before the SSH change: the node is installed" (Install-RagonNode $Paths "v0.9.13" @() $Zip $Tools $Hooks @() @() $Config 8000 5 $Expect @() @{} $true) $true
        Check "switched off before the SSH change: sshd and the receipt are untouched" "$([IO.File]::ReadAllText($Config)) $(Test-Path -LiteralPath $Paths.SshConsent)" "Port 22 False"
        Check "switched off before the SSH change: it says so" ($Told[$Told.Count - 1]) "SSH was not set up: node pairing was switched off while the install ran."
    } finally { Remove-Item -LiteralPath $Temp -Recurse -Force }
}

function Test-FreshSidecarJournal {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-fresh-sidecars-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $Temp | Out-Null
    try {
        $EngineSource = (New-Item -ItemType Directory -Path (Join-Path $Temp "engine-source")).FullName
        [IO.File]::WriteAllText((Join-Path $EngineSource "ragon-serve.exe"), "engine")
        $Zip = Join-Path $Temp "engine.zip"
        [IO.Compression.ZipFile]::CreateFromDirectory($EngineSource, $Zip)
        $Expect = @{ Engine = (Get-FileHash $Zip).Hash.ToLowerInvariant() }
        $Expect.SidecarZip = $Zip
        $Expect.Sidecars = $Expect.Engine
        $Tools = @{ Ragon = "ragon"; Sc = "sc"; Icacls = "icacls" }
        $Hooks = @{ UserExists = { $true }; JobService = { $null } }

        function Test-NodePreflight { }
        function New-NodeClosedDir { }
        function Expand-NodeZip($ArchivePath, $Destination) {
            [IO.Compression.ZipFile]::ExtractToDirectory($ArchivePath, $Destination)
        }
        function Invoke-NodeNative($Tool, $Arguments) {
            $script:NodeNativeOutput = @()
            if ($Tool -eq $Tools.Ragon) {
                switch ($Arguments[0..1] -join " ") {
                    "sidecars apply-models" {
                        New-Item -ItemType Directory -Path (Split-Path -Parent $Journal) -Force | Out-Null
                        [IO.File]::WriteAllText($Journal, $JournalText)
                        New-Item -ItemType Directory -Path (Split-Path -Parent $Model) -Force | Out-Null
                        [IO.File]::WriteAllText($Model, "sidecar model")
                    }
                    "sidecars commit-models" { Remove-Item -LiteralPath $Journal }
                    "server status" { return 3 }
                }
            }
            return 0
        }

        foreach ($Case in @("fresh", "replacement", "unreadable")) {
            $Paths = Get-NodePaths (Join-Path $Temp "$Case-programs") (Join-Path $Temp "$Case-data")
            $Journal = Join-Path $Paths.Models ".rollback/journal.json"
            $Model = Join-Path $Paths.Models "whisper/small.bin"
            $JournalText = switch ($Case) {
                "fresh" { '{"replaced":[],"added":["whisper/small.bin"]}' }
                "replacement" { '{"replaced":["whisper/small.bin"],"added":[]}' }
                "unreadable" { '{"replaced":' }
            }
            Check "$Case install still reports that the engine is offline" (Install-RagonNode $Paths "v0.9.13" @() $Zip $Tools $Hooks @() @() "" 8000 1 $Expect) $false
            Check "$Case install leaves the live model in place" ([IO.File]::ReadAllText($Model)) "sidecar model"
            $Pending = Test-Path -LiteralPath $Journal
            Check "$Case install has the expected rollback journal state" $Pending ($Case -ne "fresh")
        }
    } finally { Remove-Item -LiteralPath $Temp -Recurse -Force }
}

if ($FreshSidecarsOnly) {
    Test-FreshSidecarJournal
    Write-Host "$($Count - $Failures) of $Count sidecar journal checks passed"
    if ($Failures) { exit 1 }
    exit 0
}

function Test-KeepDataUninstall {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-keep-data-" + [Guid]::NewGuid().ToString("N"))
    try {
        $Paths = Get-NodePaths (Join-Path $Temp "pf") (Join-Path $Temp "pd")
        New-Item -ItemType Directory -Force -Path $Paths.Bin, $Paths.Models, $Paths.NodeState | Out-Null
        [IO.File]::WriteAllText((Join-Path $Paths.Bin "ragon.exe"), "launcher")
        $Weight = Join-Path $Paths.Models "weights.bin"
        [IO.File]::WriteAllText($Weight, "weights")
        $Id = Get-NodeId $Paths
        $Hooks = @{
            Processes = { }; WebTask = { }; Sid = { }; Me = { "fixture" }; WebState = { $Temp }
            JobService = { }; RemoveFirewall = { }; Busy = { }
        }
        # The service manager and ACL tools are Windows-only. All file operations are real.
        function Invoke-NodeNative { return 0 }
        Uninstall-RagonNode $Paths @{ Ragon = "fixture"; Icacls = "fixture" } $Hooks "" $false | Out-Null
        Check "uninstall keeps the model weights" ([IO.File]::ReadAllText($Weight)) "weights"
        Check "uninstall clears the service state" (Test-Path -LiteralPath $Paths.NodeState) $false
        $Active = (Test-Path -LiteralPath $Paths.NodeId) -and [bool]([IO.File]::ReadAllText($Paths.NodeId).Trim())
        Check "kept data does not mark the machine as an active node" $Active $false
        Check "reinstall restores the same node identity" (Get-NodeId $Paths) $Id
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $Temp
    }
}

# Tracker #5004: data kept by an uninstall can hold the journal of an update whose models were never settled.
function Test-KeptSidecarJournal {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-kept-journal-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $Temp | Out-Null
    try {
        $EngineSource = (New-Item -ItemType Directory -Path (Join-Path $Temp "engine-source")).FullName
        [IO.File]::WriteAllText((Join-Path $EngineSource "ragon-serve.exe"), "engine")
        $Zip = Join-Path $Temp "engine.zip"
        [IO.Compression.ZipFile]::CreateFromDirectory($EngineSource, $Zip)
        $Sum = (Get-FileHash $Zip).Hash.ToLowerInvariant()
        $Expect = @{ Engine = $Sum; SidecarZip = $Zip; Sidecars = $Sum }
        $Tools = @{ Ragon = "ragon"; Sc = "sc"; Icacls = "icacls" }
        $Hooks = @{
            UserExists = { $true }; Processes = { }; WebTask = { }; Sid = { }; Me = { "fixture" }; WebState = { $Temp }
            JobService = { }; RemoveFirewall = { }; RevokeCounters = { }; Busy = { }
        }
        $Paths = Get-NodePaths (Join-Path $Temp "programs") (Join-Path $Temp "data")
        $Model = Join-Path $Paths.Models "whisper/small.bin"
        $Journal = Join-Path $Paths.Models ".rollback/journal.json"
        $Kept = Join-Path $Paths.Models ".rollback/whisper/small.bin"
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Model) | Out-Null
        [IO.File]::WriteAllText($Model, "first model")

        # Windows ACLs and services are stood in for. `ragon sidecars` keeps the rules of ragon-rs/node-package/src/models.rs.
        function Test-NodePreflight { }
        function New-NodeClosedDir { }
        function Expand-NodeZip($ArchivePath, $Destination) {
            [IO.Compression.ZipFile]::ExtractToDirectory($ArchivePath, $Destination)
        }
        function Invoke-NodeNative($Tool, $Arguments) {
            $script:NodeNativeOutput = @()
            if ($Tool -ne $Tools.Ragon) { return 0 }
            switch ($Arguments[0..1] -join " ") {
                "server status" { return 3 }
                "sidecars apply-models" {
                    if (Test-Path -LiteralPath $Journal) {
                        $script:NodeNativeOutput = @("an earlier update's models were never committed or rolled back ($Journal); roll back first")
                        return 1
                    }
                    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Kept) | Out-Null
                    [IO.File]::WriteAllText($Journal, '{"replaced":["whisper/small.bin"],"added":[]}')
                    [IO.File]::Move($Model, $Kept)
                    [IO.File]::WriteAllText($Model, "sidecar model")
                }
                "sidecars rollback-models" {
                    if (Test-Path -LiteralPath $Journal) {
                        [IO.File]::Delete($Model)
                        [IO.File]::Move($Kept, $Model)
                        Remove-Item -Recurse -Force -LiteralPath (Split-Path -Parent $Journal)
                    }
                }
                "sidecars commit-models" { Remove-Item -Recurse -Force -LiteralPath (Split-Path -Parent $Journal) -ErrorAction SilentlyContinue }
            }
            return 0
        }

        Install-RagonNode $Paths "v0.9.13" @() $Zip $Tools $Hooks @() @() "" 8000 1 $Expect | Out-Null
        Check "an unhealthy install keeps the journal of the model it replaced" (Test-Path -LiteralPath $Journal) $true
        Uninstall-RagonNode $Paths $Tools $Hooks "" $false | Out-Null
        Check "the uninstall keeps the models" (Test-Path -LiteralPath $Model) $true
        $Said = "installed"
        try { Install-RagonNode $Paths "v0.9.13" @() $Zip $Tools $Hooks @() @() "" 8000 1 $Expect | Out-Null } catch { $Said = $_.Exception.Message }
        Check "the node installs again over the data it kept" $Said "installed"
        Check "the new install has the archive's model" ([IO.File]::ReadAllText($Model)) "sidecar model"
        Check "the model kept for a rollback is the one from before both installs" $(if (Test-Path -LiteralPath $Kept) { [IO.File]::ReadAllText($Kept) }) "first model"
    } finally { Remove-Item -Recurse -Force -LiteralPath $Temp }
}

# Tracker #4764: the code of install.ps1 that edits the two PATHs, with the registry and the environment in memory.
function Test-PathChangeNotice {
    if (-not ("RagonTestEnvironment" -as [type])) {
        Add-Type -TypeDefinition @"
using System.Collections.Generic;
public static class RagonTestEnvironment {
    public static Dictionary<string, string> Values = new Dictionary<string, string>();
    public static int Changes;
    public static void SetEnvironmentVariable(string name, string value, string scope) {
        Changes++;
        if (string.IsNullOrEmpty(value)) Values.Remove(scope + ":" + name); else Values[scope + ":" + name] = value;
    }
}
"@
    }
    $Key = [pscustomobject]@{ Path = "C:\Windows"; Kind = $null }
    $Key | Add-Member ScriptMethod GetValue { $this.Path }
    $Key | Add-Member ScriptMethod GetValueNames { "Path" }
    $Key | Add-Member ScriptMethod GetValueKind { "ExpandString" }
    $Key | Add-Member ScriptMethod SetValue { param($Name, $Value, $Kind) $this.Path = $Value; $this.Kind = "$Kind" }
    $Key | Add-Member ScriptMethod Close { }
    $Machine = [pscustomobject]@{ Key = $Key }
    $Machine | Add-Member ScriptMethod OpenSubKey { $this.Key }
    function Say { }
    $Named = { param($Node) $Node -is [Management.Automation.Language.FunctionDefinitionAst] -and $Node.Name -eq "Edit-NodeMachinePath" }
    $Adds = { param($Node) $Node -is [Management.Automation.Language.IfStatementAst] -and $Node.Extent.Text.StartsWith('if (-not ($Entries -contains $InstallDir))') }
    $InMemory = { param($Node) $Node.Extent.Text.Replace("[Environment]::", "[RagonTestEnvironment]::").Replace("[Microsoft.Win32.Registry]::LocalMachine", '$Machine') }
    foreach ($Scope in @("Machine", "User")) {
        $Values = [RagonTestEnvironment]::Values
        $Values.Clear()
        $Values["${Scope}:RAGON_PATH_CHANGED"] = "somebody's own"
        [RagonTestEnvironment]::Changes = 0
        $Key.Path = "C:\Windows"
        $Key.Kind = $null
        if ($Scope -eq "Machine") {
            Invoke-Expression (& $InMemory $Tree.Find($Named, $true))
            Edit-NodeMachinePath "C:\Ragon" $true
        } else {
            $Entries = @("C:\Windows"); $Kind = "ExpandString"; $InstallDir = "C:\Ragon"
            Invoke-Expression (& $InMemory $Tree.Find($Adds, $true))
        }
        Check "the $Scope PATH has the program folder" $Key.Path "C:\Windows;C:\Ragon"
        Check "the $Scope PATH keeps its value kind" $Key.Kind "ExpandString"
        Check "Windows is told of the new $Scope PATH" ([RagonTestEnvironment]::Changes -ge 2) $true
        Check "the $Scope environment has what it had, and nothing else" (@($Values.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join "|") "${Scope}:RAGON_PATH_CHANGED=somebody's own"
        if ($Scope -eq "Machine") {
            [RagonTestEnvironment]::Changes = 0
            $Key.Kind = $null
            Edit-NodeMachinePath "C:\Ragon" $false
            Check "the Machine PATH removes the program folder" $Key.Path "C:\Windows"
            Check "the Machine PATH keeps its value kind on removal" $Key.Kind "ExpandString"
            Check "Windows is told of the Machine PATH removal" ([RagonTestEnvironment]::Changes -ge 2) $true
            Check "the Machine environment keeps what it had on removal" (@($Values.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join "|") "Machine:RAGON_PATH_CHANGED=somebody's own"
        }
    }
}

function Test-UnicodeNodeRecord {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-unicode-record-" + [Guid]::NewGuid().ToString("N"))
    try {
        $Paths = Get-NodePaths (Join-Path $Temp "pf") (Join-Path $Temp "pd")
        New-Item -ItemType Directory -Force -Path $Paths.Bin | Out-Null
        [IO.File]::WriteAllText((Join-Path $Paths.Bin "ragon.exe"), "launcher")
        $Choice = Join-Path (Join-Path $Temp ("caf" + [char]0xE9)) "node-choice"
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Choice) | Out-Null
        [IO.File]::WriteAllText($Choice, (Get-NodeChoiceText))
        Save-NodeRecord $Paths "v0.9.13" @() 8000 "" "" $Choice
        Check "the record starts at its first key, without a BOM" ([IO.File]::ReadAllBytes($Paths.Record)[0]) ([byte][char]"t")
        $SavedChoice = [IO.File]::ReadAllLines($Paths.Record) | Where-Object { $_ -like "choice=*" }
        $Hooks = @{
            Processes = { }; WebTask = { }; Sid = { }; Me = { "fixture" }; WebState = { $Temp }
            JobService = { }; RemoveFirewall = { }; Busy = { }
        }
        function Invoke-NodeNative { return 0 }
        Uninstall-RagonNode $Paths @{ Ragon = "fixture" } $Hooks "" $false | Out-Null
        Check "the recorded choice path round-trips" $SavedChoice "choice=$Choice"
        Check "uninstall removes the recorded choice file" (Test-Path -LiteralPath $Choice) $false
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $Temp
    }
}

function Test-ClientPublishFailure {
    $Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-client-publish-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $Temp | Out-Null
    try {
        $Target = Join-Path $Temp "ragon.exe"
        $Stage = Join-Path $Temp "missing.exe"
        [IO.File]::WriteAllText($Target, "old launcher")
        Throws "a missing staged binary fails publication" { Replace-ClientBinary $Stage $Target } "missing[.]exe"
        Check "failed publication keeps the launcher at its original path" (Test-Path -LiteralPath $Target) $true
        if (Test-Path -LiteralPath $Target) {
            Check "the old launcher bytes survive" ([IO.File]::ReadAllText($Target)) "old launcher"
        }
    } finally {
        Remove-Item -Recurse -Force -LiteralPath $Temp
    }
}

if ($LateSshOnly) {
    Test-LateSshModelRollback
    Write-Host "$($Count - $Failures) of $Count late SSH checks passed"
    if ($Failures) { exit 1 }
    return
}

if ($SshConsentOnly) {
    Test-SshConsent
    Test-SshdRemoval
    Test-PairingRequest
    if ($Failures) { throw "$Failures of $Count SSH consent checks failed" }
    Write-Host "All $Count SSH consent checks passed."
    return
}

if (-not $Regression -or $Regression -eq 5609) { Test-KeepDataUninstall }
if (-not $Regression -or $Regression -eq 5627) { Test-UnicodeNodeRecord }
if (-not $Regression -or $Regression -eq 5620) { Test-ClientPublishFailure }
if (-not $Regression -or $Regression -eq 5004) { Test-KeptSidecarJournal }
if (-not $Regression -or $Regression -eq 4764) { Test-PathChangeNotice }
if ($Regression) {
    if ($Failures -or -not $Count) { throw "$Failures of $Count regression checks failed" }
    Write-Host "All $Count regression checks passed."
    return
}

Test-NodeProcesses
Test-InstallKind
if ($KindOnly) {
    if ($Failures) { throw "$Failures of $Count install question checks failed" }
    Write-Host "All $Count install question checks passed."
    return
}


Test-LateSshModelRollback

Test-SshConsent
Test-SshdRemoval
Test-PairingRequest
Test-FreshSidecarJournal

$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-node-test-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Temp | Out-Null
try {
    $Log = Join-Path $Temp "calls.log"
    $env:RAGON_FAKE_LOG = $Log
    function New-Fake([string]$Name, [string]$ExitVar) {
        $Path = Join-Path $Temp "$Name.cmd"
        Set-Content -Path $Path -Encoding ASCII -Value @("@echo off", "echo $Name %* >> `"%RAGON_FAKE_LOG%`"", "if defined FAKE_STDERR echo noise 1>&2", "if `"%2`"==`"--help`" if not defined FAKE_NO_ADVERTISE echo usage server --advertise NODE_ID", "if `"%2`"==`"--help`" if not defined FAKE_NO_JOBS echo usage server [--jobs-dir D]", "if `"%2`"==`"--help`" if defined FAKE_SETUP echo server setup [--plan]", "if `"%~3`"==`"--install-timer`" mkdir `"%~5\..\night\scheduled-task`"", "if `"%~3`"==`"--remove-timer`" rmdir `"%~5\..\night\scheduled-task`"", "if `"%2`"==`"uninstall`" if defined FAKE_UNINSTALL_SAYS echo %FAKE_UNINSTALL_SAYS%", "if `"%1`"==`"uninstall`" if defined FAKE_WATCHDOG_SAYS echo %FAKE_WATCHDOG_SAYS%", "if defined $ExitVar exit /b %$ExitVar%", "exit /b 0")
        return $Path
    }
    $Tools = @{ Sc = (New-Fake "sc" "FAKE_SC_EXIT"); Icacls = (New-Fake "icacls" "FAKE_ICACLS_EXIT"); Ragon = (New-Fake "ragon" "FAKE_RAGON_EXIT"); Sshd = (New-Fake "sshd" "FAKE_SSHD_EXIT") }
    $Calls = New-Object Collections.ArrayList
    $Foreign = New-Object Collections.ArrayList
    $Loose = New-Object Collections.ArrayList
    $Running = New-Object Collections.ArrayList
    $Users = New-Object Collections.ArrayList
    $JobServices = @{}
    [void]$Users.Add("CodexSandboxOffline"); [void]$Users.Add("CodexSandboxOnline")
    $Hooks = @{
        UserExists = { param($Name) $Users -contains $Name }.GetNewClosure()
        NewUser = { param($Name) [void]$Users.Add($Name); [void]$Calls.Add("newuser $Name") }.GetNewClosure()
        RemoveUser = { param($Name) $Users.Remove($Name); [void]$Calls.Add("removeuser $Name") }.GetNewClosure()
        AddPath = { param($Dir) [void]$Calls.Add("addpath $Dir") }.GetNewClosure()
        RemovePath = { param($Dir) [void]$Calls.Add("removepath $Dir") }.GetNewClosure()
        RestartSshd = { [void]$Calls.Add("restartsshd") }.GetNewClosure()
        RevokeCounters = { param($Service) [void]$Calls.Add("revokecounters $Service") }.GetNewClosure()
        # What is registered as the job service: the entry in $JobServices, or none.
        JobService = { param($Name) $JobServices[$Name] }.GetNewClosure()
        RemoveNightTask = { [void]$Calls.Add("removenighttask") }.GetNewClosure()
        # Never the machine's own firewall: a real node's rules carry the same names.
        RemoveFirewall = { param($Names) [void]$Calls.Add("removefirewall $($Names -join ',')") }.GetNewClosure()
        # Everything is owned by Administrators, except paths matching a pattern in $Foreign.
        # Every folder has the node's closed access list, except paths matching a pattern in $Loose
        # (inherited, Authenticated Users modify: what a folder made by hand under C:\ gets).
        Acl = { param($Path)
            if (@($Loose | Where-Object { $Path -like $_ }).Count) { @{ Protected = $false; Rules = @(@{ Sid = "S-1-5-18"; Account = "NT AUTHORITY\SYSTEM"; Rights = 0x1F01FF; Type = "Allow" }, @{ Sid = "S-1-5-11"; Account = "NT AUTHORITY\Authenticated Users"; Rights = 0x1301BF; Type = "Allow" }) } }
            else { @{ Protected = $true; Rules = @(@{ Sid = "S-1-5-18"; Account = "NT AUTHORITY\SYSTEM"; Rights = 0x1F01FF; Type = "Allow" }, @{ Sid = "S-1-5-32-544"; Account = "BUILTIN\Administrators"; Rights = 0x1F01FF; Type = "Allow" }, @{ Sid = "S-1-5-32-545"; Account = "BUILTIN\Users"; Rights = 0x1200A9; Type = "Allow" }) } } }.GetNewClosure()
        # Processes of the job and sandbox accounts: the names in $Running.
        Busy = { @($Running) }.GetNewClosure()
        # Never the machine's own processes or tasks (Test-NodeProcesses has its own).
        Processes = { @() }
        Sid = { $null } # No process in this fixture is exempt by account.
        Me = { "S-1-5-21-1-2-3-1001" }
        WebState = { Join-Path $Temp "no-web-state" }.GetNewClosure()
        WebTask = { $null }
        OwnerSid = { param($Path) if (@($Foreign | Where-Object { $Path -like $_ }).Count) { "S-1-5-21-1-2-3-1001" } else { "S-1-5-32-544" } }.GetNewClosure()
    }
    function Read-Log { if (Test-Path $Log) { @(Get-Content $Log) } else { @() } }
    function Reset-Log { Remove-Item -Force $Log -ErrorAction SilentlyContinue; $Calls.Clear() }

    # A client binary set and an engine zip.
    $Client = Join-Path $Temp "client"
    New-Item -ItemType Directory -Path $Client | Out-Null
    Set-Content -Path (Join-Path $Client "ragon.exe") -Value "fake ragon"
    Set-Content -Path (Join-Path $Client "codex-code-mode-host.exe") -Value "fake host"
    $Binaries = @((Join-Path $Client "ragon.exe"), (Join-Path $Client "codex-code-mode-host.exe"))
    $EngineDir = Join-Path $Temp "enginesrc"
    New-Item -ItemType Directory -Path (Join-Path $EngineDir "kernels") | Out-Null
    Set-Content -Path (Join-Path $EngineDir "ragon-serve.exe") -Value "fake engine"
    Set-Content -Path (Join-Path $EngineDir "kernels\a.co") -Value "code object"
    $Zip = Join-Path $Temp "engine.zip"
    [IO.Compression.ZipFile]::CreateFromDirectory($EngineDir, $Zip)
    $EmptySrc = Join-Path $Temp "emptysrc"; New-Item -ItemType Directory -Path $EmptySrc | Out-Null
    Set-Content -Path (Join-Path $EmptySrc "readme.txt") -Value "no engine"
    $BadZip = Join-Path $Temp "noengine.zip"
    [IO.Compression.ZipFile]::CreateFromDirectory($EmptySrc, $BadZip)
    $Slip = Join-Path $Temp "slip.zip"
    $Stream = [IO.File]::Create($Slip)
    $Archive = New-Object IO.Compression.ZipArchive($Stream, [IO.Compression.ZipArchiveMode]::Create)
    $Entry = $Archive.CreateEntry("..\..\evil.txt"); $Writer = New-Object IO.StreamWriter($Entry.Open()); $Writer.Write("x"); $Writer.Dispose()
    $Archive.Dispose(); $Stream.Dispose()

    function Get-Sha([string]$File) { (Get-FileHash -Algorithm SHA256 -LiteralPath $File).Hash.ToLower() }
    $BinaryHashes = @{ "ragon.exe" = (Get-Sha $Binaries[0]); "codex-code-mode-host.exe" = (Get-Sha $Binaries[1]) }
    function Expect([string]$ZipFile) { return @{ Engine = (Get-Sha $ZipFile); Binaries = $BinaryHashes } }

    function New-Prefix([string]$Name) {
        $Base = Join-Path $Temp $Name
        return Get-NodePaths (Join-Path $Base "pf") (Join-Path $Base "pd") (Join-Path $Base "link")
    }
    $Sshd = Join-Path $Temp "sshd_config"
    $SshdOriginal = "Port 22`r`nSubsystem sftp sftp-server.exe`r`n"
    [IO.File]::WriteAllText($Sshd, $SshdOriginal)

    # --- the table ---
    $Paths = New-Prefix "acl"
    $Acl = Get-NodeAclCommands $Paths @("CodexSandboxOffline", "CodexSandboxOnline") 'NT SERVICE\ragon-node' "RagonJob"
    Check "five ACL commands" $Acl.Count 5
    Check "root entries" ($Acl[0] -join " ") ("$($Paths.State) /inheritance:r /grant:r *S-1-5-18:(OI)(CI)(F) /grant:r *S-1-5-32-544:(OI)(CI)(F) /grant:r NT SERVICE\ragon-node:(OI)(CI)(M) /grant:r RagonJob:(OI)(CI)(RX)")
    Check "node id is a file: no inheritance flags, sandbox may read" ($Acl[2] -join " ") ("$($Paths.NodeId) /inheritance:r /grant:r *S-1-5-18:(F) /grant:r *S-1-5-32-544:(F) /grant:r NT SERVICE\ragon-node:(M) /grant:r RagonJob:(R) /grant:r CodexSandboxOffline:(R) /grant:r CodexSandboxOnline:(R)")
    Check "jobs: the job and both sandbox accounts modify" (($Acl[4] -join " ") -match "RagonJob:\(OI\)\(CI\)\(M\).*CodexSandboxOffline:\(OI\)\(CI\)\(M\).*CodexSandboxOnline:\(OI\)\(CI\)\(M\)") $true
    Check "models: the sandbox accounts never appear" (($Acl[1] -join " ") -match "Sandbox") $false
    $Night = Get-NodeNightCommands $Paths 'NT SERVICE\ragon-node'
    Check "three night folders closed" $Night.Count 3
    Check "a task's homes: SYSTEM, Administrators and the service alone, not inherited" ($Night[0] -join " ") ("$(Join-Path $Paths.State 'night\homes') /inheritance:r /grant:r *S-1-5-18:(OI)(CI)(F) /grant:r *S-1-5-32-544:(OI)(CI)(F) /grant:r NT SERVICE\ragon-node:(OI)(CI)(F)")
    Check "logs and reports likewise, never the job account" ((($Night[1] + $Night[2]) -join " ") -match "RagonJob|Sandbox") $false
    # The installer's own shape: the command assigned, then one icacls call with all of it.
    $Web = Get-NodeWebCommand $Paths 'NT SERVICE\ragon-node'
    Check "the web home: one command of eight arguments" $Web.Count 8
    Check "the web home: SYSTEM, Administrators and the service alone, not inherited" ($Web -join " ") ("$(Join-Path $Paths.State 'web') /inheritance:r /grant:r *S-1-5-18:(OI)(CI)(F) /grant:r *S-1-5-32-544:(OI)(CI)(F) /grant:r NT SERVICE\ragon-node:(OI)(CI)(F)")
    Check "never the job or sandbox accounts" (($Web -join " ") -match "RagonJob|Sandbox") $false
    Reset-Log
    Close-NodeWebHome $Paths $Tools 'NT SERVICE\ragon-node'
    $WebCalls = @(Read-Log | Where-Object { $_ -like "icacls*" })
    Check "closing the web home runs icacls once" $WebCalls.Count 1
    # (the service's grant holds a space, so the fake's log shows it quoted)
    Check "with the whole command" ($WebCalls[0] -like "icacls $(Join-Path $Paths.State 'web') /inheritance:r /grant:r *S-1-5-18:(OI)(CI)(F) /grant:r *S-1-5-32-544:(OI)(CI)(F) /grant:r *NT SERVICE\ragon-node:(OI)(CI)(F)*") $true
    Check "and the folder exists" (Test-Path -LiteralPath (Join-Path $Paths.State 'web') -PathType Container) $true
    Reset-Log

    # --- the web home's advert ---
    Check "web on by default" (Get-NodeWebAdvert @{}) '{"advertise":true,"web":true}'
    Check "-NoWeb turns it off" (Get-NodeWebAdvert @{ Off = $true }) '{"advertise":true,"web":false}'
    Check "the primary and its address" (Get-NodeWebAdvert @{ Primary = "node-p1"; PrimaryUrl = "https://primary.test:8000" }) '{"advertise":true,"web":true,"primary":"node-p1","primary_url":"https://primary.test:8000"}'
    Check "no primary: nothing to check" (Test-NodeWebSettings @{}) ""
    Check "a node id of letters, digits and hyphens" ((Test-NodeWebSettings @{ Primary = "..\x"; PrimaryUrl = "https://a:8000" }) -match "-WebPrimary") $true
    Check "an https address only" ((Test-NodeWebSettings @{ Primary = "p1"; PrimaryUrl = "http://a:8000" }) -match "-WebPrimaryUrl") $true
    Check "a good pair passes" (Test-NodeWebSettings @{ Primary = "p1"; PrimaryUrl = "https://primary.test:8000" }) ""

    # --- the host check ---
    Check "elevated Windows 11 x64 has no problem" (Test-NodeHost 26100 "x86_64" $true).Count 0
    Check "three problems found at once" (Test-NodeHost 19045 "aarch64" $false).Count 3

    # --- the sshd block ---
    Check "a block is written" (Set-NodeSshdBlock $Sshd "RagonJob" $Tools.Sshd) $true
    $Written = [IO.File]::ReadAllText($Sshd)
    Check "block names the job user" ($Written -match "Match User RagonJob") $true
    Check "block gives the account its own key file" ($Written -match "AuthorizedKeysFile .ssh/authorized_keys") $true
    Check "block disables every kind of forwarding" ($Written -match "DisableForwarding yes") $true
    Check "block forbids tty and forwarding" (($Written -match "PermitTTY no") -and ($Written -match "AllowTcpForwarding no") -and ($Written -match "GatewayPorts no")) $true
    Check "block has no ForceCommand (the first pairing login runs ragon node authorize)" ($Written -match "ForceCommand") $false
    Set-NodeSshdBlock $Sshd "RagonJob" $Tools.Sshd | Out-Null
    Check "a second write leaves one block" ([regex]::Matches([IO.File]::ReadAllText($Sshd), "BEGIN ragon-node").Count) 1
    Remove-NodeSshdBlock $Sshd $Tools.Sshd
    Check "removing the block restores the file" ([IO.File]::ReadAllText($Sshd)) $SshdOriginal
    $WithMatch = $SshdOriginal + "Match Group administrators`r`n    AuthorizedKeysFile __PROGRAMDATA__/ssh/administrators_authorized_keys`r`n"
    $SshdM = Join-Path $Temp "sshd_config_match"
    [IO.File]::WriteAllText($SshdM, $WithMatch)
    Set-NodeSshdBlock $SshdM "RagonJob" $Tools.Sshd | Out-Null
    $M = [IO.File]::ReadAllText($SshdM)
    Check "the block goes above the first existing Match block" ($M.IndexOf("Match User RagonJob") -lt $M.IndexOf("Match Group administrators")) $true
    Remove-NodeSshdBlock $SshdM $Tools.Sshd
    Check "and removing it restores that file too" ([IO.File]::ReadAllText($SshdM)) $WithMatch
    Check "a missing config is skipped" (Set-NodeSshdBlock (Join-Path $Temp "none") "RagonJob" $Tools.Sshd) $false
    Reset-Log
    Set-NodeSshdBlock $Sshd "RagonJob" $Tools.Sshd | Out-Null
    Check "the edited config is checked with sshd -t" (@(Read-Log | Where-Object { $_ -eq "sshd -t -f $Sshd " }).Count) 1
    Remove-NodeSshdBlock $Sshd $Tools.Sshd
    $env:FAKE_SSHD_EXIT = "1"
    Throws "a config sshd -t rejects is refused" { Set-NodeSshdBlock $Sshd "RagonJob" $Tools.Sshd } "was not changed: sshd -t rejected it \(1\)"
    Check "and the original bytes are back" ([IO.File]::ReadAllText($Sshd)) $SshdOriginal
    Remove-Item Env:\FAKE_SSHD_EXIT
    # An sshd older than OpenSSH 8.4 rejects DisableForwarding: the block is written without it.
    $OldSshd = Join-Path $Temp "oldsshd.cmd"
    Set-Content -Path $OldSshd -Encoding ASCII -Value @("@echo off", "echo oldsshd %* >> `"%RAGON_FAKE_LOG%`"", "findstr /i /c:DisableForwarding `"%3`" >nul && (echo %3: line 9: Bad configuration option: disableforwarding 1>&2 & exit /b 255)", "exit /b 0")
    Reset-Log
    Check "an sshd without DisableForwarding gets the block without it" (Set-NodeSshdBlock $Sshd "RagonJob" $OldSshd) $true
    $OldWritten = [IO.File]::ReadAllText($Sshd)
    Check "and the explicit list stays" ((-not ($OldWritten -match "DisableForwarding")) -and ($OldWritten -match "AllowTcpForwarding no") -and ($OldWritten -match "PermitTTY no")) $true
    Check "it was checked twice" (@(Read-Log | Where-Object { $_ -like "oldsshd -t*" }).Count) 2
    Remove-NodeSshdBlock $Sshd $Tools.Sshd
    Throws "without sshd.exe to check it, the config is not changed" { Set-NodeSshdBlock $Sshd "RagonJob" (Join-Path $Temp "no-sshd.exe") } "not found"
    Check "and stays as it was" ([IO.File]::ReadAllText($Sshd)) $SshdOriginal

    # --- the zip ---
    Check "a zip with an escaping entry is unsafe" (Test-ZipEntriesSafe $Slip (Join-Path $Temp "dest")) $false
    Check "an ordinary zip is safe" (Test-ZipEntriesSafe $Zip (Join-Path $Temp "dest")) $true
    Check "the verify step finds the engine in the zip" (Test-ZipHasEngine $Zip) $true
    Check "and refuses a zip without it before anything is installed" (Test-ZipHasEngine $BadZip) $false

    # --- owners ---
    Check "Administrators, SYSTEM and service SIDs are trusted owners" ((Test-NodeOwnerTrusted "S-1-5-32-544" @()) -and (Test-NodeOwnerTrusted "S-1-5-18" @()) -and (Test-NodeOwnerTrusted "S-1-5-80-1-2-3" @())) $true
    Check "a user is not, unless passed in" ((Test-NodeOwnerTrusted "S-1-5-21-1-2-3-1001" @()), (Test-NodeOwnerTrusted "S-1-5-21-1-2-3-1001" @("S-1-5-21-1-2-3-1001"))) "False True"

    # --- install ---
    $P = New-Prefix "ok"
    Reset-Log
    $Healthy = Install-RagonNode $P "v0.9.10" $Binaries $Zip $Tools $Hooks @() @("--model", "D:\m") $Sshd 8000 5 (Expect $Zip)
    Check "install reports healthy" $Healthy $true
    Check "ragon.exe is placed under the program folder" (Test-Path (Join-Path $P.Bin "ragon.exe")) $true
    Check "the engine is unpacked beside it" (Test-Path (Join-Path $P.Engine "kernels\a.co")) $true
    Check "the job account was made" ($Calls -contains "newuser RagonJob") $true
    $Lines = Read-Log
    $InstallLine = $Lines | Where-Object { $_ -like "ragon server install*" } | Select-Object -First 1
    Check "the service is made by ragon server install" ($InstallLine -match "^ragon server install --name ragon-node --state-dir .*node --host 127.0.0.1 --port 8000 --advertise [0-9a-f-]{36} --jobs-dir .*\\jobs -- .*ragon-serve.exe --model D:.m") $true
    Check "a node id was written, one line" ((Get-Content $P.NodeId).Count) 1
    Check "the junction gives the job account a space-free ragon.exe" (Test-Path (Join-Path $P.LinkBin "ragon.exe")) $true
    Check "and its path is on the machine PATH" ($Calls -contains "addpath $($P.LinkBin)") $true
    Check "sshd was restarted for the block" ($Calls -contains "restartsshd") $true
    Check "icacls took over the link folder and the state folder (owner, reset, ACL), set the five state items, closed the three night folders and the web home" (@($Lines | Where-Object { $_ -like "icacls*" }).Count) 15
    $WebAdvert = Join-Path $P.State "web\.config\dreamference\node-advertise.json"
    Check "the web home says the node shares its web UI" ((Get-Content -Raw $WebAdvert | ConvertFrom-Json).web) $true
    Check "the web home is closed before the advert is written in it" ((@($Lines | Where-Object { $_ -like "icacls*" })[-1]) -like "icacls $(Join-Path $P.State 'web') /inheritance:r*") $true
    Check "the night folders are made before they are closed" (@("homes", "logs", "reports" | Where-Object { Test-Path (Join-Path $P.State "night\$_") }).Count) 3
    Check "the state folder's owner is set before anything is written in it" (@($Lines | Where-Object { $_ -like "icacls*" })[0]) "icacls $($P.State) /setowner *S-1-5-32-544 /T /Q "
    Check "and its ACL is reset, then closed" ((@($Lines | Where-Object { $_ -like "icacls*" })[1..2]) -join "|") "icacls $($P.State) /reset /T /Q |icacls $($P.State) /inheritance:r /grant:r *S-1-5-18:(OI)(CI)(F) /grant:r *S-1-5-32-544:(OI)(CI)(F) "
    Check "the service was started" (@($Lines | Where-Object { $_ -eq "sc start ragon-node " }).Count -ge 1) $true
    Check "the service's start comes after its ACLs" ([array]::IndexOf($Lines, ($Lines | Where-Object { $_ -like "sc start*" } | Select-Object -First 1)) -gt [array]::IndexOf($Lines, ($Lines | Where-Object { $_ -like "icacls*" } | Select-Object -Last 1))) $true
    $TimerAt = [array]::FindIndex([string[]]$Lines, [Predicate[string]]{ param($l) $l -like "ragon night node --install-timer --jobs-dir $($P.Jobs)*" })
    Check "the Night Shift task is registered after the night folders are closed" ($TimerAt -gt [array]::FindLastIndex([string[]]$Lines, [Predicate[string]]{ param($l) $l -like "icacls *\night\*" })) $true
    Check "and before the service starts" ($TimerAt -lt [array]::FindIndex([string[]]$Lines, [Predicate[string]]{ param($l) $l -like "sc start*" })) $true
    Check "the record names what was created" ((Get-Content $P.Record) -join ";") "tag=v0.9.10;service=ragon-node;created=path:$($P.LinkBin),user:RagonJob,service:ragon-node;port=8000;state=$($P.NodeState);link=$($P.LinkBin);sshd=$Sshd;jobs=$($P.Jobs)"
    Check "the sshd block is in the config" ([IO.File]::ReadAllText($Sshd).Contains("BEGIN ragon-node")) $true
    Throws "a second install is refused" { Install-RagonNode $P "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "already installed"

    # --- -Port: the script's own node step, run with a port that is not the default ---
    $NodeStep = @($Tree.EndBlock.Statements | Where-Object { $_ -is [Management.Automation.Language.IfStatementAst] -and $_.Clauses[0].Item1.Extent.Text -eq '$Role -eq "node"' -and $_.Extent.Text.Contains("Install-RagonNode ") })
    Check "install.ps1 has one node install step" $NodeStep.Count 1
    $NodePaths = New-Prefix "port"
    $NodePaths.Choice = Join-Path $Temp "port\node-advertise.json"
    Reset-Log
    & {
        foreach ($Statement in $Tree.EndBlock.Statements) {
            if (($Statement -is [Management.Automation.Language.FunctionDefinitionAst] -and $Statement.Name -eq "Get-DefaultEngineArgs") -or
                ($Statement -is [Management.Automation.Language.AssignmentStatementAst] -and $Statement.Left.Extent.Text -eq '$DefaultModelFolders')) {
                Invoke-Expression $Statement.Extent.Text
            }
        }
        function Say([string]$Text) { }
        # The programs of this fixture do not run.
        function Test-NodeSshConsentEnabled([string]$Ragon) { return $true }
        $Role = "node"; $Port = 9123; $Tag = "v0.9.10"; $EngineArgs = @(); $NodeKind = "primary"
        $InstallDir = Split-Path -Parent $Binaries[0]
        $Ready = @($Binaries | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($_) })
        $NodeEngineZip = Join-Path $Temp "port-engine.zip"
        Copy-Item -LiteralPath $Zip -Destination $NodeEngineZip
        $NodeTools = $Tools; $NodeHooks = $Hooks; $NodeExpect = Expect $Zip; $NodeSshdConfig = ""
        $NodeTrustedAlso = @(); $NodeWeb = @{}; $PluginMirrorInstalled = $null
        $NodeKindFile = Join-Path $Temp "port-kind"; $NodeJoinFile = Join-Path $Temp "port-join"
        Invoke-Expression $NodeStep[0].Extent.Text
    }
    $Lines = Read-Log
    $InstallLine = [string]($Lines | Where-Object { $_ -like "ragon server install*" } | Select-Object -First 1)
    Check "-Port is where the service command probes the engine" ($InstallLine -match "--host 127\.0\.0\.1 --port 9123 ") $true
    Check "-Port is where the engine listens" ($InstallLine -match "--host 0\.0\.0\.0 --port 9123 ") $true
    Check "-Port is in the install record" (@(Get-Content $NodePaths.Record | Where-Object { $_ -eq "port=9123" }).Count) 1
    Check "-Port is what the health check asks" (@($Lines | Where-Object { $_ -like "ragon server status *--port 9123*" }).Count -ge 1) $true

    # --- -EngineArgs: the script's own parameters and node step, with engine arguments of the user's own ---
    $NodePaths = New-Prefix "engine-args"
    $NodePaths.Choice = Join-Path $Temp "engine-args\node-advertise.json"
    Reset-Log
    $Run = [scriptblock]::Create($Tree.ParamBlock.Extent.Text + "`n" + '
        foreach ($Statement in $Tree.EndBlock.Statements) {
            if (($Statement -is [Management.Automation.Language.FunctionDefinitionAst] -and $Statement.Name -eq "Get-DefaultEngineArgs") -or
                ($Statement -is [Management.Automation.Language.AssignmentStatementAst] -and $Statement.Left.Extent.Text -eq ''$DefaultModelFolders'')) {
                Invoke-Expression $Statement.Extent.Text
            }
        }
        function Say([string]$Text) { }
        # The programs of this fixture do not run.
        function Test-NodeSshConsentEnabled([string]$Ragon) { return $true }
        $Tag = "v0.9.10"; $NodeKind = "primary"
        $InstallDir = Split-Path -Parent $Binaries[0]
        $Ready = @($Binaries | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($_) })
        $NodeEngineZip = Join-Path $Temp "engine-args.zip"
        Copy-Item -LiteralPath $Zip -Destination $NodeEngineZip
        $NodeTools = $Tools; $NodeHooks = $Hooks; $NodeExpect = Expect $Zip; $NodeSshdConfig = ""
        $NodeTrustedAlso = @(); $NodeWeb = @{}; $PluginMirrorInstalled = $null
        $NodeKindFile = Join-Path $Temp "engine-args-kind"; $NodeJoinFile = Join-Path $Temp "engine-args-join"
        Invoke-Expression $NodeStep[0].Extent.Text')
    & $Run -Role node -EngineArgs "--model", "D:\my models\own", "--max-context", "4096"
    $InstallLine = ([string](Read-Log | Where-Object { $_ -like "ragon server install*" } | Select-Object -First 1)).TrimEnd()
    Check "-EngineArgs follow -- and the engine in the service command, and nothing else does" ($InstallLine -match ' -- \S*ragon-serve\.exe"? --model "D:\\my models\\own" --max-context 4096$') $true

    # --- the user's node choice (ragon web --lan reads it) ---
    Check "no choice file is written unless a path for it is given" (Get-Content $P.Record | Where-Object { $_ -like "choice=*" }) $null
    $PC = New-Prefix "choice"
    $PC.Choice = Join-Path $Temp "choice\home\.config\dreamference\node-advertise.json"
    Install-RagonNode $PC "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    Check "an advertising node's install writes the user's choice, without a byte-order mark" ([IO.File]::ReadAllBytes($PC.Choice)[0]) ([byte][char]"{")
    Check "advertised and sharing its web UI" ((Get-Content -Raw $PC.Choice).Trim()) '{"advertise": true, "web": true}'
    Check "the record names it" (@(Get-Content $PC.Record | Where-Object { $_ -eq "choice=$($PC.Choice)" }).Count) 1
    Uninstall-RagonNode $PC $Tools $Hooks "" $true | Out-Null
    Check "choice uninstall removes the distribution and data" "$(Test-Path -LiteralPath $PC.Root) $(Test-Path -LiteralPath $PC.State)" "False False"
    Check "uninstall removes the file it wrote" (Test-Path $PC.Choice) $false
    [IO.File]::WriteAllText($PC.Choice, '{"advertise": true, "web": false}')
    Install-RagonNode $PC "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    Uninstall-RagonNode $PC $Tools $Hooks "" $true | Out-Null
    Check "the user's own choice is neither rewritten nor removed" (Get-Content -Raw $PC.Choice).Trim() '{"advertise": true, "web": false}'

    # --- a tool that writes to stderr is not an error (Windows PowerShell 5.1 under Stop) ---
    $env:FAKE_STDERR = "1"
    $PS = New-Prefix "stderr"
    Check "install succeeds when the tools print to stderr" (Install-RagonNode $PS "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip)) $true
    Check "and so does uninstall" ((Uninstall-RagonNode $PS $Tools $Hooks "" $true) -join ",") "service,distribution,data"
    Remove-Item Env:\FAKE_STDERR
    Reset-Log

    # --- update rollback is taken back before anything is removed ---
    $PU = New-Prefix "rollback"
    Install-RagonNode $PU "v0.9.12" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    $PU.Rescue = New-Fake "rescue" "FAKE_RESCUE_EXIT"
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $PU.UpdateRecord) | Out-Null
    Set-Content -Path $PU.UpdateRecord -Value "{}"
    $env:FAKE_RESCUE_EXIT = "1"
    Reset-Log
    Throws "an undo that fails stops the uninstall" { Uninstall-RagonNode $PU $Tools $Hooks "" $true } "could not be taken back.*Nothing was removed"
    Check "with the node whole and its service started again" ((Test-Path $PU.Bin), (@(Read-Log)[-1] -like "sc start ragon-node*"), @(Read-Log | Where-Object { $_ -like "ragon server uninstall*" }).Count) "True True 0"
    $env:FAKE_RESCUE_EXIT = "0"
    Reset-Log
    Uninstall-RagonNode $PU $Tools $Hooks "" $true | Out-Null
    Check "the service stops, then the undo runs" ((@(Read-Log)[0] -like "sc stop ragon-node*"), (@(Read-Log)[1] -like "rescue --undo --yes*")) "True True"
    Check "and then the node is removed" (Test-Path $PU.Root) $false
    Remove-Item Env:\FAKE_RESCUE_EXIT
    Reset-Log

    # --- the primary's watchdog goes with the node (tracker #2072) ---
    $WatchdogFake = New-Fake "watchdog" "FAKE_WATCHDOG_EXIT"
    function Add-Watchdog($Paths, [bool]$WithProgram = $true) {
        $Paths.Watchdog = Join-Path (Split-Path -Parent $Paths.Watchdog) "ragon-primary-watchdog.cmd"
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Paths.Watchdog), $Paths.WatchdogState | Out-Null
        Set-Content -Path (Join-Path $Paths.WatchdogState "sender.json") -Value "{}"
        if ($WithProgram) { Copy-Item $WatchdogFake $Paths.Watchdog }
        $JobServices["ragon-primary-watchdog"] = @{ Line = "`"$($Paths.Watchdog)`" run"; Account = "LocalSystem" }
    }
    $PW = New-Prefix "watchdog"
    Install-RagonNode $PW "v0.9.12" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    Add-Watchdog $PW
    # Its own uninstall fails, and sc.exe deletes the service but not here: both stay, and that is said.
    $env:FAKE_WATCHDOG_EXIT = "1"
    $env:FAKE_WATCHDOG_SAYS = "the service manager refused"
    Reset-Log
    # The lines as they were written: Out-String folds them at the width of the console (tracker #4711).
    $Said = (& { Uninstall-RagonNode $PW $Tools $Hooks "" $false $true } 6>&1) -join "`n"
    Check "a watchdog that cannot be removed is named with the reason and the way" ($Said -match "WARNING: the primary's watchdog was not removed whole: the service ragon-primary-watchdog and [^\n]* stays\. the service manager refused To remove it as administrator: [^\n]*sc\.exe delete ragon-primary-watchdog") $true
    Check "its service was stopped before it was deleted, and both before the node's" ((@(Read-Log | Where-Object { $_ -match "^(watchdog uninstall|sc \w+ ragon-primary-watchdog|ragon server uninstall)" } | ForEach-Object { ($_ -split " ")[0..1] -join " " }) -join ",")) "watchdog uninstall,sc stop,sc delete,ragon server"
    Check "and the node is removed all the same" (Test-Path $PW.Root) $false
    Remove-Item Env:\FAKE_WATCHDOG_EXIT, Env:\FAKE_WATCHDOG_SAYS
    # Its own uninstall took the service away and left the program that ran, as Windows does.
    $JobServices.Remove("ragon-primary-watchdog")
    Reset-Log
    $Said = (& { $script:Gone = Uninstall-RagonNode $PW $Tools $Hooks "" $false $true } 6>&1) -join "`n"
    Check "the watchdog is among what was removed" (@($script:Gone)[0]) "watchdog"
    Check "by its own uninstall, which keeps the key" (@(Read-Log)[0].Trim()) "watchdog uninstall"
    Check "its program folder is gone" (Test-Path (Split-Path -Parent $PW.Watchdog)) $false
    Check "its key stays, and that is said" ((Test-Path (Join-Path $PW.WatchdogState "sender.json")), ($Said -match "(?s)stay in .*-RemoveData")) "True True"
    Add-Watchdog $PW
    $JobServices.Remove("ragon-primary-watchdog")
    Reset-Log
    Uninstall-RagonNode $PW $Tools $Hooks "" $true $true | Out-Null
    Check "-RemoveData removes the key too" ((@(Read-Log)[0].Trim()), (Test-Path $PW.WatchdogState)) "watchdog uninstall --purge False"
    # Another program's service of the name, and a computer without a watchdog.
    $JobServices["ragon-primary-watchdog"] = @{ Line = "C:\other\program.exe run"; Account = "LocalSystem" }
    Reset-Log
    $Gone = Uninstall-RagonNode $PW $Tools $Hooks "" $true $true
    Check "a service of the name that runs another program stays" (@(Read-Log | Where-Object { $_ -like "*ragon-primary-watchdog*" }).Count, ($Gone -contains "watchdog")) "0 False"
    # The same with the watchdog's program still there: neither way of removal touches the service (tracker #2248).
    Add-Watchdog $PW
    $JobServices["ragon-primary-watchdog"] = @{ Line = '"C:\other\program.exe" run'; Account = "LocalSystem" }
    Reset-Log
    $Said = (& { Uninstall-RagonNode $PW $Tools $Hooks "" $true $true } 6>&1) -join "`n"
    Check "also when the watchdog's program is still there" (@(Read-Log | Where-Object { $_ -match "watchdog" }).Count) "0"
    Check "and it is named with its program" ($Said -replace "\s+", " " -match "service ragon-primary-watchdog stays: it runs C:\\other\\program\.exe") $true
    Check "the watchdog's own files are gone" ((Test-Path (Split-Path -Parent $PW.Watchdog)), (Test-Path $PW.WatchdogState)) "False False"
    # A program whose path begins with the whole path of the watchdog's.
    Add-Watchdog $PW $false
    $Longer = "$($PW.Watchdog).other.exe"
    foreach ($Line in "`"$Longer`" run", "$Longer run") {
        Set-Content -Path $Longer -Value "other"
        $JobServices["ragon-primary-watchdog"] = @{ Line = $Line; Account = "LocalSystem" }
        Reset-Log
        Uninstall-RagonNode $PW $Tools $Hooks "" $true $true | Out-Null
        Check "a program with a longer path is another one: $Line" (@(Read-Log | Where-Object { $_ -match "watchdog" }).Count, (Test-Path $Longer)) "0 True"
    }
    Remove-Item $Longer
    # The clean-up of an install that failed is no uninstall.
    Add-Watchdog $PW
    Reset-Log
    Uninstall-RagonNode $PW $Tools $Hooks "" $true | Out-Null
    Check "without the uninstall flow the watchdog stays" ((Test-Path $PW.Watchdog), @(Read-Log | Where-Object { $_ -like "*watchdog*" }).Count) "True 0"
    $JobServices.Remove("ragon-primary-watchdog")
    Reset-Log

    # --- uninstall leaves nothing ---
    Set-Content -Path (Join-Path $P.Models "weights.bin") -Value "w"
    Reset-Log
    $env:FAKE_UNINSTALL_SAYS = "the profile of the service account stays: C:\Windows\ServiceProfiles\ragon-node (in use); after a restart"
    $Out = @(Uninstall-RagonNode $P $Tools $Hooks $Sshd $false 6>&1)
    Remove-Item Env:\FAKE_UNINSTALL_SAYS
    $Gone = @($Out | Where-Object { $_ -is [string] })
    Check "a service profile that stays is named to the user" (@($Out | Where-Object { $_ -isnot [string] -and "$_" -like "*stays: C:\Windows\ServiceProfiles\ragon-node (in use)*" }).Count) 1
    Check "uninstall removed the service, the files and the user" ($Gone -join ",") "service,distribution,user"
    Check "the program folder is gone" (Test-Path $P.Root) $false
    Check "the node state is gone" (Test-Path $P.NodeState) $false
    $Removal = @(Read-Log | Where-Object { $_ -like "ragon night node --remove-timer*" -or $_ -like "ragon server uninstall*" })
    Check "the Night Shift task is removed before the service" (($Removal.Count -eq 2) -and ($Removal[0] -like "ragon night node --remove-timer --jobs-dir $($P.Jobs)*")) $true
    Check "and its mark is gone from the kept queue" (Test-Path (Get-NodeNightMarker $P)) $false
    Check "without the fallback" ($Calls -contains "removenighttask") $false
    Check "weights are kept without -RemoveData" (Test-Path (Join-Path $P.Models "weights.bin")) $true
    Check "the sshd block is gone" ([IO.File]::ReadAllText($Sshd)) $SshdOriginal
    Check "the supervisor's uninstall ran" (@(Read-Log | Where-Object { $_ -like "ragon server uninstall --name ragon-node*" }).Count) 1
    Check "and the five firewall rules go after it too: an older ragon.exe does not know them all" ($Calls -contains "removefirewall Ragon-Node-ragon-node-mDNS,Ragon-Node-ragon-node-Web,Ragon-Node-ragon-node-TCP,Ragon-Node-ragon-node-Front,Ragon-Node-ragon-node-Link") $true
    Check "the job account was removed" ($Users -contains "RagonJob") $false
    Check "the junction and its folder are gone, the program folder with it" ((Test-Path $P.LinkRoot) -or (Test-Path $P.Bin)) $false
    Check "the PATH entry was removed" ($Calls -contains "removepath $($P.LinkBin)") $true
    Uninstall-RagonNode $P $Tools $Hooks $Sshd $true | Out-Null
    Check "-RemoveData removes the state folder" (Test-Path $P.State) $false

    # --- what the node needs of this PC (#4440, #4442): the placed ragon asks ---
    Check "a ragon.exe without the command is not asked" ($null -eq (Invoke-NodeSetup $Tools $false $true)) $true
    $env:FAKE_SETUP = "1"
    $env:FAKE_RAGON_EXIT = "4"
    Clear-Content $Log
    Check "its exit code is what it says" (Invoke-NodeSetup $Tools $false $true) 4
    Remove-Item Env:\FAKE_RAGON_EXIT
    Invoke-NodeSetup $Tools $false $false | Out-Null
    Invoke-NodeSetup $Tools $true $false | Out-Null
    Remove-Item Env:\FAKE_SETUP
    Check "it asks at a console, else only says what is missing, and changes anything unasked only with the switch" (((Read-Log | Where-Object { $_ -like "ragon server setup*" }) | ForEach-Object { $_.Trim() }) -join "|") "ragon server setup|ragon server setup --plan|ragon server setup --yes"

    # --- a supervisor without --advertise is installed without it ---
    $env:FAKE_NO_ADVERTISE = "1"
    $PA = New-Prefix "noadv"
    Reset-Log
    Install-RagonNode $PA "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    Check "no --advertise is passed to one that does not know it" ((Read-Log | Where-Object { $_ -like "ragon server install*" }) -match "--advertise") $false
    Uninstall-RagonNode $PA $Tools $Hooks "" $true | Out-Null
    Remove-Item Env:\FAKE_NO_ADVERTISE
    Reset-Log

    # --- a supervisor without node jobs gets no --jobs-dir and no jobs= in the record ---
    $env:FAKE_NO_JOBS = "1"
    $PJ = New-Prefix "nojobs"
    Install-RagonNode $PJ "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    Check "no --jobs-dir for one without node jobs" ((Read-Log | Where-Object { $_ -like "ragon server install*" }) -match "--jobs-dir") $false
    Check "and the record has no jobs= line" ((Get-Content $PJ.Record) -match "^jobs=").Count 0
    Check "and no Night Shift task" (@(Read-Log | Where-Object { $_ -like "ragon night*" }).Count) 0
    Uninstall-RagonNode $PJ $Tools $Hooks "" $true | Out-Null
    Remove-Item Env:\FAKE_NO_JOBS
    Reset-Log

    # --- folders that exist before the install are adopted only when an administrator owns them ---
    $PF = New-Prefix "foreign"
    New-Item -ItemType Directory -Force -Path $PF.Models | Out-Null
    Set-Content -Path (Join-Path $PF.Models "planted.bin") -Value "x"
    [void]$Foreign.Add("*planted*")
    Throws "a file in the state folder owned by a user is refused" { Install-RagonNode $PF "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "owned by S-1-5-21-1-2-3-1001.*Nothing was changed"
    Check "before anything was changed" ((Test-Path $PF.Root), @(Read-Log).Count, $Calls.Count) "False 0 0"
    Check "the installing user may own them" (Test-NodePreflight $PF $Hooks @("S-1-5-21-1-2-3-1001")).Count 0
    $Foreign.Clear()
    [void]$Foreign.Add("*\link")
    New-Item -ItemType Directory -Force -Path $PF.LinkRoot | Out-Null
    Throws "a link folder (C:\Ragon) a user made is refused" { Install-RagonNode $PF "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "link is owned by"
    $Foreign.Clear()
    $Outside = Join-Path $Temp "outside"; New-Item -ItemType Directory -Force -Path $Outside | Out-Null
    New-Item -ItemType Junction -Path (Join-Path $PF.Models "sneaky") -Target $Outside | Out-Null
    Throws "a junction in the state folder is refused" { Install-RagonNode $PF "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "sneaky is a link"
    [IO.Directory]::Delete((Join-Path $PF.Models "sneaky"))
    New-Item -ItemType Directory -Force -Path $PF.LinkBin | Out-Null
    Check "a plain folder where the junction goes is refused" ((Test-NodePreflight $PF $Hooks @()) -join " ") "$($PF.LinkBin) is a folder, not the node's junction; remove it first."
    Remove-Item -Force $PF.LinkBin
    Reset-Log
    Check "an administrator's folders are adopted" (Install-RagonNode $PF "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip)) $true
    $Acls = @(Read-Log | Where-Object { $_ -like "icacls*" })
    Check "taken over: owner and reset on the whole link folder" (($Acls -contains "icacls $($PF.LinkRoot) /setowner *S-1-5-32-544 /T /Q ") -and ($Acls -contains "icacls $($PF.LinkRoot) /reset /T /Q ")) $true
    Check "and on the whole state folder" (($Acls -contains "icacls $($PF.State) /setowner *S-1-5-32-544 /T /Q ") -and ($Acls -contains "icacls $($PF.State) /reset /T /Q ")) $true
    # A link the job account left in the kept data must not steer icacls /T (it follows junctions).
    $Elsewhere = Join-Path $Temp "elsewhere"; New-Item -ItemType Directory -Force -Path $Elsewhere | Out-Null
    Set-Content -Path (Join-Path $Elsewhere "keep.txt") -Value "x"
    New-Item -ItemType Directory -Force -Path (Join-Path $PF.State "jobs") | Out-Null
    $Planted = Join-Path $PF.State "jobs\planted"
    cmd /c mklink /J "$Planted" "$Elsewhere" | Out-Null
    Reset-Log
    Uninstall-RagonNode $PF $Tools $Hooks "" $false | Out-Null
    Check "a link planted in the kept data is removed before icacls /T runs" (Test-Path -LiteralPath $Planted) $false
    Check "and what it pointed at is left alone" (Test-Path (Join-Path $Elsewhere "keep.txt")) $true
    Check "kept data passes to Administrators before the job account goes" ((Read-Log) -contains "icacls $($PF.State) /setowner *S-1-5-32-544 /T /Q ") $true

    # --- M1: an existing folder is judged on its access list, not on its owner alone ---
    $PA = New-Prefix "acl-existing"
    New-Item -ItemType Directory -Force -Path $PA.LinkRoot | Out-Null
    [void]$Loose.Add("*\link")
    Check "an admin-owned link folder with an inherited access list is refused" ((Test-NodePreflight $PA $Hooks @()) -join " ") ("these exist already and are not closed to users the way the node makes them: $($PA.LinkRoot) inherits its access list from its parent; $($PA.LinkRoot) gives NT AUTHORITY\Authenticated Users more than the node's own folder does. Remove them or move them away (do not take them over), then run this again.")
    Throws "so the install stops before changing anything" { Install-RagonNode $PA "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "Nothing was changed"
    Check "and the advice never suggests a takeover" (((Test-NodePreflight $PA $Hooks @()) -join " ") -match "takeown|icacls /reset") $false
    $Loose.Clear()
    Check "the node's own closed folder is adopted" (Test-NodePreflight $PA $Hooks @()).Count 0
    $Foreign.Add("*\link") | Out-Null
    Check "the takeover advice is gone from the owner check too" ((Test-NodePreflight $PA $Hooks @()) -join " " -match "takeown|icacls /reset") $false
    $Foreign.Clear()
    New-Item -ItemType Directory -Force -Path $PA.State | Out-Null
    [void]$Loose.Add("*\pd\Ragon")
    Check "an existing state folder that inherits is refused" ((Test-NodePreflight $PA $Hooks @()) -join " " -match "inherits its access list") $true
    $Loose.Clear()
    Check "a closed state folder is adopted" (Test-NodePreflight $PA $Hooks @()).Count 0
    $Shape = @{ Protected = $true; Rules = @(@{ Sid = "S-1-5-21-1-2-3-1001"; Account = "PC\someone"; Rights = 0x1301BF; Type = "Allow" }) }
    $WriteHooks = @{ Acl = { param($Path) $Shape }.GetNewClosure() }
    Check "a user with write on state is refused, a reader is not" ((@(Find-NodeAclProblems $PA.State "State" $WriteHooks).Count), (@(Find-NodeAclProblems $PA.State "State" @{ Acl = { param($Path) @{ Protected = $true; Rules = @(@{ Sid = "S-1-5-21-1-2-3-1001"; Account = "PC\someone"; Rights = 0x1200A9; Type = "Allow" }) } } }).Count)) "1 0"
    $JobShape = @{ Protected = $true; Rules = @(@{ Sid = "S-1-5-21-9"; Account = "PC\RagonJob"; Rights = 0x1301BF; Type = "Allow" }, @{ Sid = "S-1-5-21-8"; Account = "PC\CodexSandboxOnline"; Rights = 0x1301BF; Type = "Allow" }, @{ Sid = "S-1-5-80-1"; Account = "NT SERVICE\ragon-node"; Rights = 0x1301BF; Type = "Allow" }) }
    Check "the job, sandbox and service accounts may write (kept data of an earlier install)" (@(Find-NodeAclProblems $PA.State "State" @{ Acl = { param($Path) $JobShape }.GetNewClosure() }).Count) 0
    $Real = New-Prefix "acl-real"
    $RealMade = @(New-NodeClosedDir $Real.LinkRoot @("S-1-5-18", "S-1-5-32-544") @("S-1-5-32-545") @{ Acl = { param($Path) Get-NodeAclShape $Path }; OwnerSid = $Hooks.OwnerSid } @() $Real.LinkBin)
    Check "the real access list of a folder the node made passes" $RealMade.Count 0
    $Plain = Join-Path $Temp "plain-inherits"; New-Item -ItemType Directory -Path $Plain | Out-Null
    Check "the real access list of a plain folder (inherited) does not" (@(Find-NodeAclProblems $Plain "Link" @{ Acl = { param($Path) Get-NodeAclShape $Path } }).Count -gt 0) $true

    # --- M2: kept data has no live non-admin writer when icacls /T runs ---
    $PB = New-Prefix "busy"
    Install-RagonNode $PB "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    Set-Content -Path (Join-Path $PB.Models "w.bin") -Value "x"
    [void]$Running.Add("cmd (PC\CodexSandboxOnline)")
    Reset-Log
    Throws "uninstall refuses while a sandbox process runs" { Uninstall-RagonNode $PB $Tools $Hooks "" $false } "still run as the job or sandbox accounts: cmd \(PC.CodexSandboxOnline\)"
    Check "and no icacls ran" @(Read-Log | Where-Object { $_ -like "icacls*" }).Count 0
    Check "and the distribution is still there for the rerun" (Test-Path $PB.Root) $true
    Throws "a reinstall over kept data refuses while one runs (preflight, nothing changed)" { Install-RagonNode (New-Prefix "busy") "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "in use by the job or sandbox accounts.*Nothing was changed"
    $Running.Clear()
    Reset-Log
    Uninstall-RagonNode $PB $Tools $Hooks "" $false | Out-Null
    $Acls = @(Read-Log | Where-Object { $_ -like "icacls*" })
    $Order = @($Acls | ForEach-Object { ($_ -replace [regex]::Escape($PB.Jobs), "JOBS" -replace [regex]::Escape($PB.State), "STATE") -replace " /Q ?$", "" })
    Check "kept data: jobs then state are closed without /T, then the owner is set with /T" ($Order -join "|") "icacls JOBS /reset|icacls JOBS /inheritance:r /grant:r *S-1-5-18:(OI)(CI)(F) /grant:r *S-1-5-32-544:(OI)(CI)(F)|icacls STATE /reset|icacls STATE /inheritance:r /grant:r *S-1-5-18:(OI)(CI)(F) /grant:r *S-1-5-32-544:(OI)(CI)(F)|icacls STATE /setowner *S-1-5-32-544 /T"
    Check "no /T before the closing" (@($Acls | Select-Object -First 4 | Where-Object { $_ -match " /T " }).Count) 0

    # --- the link and state folders are made closed right after the preflight and checked again ---
    $PN = New-Prefix "closed"
    $Made = @(New-NodeClosedDir $PN.LinkRoot @("S-1-5-18", "S-1-5-32-544") @("S-1-5-32-545") $Hooks @() $PN.LinkBin)
    Check "a new link folder has no problem" $Made.Count 0
    $Acl = Get-Acl -LiteralPath $PN.LinkRoot
    $Rules = @($Acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) | ForEach-Object { "$($_.IdentityReference.Value):$($_.FileSystemRights):$($_.IsInherited)" })
    Check "it is born with its own entries only: nothing inherited from the parent" ($Acl.AreAccessRulesProtected, (@($Rules | Where-Object { $_ -like "*:True" }).Count)) "True 0"
    Check "SYSTEM and Administrators full, Users read and execute, nobody else" (($Rules | Sort-Object) -join " ") "S-1-5-18:FullControl:False S-1-5-32-544:FullControl:False S-1-5-32-545:ReadAndExecute, Synchronize:False"
    Check "an existing folder is checked again, not adopted blindly" (@(New-NodeClosedDir $PN.LinkRoot @("S-1-5-18", "S-1-5-32-544") @() $Hooks @() "").Count) 0
    # The race the preflight cannot see: C:\Ragon is missing at the preflight and a user's at creation.
    foreach ($Case in @(@{ Name = "link"; Pattern = "*\race-link\link" }, @{ Name = "state"; Pattern = "*\race-state\pd\Ragon" })) {
        $PR2 = New-Prefix "race-$($Case.Name)"
        Reset-Log
        [void]$Foreign.Add($Case.Pattern)
        Check "the $($Case.Name) folder is missing at the preflight" (Test-NodePreflight $PR2 $Hooks @()).Count 0
        Throws "the $($Case.Name) folder made by a user after the preflight is refused" { Install-RagonNode $PR2 "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "appeared after the check.*owned by S-1-5-21-1-2-3-1001.*Nothing was installed"
        $Foreign.Clear()
        Check "and nothing was copied, run or made, the folders it made are gone ($($Case.Name))" ((Test-Path $PR2.Root), @(Read-Log).Count, $Calls.Count, (Test-Path $PR2.LinkRoot), (Test-Path $PR2.State)) "False 0 0 False False"
    }
    Reset-Log
    $PO = New-Prefix "order"
    Install-RagonNode $PO "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    $Lines = @(Read-Log)
    $LinkOwner = [array]::IndexOf($Lines, "icacls $($PO.LinkRoot) /setowner *S-1-5-32-544 /T /Q ")
    Check "the link folder is taken over before the service is made" (($LinkOwner -ge 0) -and ($LinkOwner -lt [array]::IndexOf($Lines, ($Lines | Where-Object { $_ -like "ragon server install*" } | Select-Object -First 1)))) $true
    Check "and before the job account" ($Calls[0]) "addpath $($PO.LinkBin)"
    Uninstall-RagonNode $PO $Tools $Hooks "" $true | Out-Null
    Reset-Log

    # --- a failed install over kept data leaves that data and leaves no new node-id or web advert ---
    $LateSshdFail = Join-Path $Temp "sshd-late-fail.cmd"
    Set-Content -Path $LateSshdFail -Encoding ASCII -Value @("@echo off", "echo sshd %* >> `"%RAGON_FAKE_LOG%`"", "exit /b 255")
    $ToolsLateFail = $Tools.Clone(); $ToolsLateFail.Sshd = $LateSshdFail
    # A prefix of its own: one that a node was installed in before keeps that node's id and web home.
    $PL = New-Prefix "late-fail"
    New-Item -ItemType Directory -Force -Path $PL.Models | Out-Null
    Set-Content -Path (Join-Path $PL.Models "planted.bin") -Value "x"
    Throws "a late failure over kept data fails after node-id and web advert were written" { Install-RagonNode $PL "v0.9.10" $Binaries $Zip $ToolsLateFail $Hooks @() @() $Sshd 8000 1 (Expect $Zip) } "sshd -t rejected it"
    Check "the state folder it did not make, and the weights in it, are kept" (Test-Path (Join-Path $PL.Models "planted.bin")) $true
    Check "no newly written node-id remains in the kept state folder" (Test-Path $PL.NodeId) $false
    Check "no newly created web home remains in the kept state folder" (Test-Path (Join-Path $PL.State "web")) $false
    Check "the program folder is gone" (Test-Path $PL.Root) $false
    Uninstall-RagonNode $PL $Tools $Hooks "" $true | Out-Null
    Reset-Log

    # --- the hashes are checked again where users cannot write ---
    $PH = New-Prefix "hash"
    $Wrong = @{ Engine = (Get-Sha $Zip); Binaries = @{ "ragon.exe" = "00"; "codex-code-mode-host.exe" = $BinaryHashes["codex-code-mode-host.exe"] } }
    Throws "a client binary that changed after its check is refused" { Install-RagonNode $PH "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 $Wrong } "ragon.exe changed after it was checked"
    Check "and nothing is left" (Test-Path $PH.Root) $false
    Throws "an engine zip that changed after its check is refused" { Install-RagonNode $PH "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $BadZip) } "engine zip changed"
    Check "and nothing is left either" (Test-Path $PH.Root) $false
    Reset-Log

    # --- the sidecar archive (bar W13): checked again, then unpacked by ragon sidecars ---
    $Sidecars = Join-Path $Temp "ragon-sidecars-0.9.11-windows-x86_64.zip"
    Copy-Item -Force -Path $Zip -Destination $Sidecars
    $WithSidecars = (Expect $Zip) + @{ Sidecars = (Get-Sha $Sidecars); SidecarZip = $Sidecars }
    $PS2 = New-Prefix "sidecars"
    Reset-Log
    Check "a node with the sidecar archive installs" (Install-RagonNode $PS2 "v0.9.11" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 $WithSidecars) $true
    $Lines = @(Read-Log | Where-Object { $_ -like "ragon sidecars*" })
    $Inside = Join-Path $PS2.Root "sidecars.zip"
    Check "ragon sidecars stages it from the program folder into current and the model store and applies the models" ($Lines[0..1] -join "|") ("ragon sidecars stage --archive $Inside --tree $($PS2.Current) --models $($PS2.Models) |ragon sidecars apply-models --models $($PS2.Models) ")
    Check "then every sidecar the archive described must answer, on demand ones one after the other" ($Lines[2] -like "ragon sidecars health --state-dir $($PS2.NodeState) --ragon * --bin $($PS2.Bin) --since-s *") $true
    Check "and only then are the models it replaced dropped" $Lines[3] "ragon sidecars commit-models --models $($PS2.Models) "
    Check "after the engine answered" (((Read-Log) -join "|").IndexOf("ragon server status") -lt ((Read-Log) -join "|").IndexOf("ragon sidecars health")) $true
    Check "the copy in the program folder is removed" (Test-Path $Inside) $false
    $Order = (Read-Log) -join "|"
    Check "the stage comes before the service is made" (($Order.IndexOf("ragon sidecars stage") -ge 0) -and ($Order.IndexOf("ragon sidecars stage") -lt $Order.IndexOf("ragon server install --name"))) $true
    Uninstall-RagonNode $PS2 $Tools $Hooks "" $true | Out-Null
    $PS3 = New-Prefix "sidecars-bad"
    $BadSidecars = (Expect $Zip) + @{ Sidecars = "00"; SidecarZip = $Sidecars }
    Throws "a sidecar archive that changed after its check is refused" { Install-RagonNode $PS3 "v0.9.11" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 $BadSidecars } "sidecar archive changed"
    Check "and nothing is left" (Test-Path $PS3.Root) $false
    $ApplyFails = Join-Path $Temp "ragon-apply-fails.cmd"
    Set-Content -Path $ApplyFails -Encoding ASCII -Value @("@echo off", "echo ragon %* >> `"%RAGON_FAKE_LOG%`"", "if `"%2`"==`"apply-models`" exit /b 4", "exit /b 0")
    $ToolsApplyFails = $Tools.Clone(); $ToolsApplyFails.Ragon = $ApplyFails
    $PS4 = New-Prefix "sidecars-apply"
    Reset-Log
    Throws "models that cannot be put in place fail the install" { Install-RagonNode $PS4 "v0.9.11" $Binaries $Zip $ToolsApplyFails $Hooks @() @() "" 8000 1 $WithSidecars } "failed \(4\)"
    Check "and the models are put back first" (@(Read-Log | Where-Object { $_ -like "ragon sidecars rollback-models*" }).Count) 1
    Check "and the program folder is gone" (Test-Path $PS4.Root) $false
    # Review rv2: a sidecar that never answers leaves the node unhealthy and the old models in .rollback.
    $HealthFails = Join-Path $Temp "ragon-health-fails.cmd"
    Set-Content -Path $HealthFails -Encoding ASCII -Value @("@echo off", "echo ragon %* >> `"%RAGON_FAKE_LOG%`"", "if `"%1`"==`"sidecars`" if `"%2`"==`"health`" exit /b 3", "exit /b 0")
    $ToolsHealthFails = $Tools.Clone(); $ToolsHealthFails.Ragon = $HealthFails
    $PS5 = New-Prefix "sidecars-unhealthy"
    Reset-Log
    Check "a sidecar that does not answer makes the install unhealthy" (Install-RagonNode $PS5 "v0.9.11" $Binaries $Zip $ToolsHealthFails $Hooks @() @() "" 8000 5 $WithSidecars) $false
    Check "and the replaced models are neither dropped nor put back" (@(Read-Log | Where-Object { $_ -like "ragon sidecars commit-models*" -or $_ -like "ragon sidecars rollback-models*" }).Count) 0
    Uninstall-RagonNode $PS5 $Tools $Hooks "" $true | Out-Null
    # Review rv2: a step after the models were applied fails: they go back before the clean-up.
    $ServiceFails = Join-Path $Temp "ragon-service-fails.cmd"
    Set-Content -Path $ServiceFails -Encoding ASCII -Value @("@echo off", "echo ragon %* >> `"%RAGON_FAKE_LOG%`"", "if `"%1`"==`"server`" if `"%2`"==`"install`" exit /b 5", "exit /b 0")
    $ToolsServiceFails = $Tools.Clone(); $ToolsServiceFails.Ragon = $ServiceFails
    $PS6 = New-Prefix "sidecars-late"
    Reset-Log
    Throws "a service that cannot be made fails the install after the models were applied" { Install-RagonNode $PS6 "v0.9.11" $Binaries $Zip $ToolsServiceFails $Hooks @() @() "" 8000 1 $WithSidecars } "failed \(5\)"
    $After = @(Read-Log)
    $Back = [array]::FindIndex([string[]]$After, [Predicate[string]]{ param($l) $l -like "ragon sidecars rollback-models*" })
    $Clean = [array]::FindIndex([string[]]$After, [Predicate[string]]{ param($l) $l -like "ragon server uninstall*" -or $l -like "sc stop*" -or $l -like "sc delete*" })
    Check "and the replaced models are put back" ($Back -ge 0) $true
    Check "before the clean-up" (($Clean -lt 0) -or ($Back -lt $Clean)) $true
    Check "and none are dropped" (@($After | Where-Object { $_ -like "ragon sidecars commit-models*" }).Count) 0
    Check "and the program folder is gone" (Test-Path $PS6.Root) $false
    Reset-Log

    # --- a Night Shift task that cannot be registered or removed ---
    $TimerFails = Join-Path $Temp "ragon-timer-fails.cmd"
    Set-Content -Path $TimerFails -Encoding ASCII -Value @("@echo off", "echo ragon %* >> `"%RAGON_FAKE_LOG%`"", "if `"%1`"==`"server`" if `"%2`"==`"--help`" echo usage server [--jobs-dir D]", "if `"%~3`"==`"--install-timer`" mkdir `"%~5\..\night\scheduled-task`"", "if `"%1`"==`"night`" exit /b 6", "exit /b 0")
    $ToolsTimerFails = $Tools.Clone(); $ToolsTimerFails.Ragon = $TimerFails
    $PT = New-Prefix "timer"
    Reset-Log
    Check "a registration that fails leaves the node installed" (Install-RagonNode $PT "v0.9.11" $Binaries $Zip $ToolsTimerFails $Hooks @() @() "" 8000 5 (Expect $Zip)) $true
    Check "without the mark, so the service keeps its own timer" (Test-Path (Get-NodeNightMarker $PT)) $false
    New-Item -ItemType Directory -Path (Get-NodeNightMarker $PT) | Out-Null
    Uninstall-RagonNode $PT $ToolsTimerFails $Hooks "" $false | Out-Null
    Check "a task ragon cannot remove is removed by the fallback" ($Calls -contains "removenighttask") $true
    Check "and the mark with it" (Test-Path (Get-NodeNightMarker $PT)) $false
    Reset-Log

    # --- removing a tree does not follow a junction out of it ---
    $PR = New-Prefix "junction"
    Install-RagonNode $PR "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 5 (Expect $Zip) | Out-Null
    $Precious = Join-Path $Temp "precious"; New-Item -ItemType Directory -Force -Path $Precious | Out-Null
    Set-Content -Path (Join-Path $Precious "keep.txt") -Value "keep"
    New-Item -ItemType Junction -Path (Join-Path $PR.NodeState "out") -Target $Precious | Out-Null
    New-Item -ItemType Junction -Path (Join-Path $PR.Models "out") -Target $Precious | Out-Null
    New-Item -ItemType Junction -Path (Join-Path $PR.Bin "out") -Target $Precious | Out-Null
    Uninstall-RagonNode $PR $Tools $Hooks "" $false | Out-Null
    Uninstall-RagonNode $PR $Tools $Hooks "" $true | Out-Null
    Check "the state and program folders are gone" ((Test-Path $PR.State) -or (Test-Path $PR.Root)) $false
    Check "what their junctions pointed to is not" (Test-Path (Join-Path $Precious "keep.txt")) $true
    Reset-Log

    # --- a failed install cleans up after itself ---
    $P2 = New-Prefix "bad"
    Reset-Log
    Throws "a zip without the engine fails" { Install-RagonNode $P2 "v0.9.10" $Binaries $BadZip $Tools $Hooks @() @() "" 8000 1 (Expect $BadZip) } "no ragon-serve.exe"
    Check "nothing is left after it" (Test-Path $P2.Root) $false
    Check "the job account made for it is removed" ($Users -contains "RagonJob") $false
    $P3 = New-Prefix "slip"
    Throws "a zip with an escaping entry fails" { Install-RagonNode $P3 "v0.9.10" $Binaries $Slip $Tools $Hooks @() @() "" 8000 1 (Expect $Slip) } "outside its folder"
    Check "nothing is left after the slip" (Test-Path $P3.Root) $false
    $env:FAKE_RAGON_EXIT = "5"
    $P4 = New-Prefix "failinstall"
    Throws "a failing server install is reported with its exit code" { Install-RagonNode $P4 "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "failed \(5\)"
    Check "and leaves nothing" (Test-Path $P4.Root) $false
    Remove-Item Env:\FAKE_RAGON_EXIT
    # --- the fallback uninstall (ragon's own fails) takes the counters membership out too ---
    $P6 = New-Prefix "fallback"
    Install-RagonNode $P6 "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) | Out-Null
    Reset-Log
    $env:FAKE_RAGON_EXIT = "5"
    $JobServices["ragon-node-jobs"] = @{ Line = "C:\other\ragon.exe server job runner --service ragon-node-jobs --jobs-dir C:\j"; Account = "NT SERVICE\ragon-node-jobs" }
    Uninstall-RagonNode $P6 $Tools $Hooks "" $true | Out-Null
    Remove-Item Env:\FAKE_RAGON_EXIT
    Check "the fallback uninstall leaves another program's ragon-node-jobs service alone" (@(Read-Log | Where-Object { $_ -match "^sc (stop|delete) ragon-node-jobs" }).Count) 0
    $PQ = New-Prefix "fallback-jobs"
    Install-RagonNode $PQ "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) | Out-Null
    $env:FAKE_RAGON_EXIT = "5"
    $JobServices["ragon-node-jobs"] = @{ Line = "`"$($PQ.Root)\current\bin\ragon.exe`" server job runner --service ragon-node-jobs --jobs-dir C:\j"; Account = "NT SERVICE\ragon-node-jobs" }
    Uninstall-RagonNode $PQ $Tools $Hooks "" $true | Out-Null
    Remove-Item Env:\FAKE_RAGON_EXIT
    $JobServices.Clear()
    Check "and stops and deletes the node's own" (@(Read-Log | Where-Object { $_ -match "^sc (stop|delete) ragon-node-jobs" }).Count) 2
    # The ragon.exe of a rolled back node succeeds and leaves the service it does not know.
    $PO = New-Prefix "rolled-back-jobs"
    Install-RagonNode $PO "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) | Out-Null
    Remove-Item -Force $Log -ErrorAction SilentlyContinue
    $JobServices["ragon-node-jobs"] = @{ Line = "`"$($PO.Root)\current\bin\ragon.exe`" server job runner --service ragon-node-jobs --jobs-dir C:\j"; Account = "NT SERVICE\ragon-node-jobs" }
    Uninstall-RagonNode $PO $Tools $Hooks "" $true | Out-Null
    $JobServices.Clear()
    Check "also after ragon's own uninstall" (@(Read-Log | Where-Object { $_ -match "^sc (stop|delete) ragon-node-jobs" }).Count) 2
    # The service of the Night Shift tasks (tracker #1441): its account has the tasks' folders, and it goes with the node.
    $PN = New-Prefix "night-service"
    $NightLine = "`"$($PN.Root)\current\bin\ragon.exe`" night node --service ragon-node-night --jobs-dir C:\j"
    $JobServices["ragon-node-night"] = @{ Line = $NightLine; Account = "NT SERVICE\ragon-node-night" }
    Remove-Item -Force $Log -ErrorAction SilentlyContinue
    Install-RagonNode $PN "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) | Out-Null
    $Closed = @(Read-Log | Where-Object { $_ -like "icacls *\night\*/inheritance:r*" })
    Check "the tasks' folders are closed to the night service's account" (@($Closed | Where-Object { $_ -like "*NT SERVICE\ragon-node-night:(OI)(CI)(F)*" }).Count) 3
    Check "and not to the account that holds the keys" (@($Closed | Where-Object { $_ -like "*NT SERVICE\ragon-node:*" }).Count) 0
    Remove-Item -Force $Log -ErrorAction SilentlyContinue
    Uninstall-RagonNode $PN $Tools $Hooks "" $true | Out-Null
    Check "and the uninstall stops and deletes it" (@(Read-Log | Where-Object { $_ -match "^sc (stop|delete) ragon-node-night" }).Count) 2
    $PF = New-Prefix "foreign-night"
    Install-RagonNode $PF "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) | Out-Null
    $JobServices["ragon-node-night"] = @{ Line = $NightLine.Replace($PN.Root, "C:\other"); Account = "NT SERVICE\ragon-node-night" }
    Remove-Item -Force $Log -ErrorAction SilentlyContinue
    Uninstall-RagonNode $PF $Tools $Hooks "" $true | Out-Null
    $JobServices.Clear()
    Check "but not another program's" (@(Read-Log | Where-Object { $_ -match "^sc (stop|delete) ragon-node-night" }).Count) 0
    # Tracker #3882: the service starts through the guard of update rollback, and is still the node's.
    $PG = New-Prefix "guarded-night"
    $Guard = "`"$($PG.Rescue)`" --start=ragon-node-night -- "
    $OwnNight = $NightLine.Replace($PN.Root, $PG.Root)
    $JobServices["ragon-node-night"] = @{ Line = "$Guard$OwnNight"; Account = "NT SERVICE\ragon-node-night" }
    Remove-Item -Force $Log -ErrorAction SilentlyContinue
    Install-RagonNode $PG "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) | Out-Null
    Check "a guarded night service gets the tasks' folders" (@(Read-Log | Where-Object { $_ -like "icacls *\night\*NT SERVICE\ragon-node-night:(OI)(CI)(F)*" }).Count) 3
    Remove-Item -Force $Log -ErrorAction SilentlyContinue
    Uninstall-RagonNode $PG $Tools $Hooks "" $true | Out-Null
    Check "and the uninstall stops and deletes a guarded one" (@(Read-Log | Where-Object { $_ -match "^sc (stop|delete) ragon-node-night" }).Count) 2
    # A service of that name was there before the node: no right to a folder goes to its account.
    foreach ($Foreign in @(
            @{ Case = "another program"; Line = "C:\other\ragon.exe night node --service ragon-node-night --jobs-dir C:\j"; Account = "NT SERVICE\ragon-node-night" },
            @{ Case = "another program behind the guard"; Line = "GUARD C:\other\svc.exe"; Account = "NT SERVICE\ragon-node-night" },
            @{ Case = "the node's words as another account"; Line = "OWN"; Account = "LocalSystem" })) {
        $PR = New-Prefix "registered-before-$($Foreign.Case.Length)"
        $Line = $Foreign.Line.Replace("GUARD", "`"$($PR.Rescue)`" --start=ragon-node-night --").Replace("OWN", $NightLine.Replace($PN.Root, $PR.Root))
        $JobServices["ragon-node-night"] = @{ Line = $Line; Account = $Foreign.Account }
        Remove-Item -Force $Log -ErrorAction SilentlyContinue
        Install-RagonNode $PR "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) | Out-Null
        $Grants = @(Read-Log | Where-Object { $_ -like "icacls *" })
        Check "$($Foreign.Case): its account gets no right to any folder" (@($Grants | Where-Object { $_ -like "*ragon-node-night*" }).Count) 0
        Check "$($Foreign.Case): the tasks' folders stay with the node's account" (@($Grants | Where-Object { $_ -like "*\night\*NT SERVICE\ragon-node:(OI)(CI)(F)*" }).Count) 3
        Remove-Item -Force $Log -ErrorAction SilentlyContinue
        Uninstall-RagonNode $PR $Tools $Hooks "" $true | Out-Null
        Check "$($Foreign.Case): the uninstall leaves it" (@(Read-Log | Where-Object { $_ -match "^sc (stop|delete) ragon-node-night" }).Count) 0
    }
    $JobServices.Clear()
    $JobTable = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot "..\..\ragon-rs\supervisor\tests\job-service-cases.json") | ConvertFrom-Json
    foreach ($Case in $JobTable.cases) {
        $Has = @($Case.PSObject.Properties.Name)
        $CaseService = if ($Has -contains "service") { $Case.service } else { "ragon-node" }
        $CaseProgram = if ($Has -contains "program") { $Case.program } else { "C:\Program Files\Ragon\current\bin\ragon.exe" }
        $CaseLine = if ($Has -contains "line") { $Case.line } else { $JobTable.cases[0].line }
        $CaseWork = if ($Has -contains "work") { $Case.work } else { "jobs" }
        $CaseAccount = if ($Has -contains "account") { $Case.account } else { "NT SERVICE\ragon-node-jobs" }
        Check "whose job service it is: $($Case.case)" (Test-NodeJobService $CaseService $CaseProgram $CaseLine $CaseAccount $CaseWork "C:\Program Files\Ragon-Generations\ragon-rescue.exe") $Case.ours
    }
    Check "the fallback uninstall revokes the service's Performance Monitor Users membership" ($Calls -contains "revokecounters ragon-node") $true
    Check "and removes the five firewall rules through the hook, not the machine's" ($Calls -contains "removefirewall Ragon-Node-ragon-node-mDNS,Ragon-Node-ragon-node-Web,Ragon-Node-ragon-node-TCP,Ragon-Node-ragon-node-Front,Ragon-Node-ragon-node-Link") $true
    Reset-Log
    Check "the service SID is the one Windows computes" (Get-NodeServiceSid "ragon-node") "S-1-5-80-3518135819-602812445-1188497144-4013863811-1379065690"
    # --- SSH consent comes last: a late failure leaves SSH as it was (#376) ---
    $Ssh = @{ Status = "Stopped"; Startup = "Manual" }
    $SshEvents = New-Object Collections.Generic.List[string]
    $ConsentHooks = $Hooks.Clone()
    $ConsentHooks.NewUser = { param($Name, $Disabled) [void]$Users.Add($Name) }.GetNewClosure()
    $ConsentHooks.SshControl = @{
        CanAsk = { $true }
        RequireConsole = { }
        Read = { @{ Status = $Ssh.Status; Startup = $Ssh.Startup } }.GetNewClosure()
        Ask = { param($Line) "yes" }
        Enabled = { param($Program) $true }
        Tell = { param($Line) }
        Start = { $SshEvents.Add("start"); $Ssh.Status = "Running" }.GetNewClosure()
        Stop = { $SshEvents.Add("stop"); $Ssh.Status = "Stopped" }.GetNewClosure()
        Restart = { $SshEvents.Add("restart") }.GetNewClosure()
        Startup = { param($Mode) $SshEvents.Add("startup $Mode"); $Ssh.Startup = $Mode }.GetNewClosure()
        AccountSid = { param($Name) "S-1-5-21-1-2-3-1001" }
        EnableAccount = { param($Name) $SshEvents.Add("enable $Name") }.GetNewClosure()
        DisableAccount = { param($Name) $SshEvents.Add("disable $Name") }.GetNewClosure()
    }
    [void]$Users.Remove("RagonJob")
    $ConsentConfig = Join-Path $Temp "consent_sshd_config"
    [IO.File]::WriteAllText($ConsentConfig, $SshdOriginal)
    $P6 = New-Prefix "latefail"
    $LateExpect = Expect $Zip
    $LateExpect.PluginMirror = Join-Path $Temp "no-such-mirror.tar.zst"
    Throws "a plugin mirror that cannot be copied fails the install" { Install-RagonNode $P6 "v0.9.12" $Binaries $Zip $Tools $ConsentHooks @() @() $ConsentConfig 8000 1 $LateExpect @() @{} $true } "no-such-mirror"
    Check "and SSH was never touched" ($SshEvents -join ",") ""
    Check "nor its service, configuration or a receipt" "$($Ssh.Status) $($Ssh.Startup) $([IO.File]::ReadAllText($ConsentConfig) -eq $SshdOriginal) $(Test-Path -LiteralPath $P6.SshConsent)" "Stopped Manual True False"
    Check "and the node is gone" (Test-Path $P6.Root) $false
    $Mirror = Join-Path $Temp "mirror.src"
    [IO.File]::WriteAllText($Mirror, "mirror bytes")
    $LateExpect.PluginMirror = $Mirror
    Install-RagonNode $P6 "v0.9.12" $Binaries $Zip $Tools $ConsentHooks @() @() $ConsentConfig 8000 1 $LateExpect @() @{} $true | Out-Null
    Check "the plugin mirror is in the node's folder" ([IO.File]::ReadAllText((Join-Path $P6.Root "plugins-mirror.tar.zst"))) "mirror bytes"
    Check "and consent was applied after it" ($SshEvents -join ",") "startup Automatic,start,enable RagonJob"
    Uninstall-RagonNode $P6 $Tools $ConsentHooks $ConsentConfig $true | Out-Null
    Check "uninstall restores SSH" "$($Ssh.Status) $($Ssh.Startup) $([IO.File]::ReadAllText($ConsentConfig) -eq $SshdOriginal)" "Stopped Manual True"

    $env:FAKE_ICACLS_EXIT = "5"
    $P5 = New-Prefix "failacl"
    Throws "a failing icacls is reported" { Install-RagonNode $P5 "v0.9.10" $Binaries $Zip $Tools $Hooks @() @() "" 8000 1 (Expect $Zip) } "icacls"
    Check "and leaves nothing behind either" (Test-Path $P5.Root) $false
    Remove-Item Env:\FAKE_ICACLS_EXIT

    # --- TG99-1 release-artifact proof harness checks (real HTTP health, induced-failure inventory) ---
    . (Join-Path $PSScriptRoot "node-proof.ps1")
    $ProofFailures = Invoke-NodeProofChecks (Resolve-Path $Script).Path (Join-Path $PSScriptRoot "..\fixtures\fit-win\amd395-64") "0.9.12"
    Check "release-artifact proof harness fixture and negative-record checks pass" $ProofFailures 0
} finally {
    Remove-Item Env:\RAGON_FAKE_LOG -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force -Path $Temp -ErrorAction SilentlyContinue
}
Write-Host "$($Count - $Failures) of $Count checks passed"
if ($Failures) { exit 1 }
