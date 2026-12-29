# est_minutes=3 needs=none platform=windows scope=platform-specific tools=python,ssh,sshd
# covers: a paired Windows node whose sshd starts PowerShell is removed: its refusal arrives with exit code 1, the
# removal ends all the same, and the primary's key is refused afterwards. The node is the kit's ragon behind an sshd
# of this run on loopback, with folders of its own; the primary is this checkout.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5471' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $ragon = Join-Path (Require-Kit) 'bin/ragon.exe'
    # The setting is the machine's, so this run reads it and does not change it.
    $shell = [string](Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\OpenSSH' -ErrorAction SilentlyContinue).PSObject.Properties['DefaultShell'].Value
    Write-Host "DefaultShell=$shell"
    if ((Split-Path -Leaf $shell) -notin 'powershell.exe', 'pwsh.exe') { throw 'The sshd of this machine does not start PowerShell' }
    # The kit's ragon would hand the pairing to an installed node, and the removal would reach that one.
    $installed = @(Get-CimInstance Win32_Service | Where-Object { $_.PathName -match '\bserver run --service\b' })
    if ($installed) { throw "This machine has a node of its own: $($installed.Name)" }

    $venv = Join-Path $fixture 'venv'
    $python = Join-Path $venv 'Scripts\python.exe'
    Invoke-Logged 'venv.log' python.exe @('-m', 'venv', $venv)
    Invoke-Logged 'packages.log' $python @('-m', 'pip', 'install', '--disable-pip-version-check', 'argon2-cffi>=23.1.0', 'cryptography>=42.0')
    $env:PYTHONUTF8 = '1'
    $env:PYTHONDONTWRITEBYTECODE = '1'
    # With an end of its input: the ssh of Windows waits for one that stays open.
    $null | & $python (Join-Path $source 'runs/5471.py') $fixture $ragon $evidence 2>&1 |
        ForEach-Object { "$_" } | Tee-Object -FilePath (Join-Path $evidence 'removal.log') | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'The removal did not go as it should (see removal.log)' }
}
