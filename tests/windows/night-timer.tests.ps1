# The Night Shift scheduled task against the real Task Scheduler (#3238): the installer's own
# Set-NodeNightTimer and Remove-NodeNightTimer run a real ragon.exe, and the task is read back.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\night-timer.tests.ps1 -Ragon <ragon.exe> -Disposable
#
# It creates a stand-in service named ragon-node (the task runs as that service's account) and the
# task \Ragon-Night-Shift, so it runs only on a throwaway administrator machine (a hosted runner),
# and refuses where either already exists. Plain PowerShell 5.1, no Pester.
param([Parameter(Mandatory = $true)][string]$Ragon, [switch]$Disposable,
      [string]$Script)
$ErrorActionPreference = "Stop"
if (-not $Script) { $Script = Join-Path $PSScriptRoot "..\..\install.ps1" }

function Get-NightTask {
    $service = New-Object -ComObject 'Schedule.Service'
    $service.Connect()
    try { return $service.GetFolder('\').GetTask('Ragon-Night-Shift') } catch {
        if ($_.Exception.GetBaseException().HResult -ne -2147024894) { throw }
        return $null
    }
}
function Check([string]$Name, $Actual, $Expected) {
    if ("$Actual" -cne "$Expected") { throw "FAIL $Name`n   expected: $Expected`n   actual:   $Actual" }
    Write-Host "ok   $Name"
}

if (-not $Disposable) { throw "this test registers a service and a scheduled task: pass -Disposable on a throwaway machine" }
if (Get-Service ragon-node -ErrorAction SilentlyContinue) { throw "a ragon-node service exists; this is not a throwaway machine" }
if (Get-NightTask) { throw "the task \Ragon-Night-Shift exists; this is not a throwaway machine" }

$Ragon = (Resolve-Path $Ragon).Path
$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile((Resolve-Path $Script).Path, [ref]$Tokens, [ref]$Errors)
$Names = "Invoke-NodeNative", "Remove-NodeTree", "Get-NodeNightMarker", "Set-NodeNightTimer", "Remove-NodeNightTimer"
$Pieces = @($Tree.EndBlock.Statements | Where-Object {
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $Names -contains $_.Name
} | ForEach-Object { $_.Extent.Text })
Check "install.ps1 has the functions under test" $Pieces.Count $Names.Count
Invoke-Expression ($Pieces -join "`n")

$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon night " + [Guid]::NewGuid().ToString("N"))
$Paths = @{ State = $Temp; Jobs = (Join-Path $Temp "jobs"); Bin = (Split-Path -Parent $Ragon) }
$Tools = @{ Ragon = $Ragon }
# The installer's own fallback removes the task itself; here it would hide a ragon.exe that cannot.
$Hooks = @{ RemoveNightTask = { throw "ragon.exe did not remove the task" } }
$Marker = Join-Path $Temp "night\scheduled-task"
New-Item -ItemType Directory -Force -Path $Paths.Jobs, (Join-Path $Temp "night") | Out-Null
& "$env:SystemRoot\System32\sc.exe" create ragon-node binPath= "$env:SystemRoot\System32\cmd.exe" obj= "NT SERVICE\ragon-node" start= demand | Out-Null
if ($LASTEXITCODE -ne 0) { throw "could not create the stand-in service" }
try {
    foreach ($Round in "install", "install again") {
        Set-NodeNightTimer $Paths $Tools
        $Task = Get-NightTask
        Check "$Round registers the task" ($null -ne $Task) $true
        $Definition = $Task.Definition
        $Action = $Definition.Actions.Item(1)
        Check "$Round, program" $Action.Path $Ragon
        Check "$Round, arguments" $Action.Arguments "night node --scheduled-tick --jobs-dir `"$($Paths.Jobs)`""
        Check "$Round, every minute" $Definition.Triggers.Item(1).Repetition.Interval "PT1M"
        $Account = $Definition.Principal.UserId
        Check "$Round, the service's account" ($Account -match '(^|\\)ragon-node$|^S-1-5-80-') $true
        Check "$Round marks the queue" (Test-Path -LiteralPath $Marker) $true
    }
    Remove-NodeNightTimer $Paths $Tools $Hooks
    Check "removal takes the task away" ($null -eq (Get-NightTask)) $true
    Check "removal takes the mark away" (Test-Path -LiteralPath $Marker) $false
} finally {
    if (Get-NightTask) { & "$env:SystemRoot\System32\schtasks.exe" /delete /tn \Ragon-Night-Shift /f | Out-Null }
    & "$env:SystemRoot\System32\sc.exe" delete ragon-node | Out-Null
    Remove-Item -Recurse -Force -LiteralPath $Temp -ErrorAction SilentlyContinue
}
Write-Host "night-timer: all checks passed"
