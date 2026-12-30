# Run script of #5580: Codex's Windows sandbox crate, all of it that a disposable administrator can run.
# est_minutes=8 needs=none platform=windows tools=disposable-windows-vm,sandbox-test-kit scope=platform-specific
# The test kit is the folder runs/5580-kit.ps1 makes, in RUN_SANDBOX_KIT or RUN_KIT (exit 75 without
# it or without RUN_DISPOSABLE_WINDOWS=1: a tool is missing, nothing was tried). The tests make local accounts and network filters, and need
# an administrator at a desktop (not an SSH session), so the script makes an administrator of its
# own, restarts (exit 3010) and reads the result when started again with ROW_PHASE=2.
# Only for a Windows that is thrown away: RUN_DISPOSABLE_WINDOWS=1.
$ErrorActionPreference = 'Stop'
$Repo = if ($env:RUN_REPO) { $env:RUN_REPO } else { Split-Path -Parent $PSScriptRoot }
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { (& git -C $Repo rev-parse HEAD 2>$null) }
if (-not $Head) { $Head = 'unknown' }
$Root = 'C:\run-5580'
$Phase = if ($env:ROW_PHASE) { [int]$env:ROW_PHASE } else { 1 }
# Every test the crate has, less the ones upstream ignores; the two more it ignores for a kept machine.
$Active = 262
$Ignored = 2

function Finish([bool]$Passed, [string]$Why) {
    if ($Why) { Write-Output $Why }
    if ($env:RUN_EVIDENCE) { Copy-Item "$Root\out\*" $env:RUN_EVIDENCE -Force -ErrorAction SilentlyContinue }
    $Result = if ($Passed) { 'PASS' } else { 'FAIL' }
    Write-Output "RUN-RESULT issue=5580 result=$Result platform=windows head=$Head needs=none"
    exit ([int](-not $Passed))
}

if ($Phase -eq 1) {
    if ($env:RUN_DISPOSABLE_WINDOWS -ne '1') { Write-Output 'missing tool disposable-windows-vm (RUN_DISPOSABLE_WINDOWS=1): this run changes the machine'; exit 75 }
    $Kit = if ($env:RUN_SANDBOX_KIT) { $env:RUN_SANDBOX_KIT } else { $env:RUN_KIT }
    if (-not $Kit -or -not (Test-Path "$Kit\sandbox-nextest.tar.zst")) { Write-Output 'missing tool sandbox-test-kit (runs/5580-kit.ps1)'; exit 75 }
    New-Item -ItemType Directory -Force "$Root\kit", "$Root\out", "$Root\ws", "$Root\tmp", "$Root\home", "$Root\x1", "$Root\x2" | Out-Null
    # The sandbox's restricted tokens reach a folder through Users, not only through its owner.
    & icacls.exe $Root /grant '*S-1-5-32-545:(OI)(CI)M' /Q | Out-Null
    Copy-Item "$Kit\*" "$Root\kit" -Recurse -Force
    Copy-Item "$Root\kit\bin\*140*.dll" "$env:SystemRoot\System32" -ErrorAction SilentlyContinue
    $Filters = & python -c "import sys, tomllib; print(' | '.join('(' + ' '.join(e['filter'].split()) + ')' for e in tomllib.load(open(sys.argv[1], 'rb'))['ignored']))" "$Repo\codex-tests\windows-sandbox.toml" 2>$null
    if (-not $Filters) {
        # No Python in this Windows: read the one filter of the [[ignored]] entry.
        $Toml = Get-Content -Raw "$Repo\codex-tests\windows-sandbox.toml"
        $Filters = [regex]::Match($Toml, '(?s)\[\[ignored\]\]\s*filter = """(.*?)"""').Groups[1].Value
        $Filters = ($Filters -split '\s+' | Where-Object { $_ }) -join ' '
    }
    if (-not $Filters) { Finish $false 'no [[ignored]] filter found' }
    Set-Content "$Root\ignored.txt" $Filters
    Set-Content "$Root\inner.ps1" -Encoding utf8 -Value @'
$R = 'C:\run-5580'
# The machine's own search paths: a PowerShell that started this adds folders its children cannot use.
$env:PATH = "$R\kit\bin;" + [Environment]::GetEnvironmentVariable('Path', 'Machine')
$env:PSModulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine')
function Set-Helpers($Extracted) {
    # Where the test programs look for the two helpers the archive carries.
    foreach ($Name in 'codex-windows-sandbox-setup', 'codex-command-runner') {
        foreach ($Var in "CARGO_BIN_EXE_$Name", ('CARGO_BIN_EXE_' + $Name.Replace('-', '_'))) {
            [Environment]::SetEnvironmentVariable($Var, "$Extracted\target\ci-test\$Name.exe", 'Process')
        }
    }
}
$env:INSTA_WORKSPACE_ROOT = "$R\ws"
$env:HOME = "$R\home"
$env:INSTA_UPDATE = 'no'
$env:RAGON_UPSTREAM_TESTS = '1'
$env:RUST_MIN_STACK = '8388608'
$env:TEMP = $env:TMP = $env:TMPDIR = "$R\tmp"
$Common = @('nextest', 'run', '--archive-file', "$R\kit\sandbox-nextest.tar.zst", '--workspace-remap', "$R\kit\ws", '--no-fail-fast', '--test-threads', '4', '--status-level', 'fail', '--final-status-level', 'fail')
Set-Helpers "$R\x1"
& "$R\kit\bin\cargo-nextest.exe" @Common --extract-to "$R\x1" *> "$R\out\active.txt"
Set-Helpers "$R\x2"
& "$R\kit\bin\cargo-nextest.exe" @Common --extract-to "$R\x2" --run-ignored only -E (Get-Content "$R\ignored.txt") *> "$R\out\ignored.txt"
Set-Content "$R\out\done" 'done'
'@
    $User = 'run5580'
    $Pass = 'uU1!' + [guid]::NewGuid().ToString('N').Substring(0, 14)
    New-LocalUser $User -Password (ConvertTo-SecureString $Pass -AsPlainText -Force) -PasswordNeverExpires | Out-Null
    Add-LocalGroupMember -SID 'S-1-5-32-544' -Member $User
    $Logon = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
    Set-ItemProperty $Logon AutoAdminLogon '1'
    Set-ItemProperty $Logon DefaultUserName $User
    Set-ItemProperty $Logon DefaultDomainName $env:COMPUTERNAME
    Set-ItemProperty $Logon DefaultPassword $Pass
    New-Item -Force 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE' | Out-Null
    Set-ItemProperty 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\OOBE' DisablePrivacyExperience 1 -Type DWord
    $Trigger = New-ScheduledTaskTrigger -AtLogOn -User $User
    $Trigger.Delay = 'PT10S'
    $Pwsh = "$env:ProgramFiles\PowerShell\7\pwsh.exe"
    Register-ScheduledTask 'run5580' -Trigger $Trigger -Principal (New-ScheduledTaskPrincipal -UserId $User -LogonType Interactive -RunLevel Highest) -Action (New-ScheduledTaskAction -Execute $Pwsh -Argument "-NoProfile -ExecutionPolicy Bypass -File $Root\inner.ps1") | Out-Null
    Write-Output 'restarting into an administrator desktop'
    exit 3010
}

$End = (Get-Date).AddMinutes(12)
while ((Get-Date) -lt $End -and -not (Test-Path "$Root\out\done")) { Start-Sleep -Seconds 3 }
if (-not (Test-Path "$Root\out\done")) { Finish $false 'the tests did not finish in 12 minutes' }
# The counts come from nextest's own result lines; an exit code says nothing about how many ran.
$Passed = $true
foreach ($Part in @(@('active', $Active), @('ignored', $Ignored))) {
    $Said = Get-Content "$Root\out\$($Part[0]).txt"
    $Said | Where-Object { $_ -match '^\s*(Summary|FAIL|TMT)\b' } | ForEach-Object { Write-Output $_ }
    $Line = @($Said | Where-Object { $_ -match '^\s*Summary .*?(\d+) tests? run: (\d+) passed' })[-1]
    if (-not $Line -or $Line -notmatch '(\d+) tests? run: (\d+) passed' -or [int]$Matches[1] -lt $Part[1] -or $Matches[1] -ne $Matches[2]) {
        Write-Output "$($Part[0]): wanted $($Part[1]) tests run and all passed"
        $Passed = $false
    }
}
Finish $Passed
