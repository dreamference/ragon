# Run the built primary watchdog against real services of a Windows computer that holds nothing of
# Ragon's.
#
#   powershell -File primary_watchdog_windows.ps1 <ragon-primary-watchdog.exe>
#
# As administrator, on a throw-away computer, with Windows PowerShell 5.1. It makes stand-ins for
# Ragon's services under their real names. It refuses to start where a service or a folder of Ragon's is
# there already, and it removes all that it made. It takes about five minutes: a service is dead, and a
# web server hangs, only after a minute.
param([Parameter(Mandatory = $true)][string]$Watchdog)
Set-StrictMode -Version 2
$ErrorActionPreference = "Stop"

$Own = "ragon-primary-watchdog"
$Names = "ragon-web", "ragon-chat", "ragon-signal", "ragon-node-monitor", "ragon-code-index"
$Ragon = Join-Path $env:ProgramFiles "Ragon"
$Bin = Join-Path $Ragon "current\bin"
$Installed = Join-Path $env:ProgramFiles "Ragon-Primary-Watchdog"
$State = Join-Path $env:ProgramData "Ragon-Primary-Watchdog"
$HomeFolder = Join-Path ([IO.Path]::GetTempPath()) "ragon-watchdog-home"
$Config = Join-Path $HomeFolder ".config\dreamference"

# With `web` it answers every request on port 3100. A file `hang` beside it lets it take connections and
# answer none, and a file `stuck` lets it never come to a stop.
$StandIn = @'
using System;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.ServiceProcess;
using System.Text;
using System.Threading;

class StandIn : ServiceBase {
    static bool Is(string name) {
        return File.Exists(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, name));
    }

    static void Serve() {
        var listener = new TcpListener(IPAddress.Loopback, 3100);
        listener.Start();
        while (true) {
            using (var client = listener.AcceptTcpClient()) {
                while (Is("hang")) Thread.Sleep(200);
                try {
                    var stream = client.GetStream();
                    stream.Read(new byte[4096], 0, 4096);
                    var answer = Encoding.ASCII.GetBytes("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                    stream.Write(answer, 0, answer.Length);
                } catch (IOException) { }
            }
        }
    }

    protected override void OnStop() { while (Is("stuck")) Thread.Sleep(200); }

    static void Main(string[] words) {
        if (words.Length > 0 && words[0] == "web") new Thread(Serve) { IsBackground = true }.Start();
        Run(new StandIn { ServiceName = "stand-in" });
    }
}
'@

function Assert($Holds, [string]$What) { if (-not $Holds) { throw "failed: $What" } }

function Invoke-Sc {
    $said = & "$env:SystemRoot\System32\sc.exe" @args
    if ($LASTEXITCODE -ne 0) { throw "sc.exe $args`: $said" }
}

# Nothing for a service that is not there.
function Get-Shown([string]$Name) { Get-CimInstance Win32_Service -Filter "Name='$Name'" }

function Get-Number([string]$Name) {
    $shown = Get-Shown $Name
    if ($shown) { [int]$shown.ProcessId } else { 0 }
}

function Get-Page {
    try { (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 "http://127.0.0.1:3197/").Content } catch { "" }
}

function Wait-For([string]$What, [int]$Seconds, [scriptblock]$Seen) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while (-not (& $Seen)) {
        if ($clock.Elapsed.TotalSeconds -gt $Seconds) {
            $Names + $Own | ForEach-Object { Get-Shown $_ } | Format-Table Name, State, ExitCode, ProcessId | Out-String | Write-Host
            Write-Host (Get-Page)
            throw "no $What after $Seconds s"
        }
        Start-Sleep 1
    }
    Write-Host ("  {0}: {1:n0} s" -f $What, $clock.Elapsed.TotalSeconds)
}

function Invoke-Watchdog([string[]]$Words, [string]$Given = "") {
    # Windows PowerShell turns each line of a program's errors into an error of its own.
    $ErrorActionPreference = "Continue"
    $said = ($Given | & $Watchdog @Words 2>&1 | Out-String)
    [pscustomobject]@{ Code = $LASTEXITCODE; Said = ($said -replace "\s+", " ") }
}

function Set-Switch([bool]$On) {
    Set-Content -Encoding ascii (Join-Path $Config "config.toml") "[features]`nprimary_watchdog = $("$On".ToLower())"
}

function Assert-Refused([string]$Reason) {
    $done = Invoke-Watchdog "install"
    Assert ($done.Code -eq 1 -and $done.Said.Contains($Reason)) "a refusal with '$Reason', not $done"
    Assert (-not (Get-Shown $Own)) "no service after a refusal"
    Assert (-not (Test-Path "$Installed\*")) "no program after a refusal"
}

function Install-Watchdog {
    $done = Invoke-Watchdog "install"
    Assert ($done.Code -eq 0) "the install: $done"
    Assert ((Get-Number $Own) -ne 0) "a running watchdog"
    Get-Number $Own
}

# Its key and its recipients, as the owner gives them.
function Get-Setup {
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    @{
        sender     = @{ id = "one"; homeserver = "http://127.0.0.1:9"; access_token = "t"; expires_at = $now + 7200 }
        recipients = @{ issued_at = $now; expires_at = $now + 7200; recipients = @() }
    } | ConvertTo-Json -Compress -Depth 5
}

function New-StandIn([string]$Name, [string]$Program, [string]$Words, [string]$Start = "auto") {
    Invoke-Sc create $Name type= own start= $Start binPath= ('\"' + $Program + '\" ' + $Words)
    Invoke-Sc start $Name
}

function Test-Install {
    # Any account may make a folder in C:\ProgramData, and would own it.
    New-Item -ItemType Directory $State | Out-Null
    $done = Invoke-Watchdog "setup", "--home", $HomeFolder (Get-Setup)
    Assert ($done.Code -eq 1 -and $done.Said.Contains("another account can open")) "a refused folder: $done"
    Assert (-not (Test-Path "$State\*")) "no key in a folder that others can open"
    [IO.Directory]::Delete($State)

    Set-Switch $false
    $done = Invoke-Watchdog "setup", "--home", $HomeFolder (Get-Setup)
    Assert ($done.Code -eq 0) "the setup: $done"
    foreach ($path in @($State) + @(Get-ChildItem $State | ForEach-Object FullName)) {
        $access = Get-Acl $path
        $who = @($access.Access | ForEach-Object { $_.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value } | Sort-Object -Unique)
        Assert (($who -join " ") -eq "S-1-5-18 S-1-5-32-544") "only the system and administrators at ${path}: $who"
    }

    Assert-Refused "the switch primary_watchdog is off"
    Set-Switch $true
    Set-Content -Encoding ascii "$Config\node-advertise.json" '{"primary": "another"}'
    Assert-Refused "this node is not the primary"
    Remove-Item "$Config\node-advertise.json"
    New-Item -ItemType Directory $Installed | Out-Null
    & icacls.exe $Installed /grant "*S-1-5-32-545:(OI)(CI)(M)" | Out-Null
    Assert-Refused "another account can change"
    if (Test-Path $Installed) { [IO.Directory]::Delete($Installed) }

    $first = Install-Watchdog
    Assert ((Install-Watchdog) -ne $first) "a second install that takes the first one's place"
    Wait-For "status page" 30 { (Get-Page) -ne "" }
    $before = Get-Number $Own
    Stop-Process -Force -Id $before
    Wait-For "watchdog that was killed" 30 { (Get-Number $Own) -notin 0, $before }
}

# Kill four, hang the web server, and say which processes they had.
function Stop-All {
    New-StandIn "ragon-web" "$Bin\ragon.exe" "web serve --port 3100"
    New-StandIn "ragon-chat" "$Bin\ragon.exe" "chat serve"
    New-StandIn "ragon-signal" "$Bin\ragon-signal.exe" "serve"
    New-StandIn "ragon-node-monitor" "$Bin\ragon-node-monitor.exe" "run" "demand"
    New-StandIn "ragon-code-index" "$Bin\ragon.exe" "index serve"
    Wait-For "stand-ins" 20 { -not ($Names | Where-Object { (Get-Number $_) -eq 0 }) }
    Assert ((Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:3100/healthz").StatusCode -eq 200) "a web server"
    $web = Get-Number "ragon-web"
    foreach ($name in $Names | Where-Object { $_ -ne "ragon-web" }) { Stop-Process -Force -Id (Get-Number $name) }
    # It takes connections, answers none, and does not stop when it is asked to.
    New-Item "$Bin\hang", "$Bin\stuck" | Out-Null
    $web
}

function Get-Numbers { ($Names | ForEach-Object { "$_=$(Get-Number $_)" }) -join " " }

function Test-Repairs {
    Set-Switch $false
    Wait-For "end of the page" 30 { (Get-Page) -eq "" }
    $web = Stop-All
    Start-Sleep 2
    $broken = Get-Numbers
    # Longer than every repair below may take.
    Start-Sleep 100
    Assert ((Get-Numbers) -eq $broken) "switched off, and still ${broken}, not $(Get-Numbers)"
    Write-Host "  switched off: nothing was touched"

    Set-Switch $true
    Wait-For "end of the web server that hung" 150 { (Get-Number "ragon-web") -ne $web }
    Remove-Item "$Bin\hang", "$Bin\stuck"
    Wait-For "web server that hung" 60 {
        try { (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 "http://127.0.0.1:3100/healthz").StatusCode -eq 200 } catch { $false }
    }
    # These wait for the web server that they need.
    Wait-For "chat that was killed" 100 { (Get-Number "ragon-chat") -ne 0 }
    Wait-For "Signal that was killed" 100 { (Get-Number "ragon-signal") -ne 0 }
    foreach ($name in "ragon-node-monitor", "ragon-code-index") { Assert ((Get-Number $name) -eq 0) "$name left alone" }
    $page = Get-Page
    foreach ($said in "Services left alone", "code index", "protection of the watchdog when memory runs out", "safety check of the model start") {
        Assert $page.Contains($said) "'$said' on the page: $page"
    }
    foreach ($said in "locked memory for the watchdog", "memory pressure reading") {
        Assert (-not $page.Contains($said)) "no '$said' on the page: $page"
    }
    $memory = (Get-Process -Id (Get-Number $Own)).WorkingSet64 / 1MB
    Assert ($memory -le 16) "at most 16 MiB of memory, not $memory"
    Write-Host ("  the watchdog uses {0:n1} MiB" -f $memory)
}

function Test-Removal {
    # The installed program itself, as `ragon uninstall` starts it: Windows cannot delete it while it runs.
    $said = & "$Installed\$Own.exe" uninstall
    Assert ($LASTEXITCODE -eq 0 -and (Test-Path "$State\install.json")) "a removal that keeps the key: $said"
    Assert (-not (Get-Shown $Own) -and -not (Test-Path "$Installed\*.exe")) "no service and no program"
    Assert ((Get-Number "ragon-web") -ne 0) "the other services untouched"
    $done = Invoke-Watchdog "uninstall", "--purge"
    Assert ($done.Code -eq 0 -and -not (Test-Path $State) -and -not (Test-Path $Installed)) "a removal of everything: $done"
}

$there = @($Names + $Own | Where-Object { Get-Shown $_ }) + @($Ragon, $Installed, $State, $HomeFolder | Where-Object { Test-Path $_ })
if ($there) { throw "this computer is in use, nothing was done: $there" }
try {
    New-Item -ItemType Directory $Bin, $Config | Out-Null
    Add-Type -TypeDefinition $StandIn -ReferencedAssemblies System, System.ServiceProcess -OutputType ConsoleApplication -OutputAssembly "$Bin\ragon.exe"
    foreach ($name in "ragon-signal", "ragon-node-monitor") { Copy-Item "$Bin\ragon.exe" "$Bin\$name.exe" }
    Test-Install
    Test-Repairs
    Test-Removal
    Write-Host "pass: killed and hung services came back; an off and a foreign one did not"
} finally {
    foreach ($name in @($Own) + $Names) {
        $number = Get-Number $name
        if (Get-Shown $name) { Invoke-Sc delete $name }
        if ($number) { Stop-Process -Force -Id $number }
    }
    Start-Sleep 1
    foreach ($folder in $Ragon, $Installed, $State, $HomeFolder) {
        if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
    }
}
