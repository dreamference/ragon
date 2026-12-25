# One-off probe on a throwaway branch: does Windows let go of a service account's registry by itself, and if not, what does.
param([string]$Bin, [string]$Way)
$name = "probe-$Way"; $root = "$env:ProgramData\$name"
New-Item -ItemType Directory -Force "$root\state" | Out-Null
Copy-Item "$Bin\ragon-supervisor.exe", "$Bin\ragon-standin-engine.exe" $root
$common = @("--name", $name, "--state-dir", "$root\state", "--port", "18999")
& "$root\ragon-supervisor.exe" server install @common -- "$root\ragon-standin-engine.exe" --port 18999
& "$root\ragon-supervisor.exe" server start @common --wait 30 | Select-Object -Last 2
$path = "$env:SystemRoot\ServiceProfiles\$name"
function Rec { Get-CimInstance Win32_UserProfile | Where-Object { $_.LocalPath -ieq $path } }
$sid = (Rec).SID; "sid $sid, running: loaded $((Rec).Loaded)"
& "$root\ragon-supervisor.exe" server stop @common | Out-Null
sc.exe delete $name
$clock = [Diagnostics.Stopwatch]::StartNew()
$most = if ($Way -eq "wait") { 100 } else { 3 }
while ($clock.Elapsed.TotalSeconds -lt $most -and (Rec).Loaded) { Start-Sleep 2 }
"after $([int]$clock.Elapsed.TotalSeconds) s: loaded $((Rec).Loaded), status $((Rec).Status), refcount $((Rec).RefCount)"
if ($Way -eq "unload") {
    foreach ($key in "${sid}_Classes", $sid) { $said = (reg.exe unload "HKU\$key" 2>&1 | Out-String).Trim(); "unload ${key}: exit $LASTEXITCODE $said" }
    "then: loaded $((Rec).Loaded)"
}
try { Rec | Remove-CimInstance -ErrorAction Stop; "remove: ok" } catch { "remove: $($_.Exception.Message)" }
"record $([bool](Rec)), folder $(Test-Path $path)"
if (Test-Path $path) { "files left: $(@(Get-ChildItem -Recurse -Force $path -ErrorAction SilentlyContinue).Count)" }
exit 0
