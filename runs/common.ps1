# Fixture and receipt handling for Windows issue runs.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Capture native failures ourselves so diagnostics reach the evidence log.
$PSNativeCommandUseErrorActionPreference = $false

function Get-MissingRunTools([string]$ScriptPath) {
    $tools = @()
    foreach ($line in Get-Content -LiteralPath $ScriptPath) {
        if ($line -match '^\s*$') { continue }
        if ($line -notmatch '^\s*#') { break }
        $comment = $line -creplace '^\s*#', ''
        if ($comment -cmatch '(?:^|\s)tools=(\S+)') { $tools = $Matches[1] -split ',' }
    }
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    foreach ($tool in $tools) {
        if ($tool -ceq 'disposable-windows-vm') {
            # No program: the caller says that this Windows VM is thrown away after the run.
            if ($env:RUN_DISPOSABLE_WINDOWS -cne '1') { $tool }
        } elseif ($tool -ceq 'lan-ipv6') {
            # No program: an active network card has a preferred IPv6 address other than loopback.
            if (@(Get-Command -Name Get-NetAdapter, Get-NetIPAddress -ErrorAction SilentlyContinue).Count -lt 2) {
                $tool
                continue
            }
            $up = @(Get-NetAdapter -IncludeHidden -ErrorAction SilentlyContinue | Where-Object Status -eq Up |
                ForEach-Object { $_.ifIndex })
            $addresses = @(Get-NetIPAddress -AddressFamily IPv6 -AddressState Preferred -PolicyStore ActiveStore `
                -ErrorAction SilentlyContinue | Where-Object { $up -contains $_.InterfaceIndex -and $_.IPAddress -cne '::1' })
            if (!$addresses.Count) { $tool }
        } elseif ($tool -ceq 'non-utc-timezone') {
            # No program: local time differs from UTC at the fixed moment the #6334 test uses.
            if ([DateTimeOffset]::FromUnixTimeSeconds(1781527496).ToLocalTime().Offset -eq [TimeSpan]::Zero) { $tool }
        } elseif ($tool -cin @('pytest', 'python3.11')) {
            if (!(Get-Command -Name $python -CommandType Application -ErrorAction SilentlyContinue)) {
                $tool
                continue
            }
            $check = if ($tool -ceq 'pytest') { 'import pytest' } else { 'import sys; sys.exit(sys.version_info < (3, 11))' }
            & $python -c $check 2>&1 | Out-Null
            if ($LASTEXITCODE -ne 0) { $tool }
        } elseif (!(Get-Command -Name $tool -CommandType Application -ErrorAction SilentlyContinue)) {
            $tool
        }
    }
}

function Write-FixtureHandleEvidence([string]$Folder, [string]$Evidence) {
    Write-Host ('Fixture handle lookup: handle64.exe -nobanner "{0}"' -f $Folder)
    try {
        $handle = Get-Command -Name handle64.exe, handle.exe -CommandType Application -ErrorAction SilentlyContinue |
            Select-Object -First 1
        $agreed = Get-ItemPropertyValue -Path 'HKCU:\Software\Sysinternals\Handle' -Name EulaAccepted -ErrorAction SilentlyContinue
        if ($handle -and $agreed -eq 1) {
            Invoke-Logged 'fixture-handles.log' $handle.Source @('-nobanner', $Folder)
            Write-Host "Fixture handle output: $(Join-Path $Evidence 'fixture-handles.log')"
        }
    } catch {
        Write-Host "Fixture handle lookup failed: $_"
    }
}

function Invoke-IssueRun([string]$Issue, [string]$Receipt, [scriptblock]$Proof) {
    $fixture = $null
    $result = 'FAIL'
    $protocol = @{
        Lock = $null; Locked = $false; Journal = $null
        Key = 'HKCU:\Software\Classes\ragon'
    }
    try {
        if ($env:RUN_ISSUE -cne $Issue -or $env:RUN_PLATFORM -cne 'windows' -or
            $env:RUN_HEAD -cnotmatch '^[0-9a-f]{40}$') {
            throw 'Invalid run issue, platform or head'
        }
        if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64' -or
            [Environment]::OSVersion.Platform -ne 'Win32NT') {
            throw 'This proof requires Windows x64'
        }
        $missing = @(Get-MissingRunTools $MyInvocation.ScriptName)
        if ($missing.Count) {
            Write-Output ("TOOLS-MISSING " + ($missing -join ' '))
            exit 75
        }
        $source = (Resolve-Path -LiteralPath $env:RUN_REPO).Path
        $evidence = (New-Item -ItemType Directory -Force -Path $env:RUN_EVIDENCE).FullName
        $work = (Get-Location).ProviderPath
        $fixture = (New-Item -ItemType Directory -Path (Join-Path $work "fixture-$([guid]::NewGuid())")).FullName
        $env:TEMP = $fixture
        $env:TMP = $fixture
        $env:npm_config_cache = Join-Path $fixture 'npm-cache'
        $env:CI = '1'
        $env:GIT_TERMINAL_PROMPT = '0'
        $env:NO_COLOR = '1'
        & $Proof
        $result = 'PASS'
    } catch {
        Write-Host "Proof failed: $_"
    } finally {
        if ($protocol.Lock) {
            try {
                if ($protocol.Locked) { Restore-RunProtocol }
            } catch {
                $result = 'FAIL'
                Write-Host "Protocol restore failed: $_"
            } finally {
                if ($protocol.Locked) { $protocol.Lock.ReleaseMutex() }
                $protocol.Lock.Dispose()
            }
        }
        if ($fixture) {
            # A program that has just ended can hold its folder for some seconds more.
            for ($attempt = 1; Test-Path -LiteralPath $fixture; $attempt++) {
                try {
                    Remove-Item -LiteralPath $fixture -Recurse -Force
                } catch {
                    if ($attempt -lt 15) { Start-Sleep -Seconds 1; continue }
                    $result = 'FAIL'
                    Write-Host "Fixture cleanup failed: $_"
                    Write-FixtureHandleEvidence $fixture $evidence
                    break
                }
            }
        }
    }
    Write-Output ($Receipt -f $Issue, $result, $env:RUN_PLATFORM, $env:RUN_HEAD)
    exit [int]($result -ne 'PASS')
}

function Invoke-Logged([string]$Log, [string]$Command, [string[]]$Arguments) {
    $logPath = Join-Path $evidence $Log
    # A command that is not there fails here, not on the exit status of the call before it.
    [void](Get-Command -Name $Command -ErrorAction Stop)
    # Windows PowerShell 5.1 under 'Stop' ends a redirected native command at its first stderr line,
    # a mere warning too. The exit status alone says whether the command failed.
    $preference = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $Command @Arguments 2>&1 | ForEach-Object { "$_" } |
            Set-Content -Encoding utf8 -Path $logPath -ErrorAction Stop
    } finally {
        $ErrorActionPreference = $preference
    }
    if ($LASTEXITCODE -ne 0) {
        Get-Content -LiteralPath $logPath -Tail 30 | Out-Host
        throw "$Command exited $LASTEXITCODE (see $Log)"
    }
}

function Copy-RunSource([string[]]$Items) {
    $archive = Join-Path $fixture 'source.tar'
    $checkout = New-Item -ItemType Directory -Path (Join-Path $fixture 'source')
    Invoke-Logged 'fixture-pack.log' tar.exe (@('-cf', $archive, '-C', $source,
        '--exclude=node_modules', '--exclude=target', '--exclude=out', '--exclude=.vite',
        '--exclude=desktop/electron/resources') + $Items)
    Invoke-Logged 'fixture-unpack.log' tar.exe @('-xf', $archive, '-C', $checkout.FullName)
    Remove-Item -LiteralPath $archive
    $checkout.FullName
}

function Require-Kit {
    if (!$env:RUN_KIT) { throw 'RUN_KIT is required' }
    $kit = (Resolve-Path -LiteralPath $env:RUN_KIT).Path
    $manifest = Get-Content -LiteralPath (Join-Path $kit 'manifest.json') -Raw | ConvertFrom-Json
    if ($manifest.head -cne $env:RUN_HEAD -or $manifest.platform -cne $env:RUN_PLATFORM) {
        throw 'RUN_KIT manifest does not match RUN_HEAD and RUN_PLATFORM'
    }
    $kit
}

# The ragon.exe of a kit, unpacked into the fixture when the kit holds it packed.
function Get-KitLauncher([string]$kit) {
    $ragon = @('bin', 'App/resources', 'desktop/App/resources', 'desktop/resources', 'resources', '.') |
        ForEach-Object { Join-Path $kit "$_/ragon.exe" } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$ragon) {
        # A kit that was not installed holds the launcher packed, as a release does.
        $packed = Join-Path $kit 'ragon-x86_64-pc-windows-msvc.gz'
        if (!(Test-Path -LiteralPath $packed -PathType Leaf)) { throw 'No ragon.exe in RUN_KIT' }
        $ragon = Join-Path (New-Item -ItemType Directory -Path (Join-Path $fixture 'bin')).FullName 'ragon.exe'
        $from = [IO.Compression.GZipStream]::new([IO.File]::OpenRead($packed), [IO.Compression.CompressionMode]::Decompress)
        $to = [IO.File]::Create($ragon)
        try { $from.CopyTo($to) } finally { $to.Dispose(); $from.Dispose() }
    }
    $ragon
}

function Restore-RunProtocol {
    # The committed restore record survives removal of a killed run's work folder.
    $restore = Join-Path $protocol.Journal 'restore.reg'
    $absent = Join-Path $protocol.Journal 'absent'
    $written = Join-Path $protocol.Journal 'command'
    $commandKey = Join-Path $protocol.Key 'shell\open\command'
    if ((Test-Path -LiteralPath $written -PathType Leaf) -and
        ((Test-Path -LiteralPath $restore) -or (Test-Path -LiteralPath $absent)) -and
        (Test-Path -LiteralPath $commandKey)) {
        $expected = [IO.File]::ReadAllText($written)
        $current = (Get-Item -LiteralPath $commandKey).GetValue('', $null)
        if ($expected -and $current -ieq $expected) {
            Remove-Item -LiteralPath $protocol.Key -Recurse -Force
            if (Test-Path -LiteralPath $restore) {
                & reg.exe import $restore | Out-Host
                if ($LASTEXITCODE -ne 0) { throw 'Could not restore the ragon URL registration' }
            }
        }
    }
    if (Test-Path -LiteralPath $protocol.Journal) {
        Remove-Item -LiteralPath $protocol.Journal -Recurse -Force
    }
}

function Open-RunProtocol {
    # The mutex and journal are per Windows user. The app writes to that user's
    # class registry even when launched with a disposable HOME and AppData.
    $protocol.Journal = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Ragon-issue-run-protocol'
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    $protocol.Lock = [Threading.Mutex]::new($false, "Global\RagonIssueRunProtocol-$sid")
    try {
        $locked = $protocol.Lock.WaitOne(0)
    } catch [Threading.AbandonedMutexException] {
        $locked = $true
    }
    if (!$locked) { throw 'Another packaged proof is using the ragon URL registration' }
    $protocol.Locked = $true
    Restore-RunProtocol
}

function Use-PackagedApp {
    $kit = Require-Kit
    $app = $null
    foreach ($folder in @('App', 'desktop/App', 'desktop', '.')) {
        $appDir = Join-Path $kit $folder
        $candidate = Join-Path $appDir 'Ragon.exe'
        $launcher = Join-Path $appDir 'resources/ragon.exe'
        if ((Test-Path -LiteralPath $candidate -PathType Leaf) -and
            (Test-Path -LiteralPath $launcher -PathType Leaf)) {
            $app = $candidate
            break
        }
    }
    if (!$app) { throw 'Required packaged Ragon app and bundled launcher are missing from the kit' }
    [void](New-Item -ItemType Directory -Path $protocol.Journal)
    if (Test-Path -LiteralPath 'HKCU:\Software\Classes\ragon') {
        $draft = Join-Path $protocol.Journal 'draft.reg'
        & reg.exe export 'HKCU\Software\Classes\ragon' $draft /y | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'Could not save the ragon URL registration' }
        Rename-Item -LiteralPath $draft -NewName 'restore.reg'
    } else {
        [void](New-Item -ItemType File -Path (Join-Path $protocol.Journal 'absent'))
    }
    # Electron's Windows registration uses the quoted executable followed by "%1".
    # Commit the command before the app can start. Older journals have no ownership claim.
    [IO.File]::WriteAllText((Join-Path $protocol.Journal 'command'), ('"{0}" "%1"' -f $app))
    $env:RAGON_GATE_APP = $app
    $env:RAGON_REAL_BIN = $launcher
    $env:RAGON_REAL_E2E = '1'
    $env:RAGON_REQUIRE_REAL = '1'
    Remove-Item Env:RAGON_E2E_APP_ARGS, Env:RAGON_E2E_ELECTRON -ErrorAction SilentlyContinue
}

function Install-Js([string]$Log) {
    Invoke-Logged $Log npm.cmd @('ci', '--no-audit', '--no-fund', '--ignore-scripts')
}

function Assert-TestCount([string]$Report, [int]$Passed, [switch]$Playwright, [string]$Selection) {
    $summary = Get-Content -LiteralPath (Join-Path $evidence $Report) -Raw | ConvertFrom-Json
    if ($Playwright) {
        $stats = $summary.stats
        if ($stats.expected -ne $Passed -or $stats.unexpected -or $stats.flaky -or $stats.skipped) {
            throw "Expected $Passed passing Playwright tests without skips in $Report"
        }
        return
    }
    $tests = @($summary.testResults | ForEach-Object { $_.assertionResults })
    $selected = @($tests | Where-Object { !$Selection -or $_.fullName -cmatch $Selection })
    $pending = $tests.Count - $selected.Count
    if (!$summary.success -or $selected.Count -ne $Passed -or @($selected | Where-Object status -cne 'passed').Count -or
        $summary.numPassedTests -ne $Passed -or $summary.numFailedTests -or $summary.numTodoTests -or
        $summary.numPendingTests -ne $pending -or $summary.numTotalTests -ne ($Passed + $pending)) {
        throw "Expected $Passed passing Vitest tests with no skipped selections in $Report"
    }
}

# Run the named pytest cases in the copied source and require this many passes, no other outcome.
function Invoke-RunPytest([string]$Log, [int]$Passed, [string[]]$Tests) {
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    $report = Join-Path $evidence "$Log.xml"
    Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
    $env:PYTHONDONTWRITEBYTECODE = '1'
    Invoke-Logged "$Log.log" $python (@('-m', 'pytest', '-q', '-p', 'no:cacheprovider',
        '--basetemp', (Join-Path $fixture 'pytest'), '--junitxml', $report) + $Tests)
    [xml]$xml = Get-Content -LiteralPath $report -Raw
    $cases = @($xml.SelectNodes('//testcase'))
    $other = @($xml.SelectNodes('//testcase[skipped or failure or error]'))
    if ($cases.Count -ne $Passed -or $other.Count) {
        throw "Expected $Passed passed cases, found $($cases.Count) with $($other.Count) not passed (see $Log.log)"
    }
}

function Assert-CargoPass([string]$Log, [string]$TestName) {
    $logPath = Join-Path $evidence $Log
    if (!(Select-String -Quiet -Pattern "^test $([regex]::Escape($TestName)) \.\.\. ok$" -LiteralPath $logPath) -or
        !(Select-String -Quiet -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out' -LiteralPath $logPath)) {
        throw "Expected exactly one Cargo pass for $TestName in $Log"
    }
}

function Invoke-PackagedSpec([string]$Spec, [string]$Report, [int]$Passed) {
    $env:PLAYWRIGHT_JSON_OUTPUT_FILE = Join-Path $evidence $Report
    Invoke-Logged "$Report.log" npm.cmd @('run', 'e2e', '--', $Spec, '--workers=1', '--retries=0',
        '--reporter=json', "--output=$fixture/playwright")
    Assert-TestCount $Report $Passed -Playwright
}

function Write-PackagedApprovalFixture {
    # Release builds disable the Node inspector. Connect to the packaged renderer over CDP.
    @'
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect } from "@playwright/test";
import { closeDriven, launchInHome, welcomed } from "./debug-port";
import { projectFolders, writeStandIn } from "./stand-in";

export async function openApproval(prompt: string) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "approval-"));
  const { fetcher, website } = projectFolders(home);
  const ask = path.join(home, ".ragon", "ask");
  let app: Awaited<ReturnType<typeof launchInHome>> | undefined;
  try {
    for (const dir of [fetcher, website, ask]) fs.mkdirSync(dir, { recursive: true });
    welcomed(home);
    const server = writeStandIn(home, ask);
    app = await launchInHome(process.env.RAGON_GATE_APP!, {
      RAGON_BIN: server, RAGON_ADMIN: server, RAGON_HIDDEN: "1",
    }, home, 60_000, ["--work", "--cwd", fetcher]);
    const composer = app.page.getByRole("textbox", { name: "Message", exact: true });
    await expect(composer).toBeVisible();
    await composer.fill(prompt);
    await app.page.getByRole("button", { name: "Send", exact: true }).click();
    return { ...app, close: () => closeDriven(app!) };
  } catch (error) {
    if (app) await closeDriven(app);
    else fs.rmSync(home, { recursive: true, force: true });
    throw error;
  }
}
'@ | Set-Content -Encoding utf8 -Path 'e2e/issue-packaged-approval.ts'
}
