# est_minutes=2 needs=none platform=windows scope=platform-specific kit=none tools=python
# covers: The release's SHA256SUMS, written by this checkout for every file 0.9.12 has, verifies with the ssh-keygen of Windows, called as the published installers call it.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5356' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $env:PYTHONDONTWRITEBYTECODE = '1'
    $payload = Join-Path $fixture 'payload'
    $sums = Join-Path $fixture 'SHA256SUMS'
    $maker = Join-Path $fixture 'payload.py'
    @'
"""A small file for each name a full 0.9.12 has, and each target's list of its programs."""
import hashlib, re, sys
from pathlib import Path

root, payload = map(Path, sys.argv[1:])
sys.path.insert(0, str(root / "scripts"))
import release_asset_plan

inputs = dict.fromkeys(("build_ragon", "build_desktop", "build_clients", "build_mac_preview",
                        "build_windows", "build_desk", "build_ide_extension"), True)
inputs |= {"prerelease": False, "mac_clients": "build", "ragon_runner": "ubuntu-24.04-arm",
           "desktop_runner": "ubuntu-24.04-arm", "windows_x64_runner": "box"}
names = release_asset_plan.planned_assets(root, "0.9.12", inputs) | {"engine-images.json"}
payload.mkdir()
for name in names:
    (payload / name).write_bytes(name.encode())
for name in names:
    if target := re.fullmatch(r"ragon-((?:aarch64|x86_64)-.+)\.sha256sums", name):
        programs = sorted(n for n in names if n.endswith(f"-{target[1]}.gz"))
        lines = (f"{hashlib.sha256(n.encode()).hexdigest()}  {n}\n" for n in programs)
        (payload / name).write_bytes("".join(lines).encode())
print(len(names), "files")
if len(names) < 100:
    sys.exit("too few files for a full release")
'@ | Set-Content -Encoding ascii -LiteralPath $maker
    Invoke-Logged 'payload.log' python @($maker, $source, $payload)
    Get-Content -LiteralPath (Join-Path $evidence 'payload.log') | Out-Host
    Invoke-Logged 'write.log' python @((Join-Path $source 'scripts/promotion_checksums.py'), 'write', $payload, $sums)
    Copy-Item -LiteralPath $sums -Destination $evidence
    Write-Host "SHA256SUMS: $((Get-Item -LiteralPath $sums).Length) bytes, $(@(Get-Content -LiteralPath $sums).Count) lines"

    $keygen = Join-Path $env:SystemRoot 'System32\OpenSSH\ssh-keygen.exe'
    Write-Host "ssh-keygen $((Get-Item -LiteralPath $keygen).VersionInfo.FileVersion), PowerShell $($PSVersionTable.PSVersion)"
    $key = Join-Path $fixture 'key'
    $signers = Join-Path $fixture 'signers'
    # The call of install.ps1's Test-Signature, but with an end: exit code, or 'hangs'.
    function Get-Answer([string]$Arguments, [string]$In) {
        $given = @{ FilePath = $keygen; ArgumentList = $Arguments; NoNewWindow = $true; PassThru = $true
            RedirectStandardOutput = (Join-Path $fixture 'out'); RedirectStandardError = (Join-Path $fixture 'err') }
        if ($In) { $given.RedirectStandardInput = $In }
        $process = Start-Process @given
        # Windows PowerShell 5.1 knows the exit code later only of a process whose handle was read.
        [void]$process.Handle
        if ($process.WaitForExit(20000)) { $process.WaitForExit(); return "$($process.ExitCode)" }
        $process.Kill()
        $process.WaitForExit()
        'hangs'
    }
    function Get-Verdict([string]$Message, [string]$Signature) {
        Get-Answer "-Y verify -f `"$signers`" -I ragon-release -n ragon-release -s `"$Signature`"" $Message
    }
    if ((Get-Answer "-q -t ed25519 -N `"`" -f `"$key`"") -ne '0') { throw 'No test key' }
    $public = (Get-Content -LiteralPath "$key.pub") -split ' '
    [IO.File]::WriteAllText($signers, "ragon-release $($public[0]) $($public[1])`n")

    # What the limit is about on this computer; it decides nothing.
    $long = Join-Path $fixture 'long'
    [IO.File]::WriteAllText($long, 'x' * 8193)
    foreach ($file in $long, $sums) {
        if ((Get-Answer "-q -Y sign -f `"$key`" -n ragon-release `"$file`"") -ne '0') { throw "Could not sign $file" }
    }
    Write-Host "A signed file of 8193 bytes: $(Get-Verdict $long "$long.sig")"

    $answer = Get-Verdict $sums "$sums.sig"
    Write-Host "The signed SHA256SUMS: $answer"
    if ($answer -ne '0') { throw "ssh-keygen does not accept the release's signed SHA256SUMS: $answer" }
    $changed = Join-Path $fixture 'changed'
    [IO.File]::WriteAllText($changed, [IO.File]::ReadAllText($sums).Replace('install.ps1', 'install.ps2'))
    $answer = Get-Verdict $changed "$sums.sig"
    Write-Host "The same list, changed after it was signed: $answer"
    if ($answer -in '0', 'hangs') { throw "A changed SHA256SUMS is not refused: $answer" }
}
