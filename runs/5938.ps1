# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd
# Run the desktop automation suite under the Windows host store-lock policy.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '5938' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web/policy.json')
    Set-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'npm.log'
        $report = Join-Path $evidence 'files.json'
        Invoke-Logged 'files.log' npx.cmd @('vitest', 'run', 'src/automations.test.ts',
            '--maxWorkers=2', '--reporter=default', '--reporter=json', "--outputFile.json=$report")
        $files = @((Get-Content -LiteralPath $report -Raw -Encoding utf8 | ConvertFrom-Json).testResults)
        if ($files.Count -ne 1 -or $files[0].name -notmatch '[/\\]src[/\\]automations\.test\.ts$') {
            throw 'Expected exactly src/automations.test.ts in the report'
        }
        foreach ($name in @(
            'clears a model and an effort sent as null, and keeps those not sent (#1264)',
            'handles create, list, partial patch and trash delete on the local store (#36256, #24007, #23798, #36225)',
            'does not publish an automation when its sidecar cannot be saved (bug #5939)',
            'an automation whose ragon.toml cannot be read (bug #6145) lists it as invalid with the reason: broken syntax',
            'an automation whose ragon.toml cannot be read (bug #6145) lists it as invalid with the reason: a value that is not allowed',
            'an automation whose ragon.toml cannot be read (bug #6145) refuses to edit it and writes nothing',
            'an automation whose ragon.toml cannot be read (bug #6145) refuses to resume it and writes nothing',
            'an automation whose ragon.toml cannot be read (bug #6145) refuses to delete it and writes nothing',
            'where nothing runs a schedule (darwin) accepts a live scheduler after a short clock correction (bug #5811)',
            'where nothing runs a schedule (darwin) resumes none, still edits, pauses and deletes, and says so for a run',
            'where nothing runs a schedule (darwin) keeps showing the ones already saved, and says that they do not run',
            'where nothing runs a schedule (win32) accepts a live scheduler after a short clock correction (bug #5811)',
            'where nothing runs a schedule (win32) resumes none, still edits, pauses and deletes, and says so for a run',
            'where nothing runs a schedule (win32) keeps showing the ones already saved, and says that they do not run',
            'where nothing runs a schedule (freebsd) resumes none, still edits, pauses and deletes, and says so for a run',
            'where nothing runs a schedule (freebsd) keeps showing the ones already saved, and says that they do not run',
            'saves where the scheduler of `ragon web` ticks (darwin)',
            'saves where the scheduler of `ragon web` ticks (win32)',
            'saves and resumes on a Mac whose own scheduler ticks beside a stopped Web''s token (bug #6780)',
            'refuses a non-string optional field that the scheduler cannot read (bug #6781)',
            'refuses a heartbeat thread id that the scheduler rejects (bug #6781)',
            'keeps an automation whole when its second folder cannot be moved to the trash (bug #6782)',
            'says that a requirements file cannot be read where `ragon web` does not answer',
            'filters KNOWN_FILE_KEYS and FORBIDDEN_PERMISSION_KEYS from extra (including nested tables), restricts sidecar keys, and uses .lock (B2)',
            'enforces full RFC 5545 validation and preserves existing RRULE: prefix style on PATCH (B3)',
            'serializes POSIX .lock via fcntl.flock without requiring flock CLI and fails closed with zero writes when held (B2)',
            'where nothing runs a schedule (win32) uses the host lock even for a Windows scheduler scenario (bug #6995)',
            '#5938 Windows fallback refuses edits without the store lock'
        )) {
            $fullName = "desktop automations bridge $name"
            $matches = @($files[0].assertionResults | Where-Object { $_.fullName -ceq $fullName })
            if ($matches.Count -ne 1 -or $matches[0].status -cne 'passed') {
                throw "Not passed: $fullName"
            }
            Write-Output "Passed: $fullName"
        }
    } finally { Set-Location $work }
}
