# The graphics memory and page file set-up on a real node (tracker #4440): from the values Windows came
# with, over the one restart, to a started model. RESTARTS THIS PC in the steps "factory",
# "set", "restore" and "back".
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\node-memory-proof.ps1 -Step before
#   ... -Step factory -RestartsThisPc (only on a PC that is set up already: the values Windows came with,
#                                      to be done before "before"; the PC restarts)
#   ... -Step set -RestartsThisPc     (the PC restarts)
#   ... -Step after                   (once the node is up again)
#   ... -Step restore -RestartsThisPc (what an uninstall does with both values, tracker #4443; the PC
#                                      restarts, and "before" then finds the values and no record again)
#   ... -Step back -RestartsThisPc    (both values as they were at the very start; the PC restarts)
#
# Run elevated, on a PC with an installed node that is announced for it, never beside other work. It starts
# the installed ragon.exe alone. What it knows from step to step is in the folder $Work. Each line is PASS
# or FAIL; the exit code is the number of failures. Plain PowerShell 5.1.
#
# Where the driver does not let the program set the graphics memory, "before" passes with a refusal that says
# what to choose, and "set" stops.
param(
    [Parameter(Mandatory = $true)][ValidateSet("factory", "before", "set", "after", "restore", "back")][string]$Step,
    [switch]$RestartsThisPc,
    [string]$Ragon = (Join-Path $env:ProgramFiles "Ragon\current\bin\ragon.exe"),
    [string]$Record = (Join-Path $env:ProgramFiles "Ragon-Node-Settings\memory.json"),
    [string]$State = (Join-Path $env:ProgramData "Ragon\node"),
    [string]$Graphics = (Join-Path $env:ProgramFiles "Ragon\current\engine\ragon-graphics-memory.exe"),
    [int]$FactoryMib = 2048,
    [int]$Port = 8000,
    [string]$Work = (Join-Path $env:ProgramData "Ragon-Memory-Proof")
)
$ErrorActionPreference = "Stop"
$Key = "HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management"
$Failures = 0
function Check([string]$Name, [bool]$Ok) {
    if ($Ok) { Write-Host "PASS $Name" } else { Write-Host "FAIL $Name" -ForegroundColor Red; $script:Failures++ }
}
function Get-Setting { return (@((Get-ItemProperty -LiteralPath $Key -Name PagingFiles).PagingFiles) -join "|") }
function Get-Boot { return (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime() }
function Invoke-Memory([string[]]$Words) {
    $Saved = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    # No console on its input: nobody can be asked.
    try { $Text = ($null | & $Ragon server memory @Words 2>&1 | Out-String) } finally { $ErrorActionPreference = $Saved }
    Write-Host $Text
    return @{ Exit = $LASTEXITCODE; Text = $Text }
}

$Principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw "run this elevated" }
if (-not (Test-Path -LiteralPath $Ragon)) { throw "no installed node: $Ragon" }
if ($Step -in "factory", "set", "restore", "back" -and -not $RestartsThisPc) { throw "the step $Step restarts this PC: pass -RestartsThisPc once that is agreed" }
$Known = Join-Path $Work "known.json"
$Original = Join-Path $Work "original.json"
if ($Step -in "set", "after", "restore", "back" -and -not (Test-Path -LiteralPath $Known)) { throw "run -Step before first" }

function Get-Present { return [int](((& $Graphics read) -match "^present_mib ") -replace "\D", "") }
# The page file's setting first: the driver restarts the PC at once when the graphics memory changes.
function Set-Both([string[]]$PageFiles, [int]$Mib) {
    Set-ItemProperty -LiteralPath $Key -Name PagingFiles -Type MultiString -Value $PageFiles
    Check "the page file's setting is written" ((Get-Setting) -ceq ($PageFiles -join "|"))
    if ($Failures) { return }
    if ($Mib -and (Get-Present) -ne $Mib) {
        & $Graphics set $Mib
        Check "the driver took $Mib MiB" ($LASTEXITCODE -eq 0)
    } else { & "$env:SystemRoot\System32\shutdown.exe" /r /t 10 }
}

switch ($Step) {
    "factory" {
        if ((Test-Path -LiteralPath $Original) -or (Test-Path -LiteralPath $Record)) { throw "this PC was taken back before: finish with -Step back" }
        New-Item -ItemType Directory -Force -Path $Work | Out-Null
        @{ PageFiles = @((Get-Setting) -split "\|"); Mib = (Get-Present) } | ConvertTo-Json | Set-Content -LiteralPath $Original -Encoding UTF8
        Set-Both @("?:\pagefile.sys") $FactoryMib
    }
    "before" {
        if (Test-Path -LiteralPath $Record) { throw "$Record is there already: this PC was set up before" }
        $Old = Get-Setting
        $Plan = Invoke-Memory @("--plan")
        $Alone = Invoke-Memory @()
        Check "it names the change, or what is missing (exit 3 or 4)" ($Plan.Exit -in 3, 4)
        Check "with nobody to ask it does the same" ($Alone.Exit -eq $Plan.Exit)
        Check "and says that nothing was changed" ($Alone.Text -match "Nothing was changed")
        Check "the page file's setting is untouched" ((Get-Setting) -ceq $Old)
        Check "no record was written" (-not (Test-Path -LiteralPath $Record))
        if ($Plan.Exit -eq 3) {
            Check "the question names the one restart and the programs it closes" ($Plan.Text -match "restarts once\. Open programs are closed")
        }
        New-Item -ItemType Directory -Force -Path $Work | Out-Null
        @{ Setting = $Old; Plan = $Plan.Exit; Boot = (Get-Boot).ToString("o") } | ConvertTo-Json | Set-Content -LiteralPath $Known -Encoding UTF8
    }
    "set" {
        $Before = Get-Content -LiteralPath $Known -Raw | ConvertFrom-Json
        if ($Before.Plan -ne 3) { throw "this PC still lacks what the step before named" }
        $Set = Invoke-Memory @("--set-and-restart")
        Check "it is set and the restart is on its way" ($Set.Exit -eq 0)
        $Written = Get-Content -LiteralPath $Record -Raw | ConvertFrom-Json
        Check "the old setting is in the record" ((@($Written.before.page_files) -join "|") -ceq $Before.Setting)
        Check "the new setting is a fixed size" ((Get-Setting) -match "^[A-Z]:\\pagefile\.sys (\d+) \1(\||$)")
    }
    "after" {
        $Before = Get-Content -LiteralPath $Known -Raw | ConvertFrom-Json
        $Since = ([DateTime]$Before.Boot).ToUniversalTime()
        $Starts = @(Get-WinEvent -FilterHashtable @{ LogName = "System"; ProviderName = "Microsoft-Windows-Kernel-General"; Id = 12; StartTime = $Since.ToLocalTime().AddMinutes(1) } -ErrorAction SilentlyContinue)
        Check "Windows started once since" ($Starts.Count -eq 1)
        $Written = Get-Content -LiteralPath $Record -Raw | ConvertFrom-Json
        $Active = (Get-CimInstance Win32_PageFileUsage | Measure-Object -Property AllocatedBaseSize -Sum).Sum
        Check "the graphics memory is 96 GB" ((Get-Present) -eq 98304)
        Check "the page file in use has the size that was set" ($Active + 256 -ge $Written.set.page_total_mib)
        $Status = (& $Ragon server status --name ragon-node --state-dir $State 2>&1 | Out-String)
        Check "server status says that both values hold" ($Status -match "memory: graphics memory and page file are as set on")
        $Log = Get-Content -LiteralPath (Join-Path $State "supervisor.log") -Tail 400 -ErrorAction SilentlyContinue
        Check "the service said so at its start" ([bool]($Log -match "memory: graphics memory and page file are as set on"))
        $Again = Invoke-Memory @("--set-and-restart")
        Check "a second run finds both right and does nothing" ($Again.Exit -eq 0 -and $Again.Text -match "already right")
        $Healthy = $false
        $Until = (Get-Date).AddMinutes(10)
        while (-not $Healthy -and (Get-Date) -lt $Until) {
            try { $Healthy = (Invoke-WebRequest -UseBasicParsing -TimeoutSec 5 -Uri "http://127.0.0.1:$Port/health").StatusCode -eq 200 } catch { Start-Sleep -Seconds 5 }
        }
        Check "the node's model answers" $Healthy
    }
    "restore" {
        $Written = Get-Content -LiteralPath $Record -Raw | ConvertFrom-Json
        $Old = @($Written.before.page_files) -join "|"
        $Text = ($null | & $Ragon server setup --restore --plan 2>&1 | Out-String)
        $Exit = $LASTEXITCODE
        Write-Host $Text
        Check "the plan names both values and changes nothing" ($Exit -eq 3 -and $Text -match "back +graphics memory: 96 GB now" -and $Text -match "back +page file: " -and (Test-Path -LiteralPath $Record))
        if ($Failures) { break }
        $Text = ($null | & $Ragon server setup --restore --yes 2>&1 | Out-String)
        $Exit = $LASTEXITCODE
        Write-Host $Text
        Check "it is put back and the restart is on its way" ($Exit -eq 0)
        Check "the page file's setting is the old one" ((Get-Setting) -ceq $Old)
        Check "the record is gone" (-not (Test-Path -LiteralPath $Record))
    }
    "back" {
        if (Test-Path -LiteralPath $Original) {
            $Start = Get-Content -LiteralPath $Original -Raw | ConvertFrom-Json
            $Files = [string[]]@($Start.PageFiles); $Mib = [int]$Start.Mib
        } else {
            $Written = Get-Content -LiteralPath $Record -Raw | ConvertFrom-Json
            $Files = [string[]]@($Written.before.page_files); $Mib = [int]$Written.before.graphics_option_mib
        }
        Remove-Item -LiteralPath $Record -ErrorAction SilentlyContinue
        Remove-Item -Recurse -LiteralPath $Work
        Set-Both $Files $Mib
    }
}
exit $Failures
