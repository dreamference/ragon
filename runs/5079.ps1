# est_minutes=8 needs=none platform=windows scope=platform-specific kit=none
# covers: The holder tests of the desktop app remove their restricted temporary folder on Windows, and the test run ends by itself.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5079' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop/electron', 'desktop/shared', 'desktop/ui/src', 'ragon-rs')
    if (!(Get-Command npm.cmd -ErrorAction SilentlyContinue)) {
        # A clean Windows has no Node.
        $node = 'node-v26.14.0-win-x64'
        $zip = Join-Path $fixture 'node.zip'
        Invoke-Logged 'node-fetch.log' curl.exe @('-fsSL', '--retry', '3', '--max-time', '300', '-o', $zip, "https://nodejs.org/dist/v26.14.0/$node.zip")
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash -ine '3a86e25cddbf8d669289f91130c59ba6b0d4a0f4726a5a1d85f26ea50806920c') { throw 'The Node archive is not the pinned one' }
        Expand-Archive -LiteralPath $zip -DestinationPath $fixture
        $env:PATH = "$(Join-Path $fixture $node);$env:PATH"
    }
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        # The test keeps the builder there past its own end, so one run shows the fault: twice alone, then all tests of the holder,
        # one of which keeps it past the cleanup's wait; then that wait with processes of its own.
        $one = 'is built in a folder that nobody else has rights in'
        $suite = 'the holder built ahead'
        $removal = 'the removal of a folder that processes of a test hold'
        foreach ($run in @(1..2 | ForEach-Object { , @("folder-$_", $one, 1) }) + , @('holder', $suite, 14) + , @('removal', $removal, 2)) {
            $name, $selection, $count = $run
            $clock = [Diagnostics.Stopwatch]::StartNew()
            # Returns only once the test run has ended: one that stays open is ended, and failed, by the runner's limit.
            Invoke-Logged "$name.log" npm.cmd @('test', '--', 'src/timed.test.ts', '-t', $selection, '--reporter=json', "--outputFile=$(Join-Path $evidence "$name.json")")
            Assert-TestCount "$name.json" $count -Selection $selection
            Write-Host "${name}: $count passed, ended after $([int]$clock.Elapsed.TotalSeconds) s"
        }
        $left = @(Get-ChildItem -LiteralPath $fixture -Directory -Filter 'ragon-shared-temp-*')
        if ($left.Count) { throw "Left behind: $($left.Name -join ', ')" }
    } finally {
        Pop-Location
    }
}
