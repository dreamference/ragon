# est_minutes=4 needs=none platform=windows scope=platform-specific kit=none tools=java.exe,tar.exe
# The fault is in how cmd.exe reads a line: only Windows runs the test that starts a real .cmd. A skipped test is no proof.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

foreach ($root in @($env:JAVA_HOME, "$env:ProgramFiles\Eclipse Adoptium", "$env:ProgramFiles\Microsoft",
        "$env:ProgramFiles\Java", "$env:ProgramFiles\BellSoft", "$env:ProgramFiles\Zulu",
        "$env:LOCALAPPDATA\Programs\Eclipse Adoptium", "$env:USERPROFILE\.jdks")) {
    if (!$root -or !(Test-Path -LiteralPath $root)) { continue }
    $dirs = if (Test-Path -LiteralPath (Join-Path $root 'release') -PathType Leaf) { @((Get-Item -LiteralPath $root)) }
        else { @(Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue) }
    $jdk21 = $dirs | Where-Object {
        $rel = Join-Path $_.FullName 'release'
        (Test-Path -LiteralPath (Join-Path $_.FullName 'bin\javac.exe') -PathType Leaf) -and
            (Test-Path -LiteralPath $rel -PathType Leaf) -and
            (Select-String -Quiet -Pattern '^JAVA_VERSION="21[."]' -LiteralPath $rel)
    } | Select-Object -First 1
    if ($jdk21) {
        $env:JAVA_HOME = $jdk21.FullName
        $env:PATH = "$(Join-Path $jdk21.FullName 'bin');$env:PATH"
        break
    }
}
if ($env:JAVA_HOME -and (Test-Path -LiteralPath (Join-Path $env:JAVA_HOME 'bin\java.exe') -PathType Leaf)) {
    $env:PATH = "$(Join-Path $env:JAVA_HOME 'bin');$env:PATH"
}

Invoke-IssueRun '5067' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ide/jetbrains', 'desktop/ui', 'ragon-rs/web/policy.json', 'website/src/languages.json')
    $jetbrains = Join-Path $checkout 'ide/jetbrains'
    Push-Location $jetbrains
    try {
        try {
            Invoke-Logged 'test.log' (Join-Path $jetbrains 'gradlew.bat') @(
                '--no-daemon', '--max-workers=2', ':core:test', '-x', ':core:germanMessagesTest',
                '--tests', '*.BatchStartTest')
        } catch {
            $logPath = Join-Path $evidence 'test.log'
            if ((Test-Path -LiteralPath $logPath -PathType Leaf) -and
                (Select-String -Quiet -Pattern 'Cannot find a Java installation|UnsupportedClassVersionError' -LiteralPath $logPath)) {
                Write-Output 'TOOLS-MISSING java.exe'
                exit 75
            }
            throw
        }
        $reports = @(Get-ChildItem -LiteralPath (Join-Path $jetbrains 'core/build/test-results/test') -Filter 'TEST-*BatchStartTest.xml' -File)
        $cases = @(foreach ($report in $reports) {
            foreach ($node in ([xml](Get-Content -LiteralPath $report.FullName -Raw)).SelectNodes('//testcase')) { $node }
        })
        $other = @(foreach ($report in $reports) {
            foreach ($node in ([xml](Get-Content -LiteralPath $report.FullName -Raw)).SelectNodes('//testcase[skipped or failure or error]')) { $node }
        })
        if ($cases.Count -ne 3 -or $other.Count) {
            throw "Expected three batch start tests to run and pass: ran=$($cases.Count) not_passed=$($other.Count)"
        }
    } finally {
        Pop-Location
    }
}
