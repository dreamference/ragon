# est_minutes=1 needs=none kit=none platform=windows scope=platform-specific
# Needs an administrator and one connected hardware adapter. The setup scripts always run in Windows
# PowerShell 5.1, whichever PowerShell runs this file.
# covers: both setup scripts read the network's identifier: List, then the second reading of each
# listed network that `ragon server setup` does after it marked it Private. It only reads.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$result = 'FAIL'
$head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { 'unknown' }

# As memory_setup_windows.rs starts it: its own process, nothing of the caller's environment, and
# the script on standard input.
function Invoke-Setup([string]$Script, [hashtable]$Request) {
    $bytes = [Text.Encoding]::UTF8.GetBytes((ConvertTo-Json -InputObject $Request -Compress))
    $hex = [BitConverter]::ToString($bytes).Replace('-', '')
    $text = [IO.File]::ReadAllText((Join-Path $source "ragon-rs/supervisor/src/$Script"))
    $folder = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0'
    $start = New-Object Diagnostics.ProcessStartInfo (Join-Path $folder 'powershell.exe')
    $start.Arguments = '-NoProfile -NonInteractive -Command "& ([scriptblock]::Create([Console]::In.ReadToEnd()))"'
    $start.WorkingDirectory = Join-Path $env:SystemRoot 'System32'
    $start.UseShellExecute = $false
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.EnvironmentVariables.Clear()
    $start.EnvironmentVariables['SystemRoot'] = $env:SystemRoot
    $start.EnvironmentVariables['windir'] = $env:SystemRoot
    $start.EnvironmentVariables['PSModulePath'] = Join-Path $folder 'Modules'
    $process = [Diagnostics.Process]::Start($start)
    $why = $process.StandardError.ReadToEndAsync()
    $process.StandardInput.Write("`$setupInput = '$hex'`n$text")
    $process.StandardInput.Close()
    $said = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw "$Script $($Request.operation): $($why.Result.Trim())" }
    return $said.Trim()
}

try {
    $source = if ($env:RUN_REPO) { $env:RUN_REPO } else { Split-Path -Parent $PSScriptRoot }

    $json = Invoke-Setup 'network_setup_windows.ps1' @{ operation = 'List' }
    if ($json -notmatch '^\[') { throw 'List did not return a JSON array.' }
    $connections = ConvertFrom-Json -InputObject $json
    if ($connections.Count -eq 0) { throw 'The fixture needs an eligible connected hardware adapter.' }
    foreach ($connection in $connections) {
        if ([guid]::ParseExact($connection.adapter, 'D') -eq [guid]::Empty -or
            [guid]::ParseExact($connection.network, 'D') -eq [guid]::Empty) {
            throw 'List returned an empty adapter or network GUID.'
        }
        $category = Invoke-Setup 'host_setup_windows.ps1' @{ operation = 'Network'; network = $connection.network }
        if (@('"Public"', '"Private"', '"Domain"') -cnotcontains $category) {
            throw "The second reading did not find the listed network: $category"
        }
        $line = "Listed network read back as $category."
        Write-Output $line
        if ($env:RUN_EVIDENCE) { Add-Content -LiteralPath (Join-Path $env:RUN_EVIDENCE 'readings.log') -Value $line }
    }
    $result = 'PASS'
} catch {
    Write-Output "Proof failed: $_"
    if ($env:RUN_EVIDENCE) { Add-Content -LiteralPath (Join-Path $env:RUN_EVIDENCE 'readings.log') -Value "Proof failed: $_" }
}
Write-Output "RUN-RESULT issue=6624 result=$result platform=windows head=$head needs=none"
exit [int]($result -ne 'PASS')
