# Run in a disposable checkout of the patched Forgejo pin, with native Go,
# a matching cgo C compiler, Git (including sh), and Git LFS on PATH.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Unit', 'SQLite')][string]$Suite,
    [Parameter(Mandatory)][string]$Source,
    [Parameter(Mandatory)][string]$Results,
    [string]$Forgejo
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$resultsDir = (New-Item -ItemType Directory -Force $Results).FullName
Push-Location -LiteralPath $Source
try {
    & git merge-base --is-ancestor 753f7edc775a97e66cd13d410404d5edc99b6b04 HEAD
    if ($LASTEXITCODE) { throw 'Expected the Forgejo 15.0.11 pin and its Windows build patches' }
    $env:TZ = 'UTC'
    $env:CGO_ENABLED = '1'
    $target = (& go env GOOS).Trim()
    if ($LASTEXITCODE -or $target -ne 'windows') { throw 'Native Windows Go target required' }
    $tags = 'sqlite sqlite_unlock_notify'
    $log = Join-Path $resultsDir "$Suite.jsonl"
    if (Test-Path $log) { throw "Choose a fresh result directory for $Suite" }
    if ($Suite -eq 'Unit') {
        # Keep upstream's entire package selection (including packages without tests).
        $all = @(& go list -f '{{.ImportPath}} {{if or .TestGoFiles .XTestGoFiles}}tests{{end}}' ./...)
        if ($LASTEXITCODE) { throw 'go list failed' }
        $packages = @()
        $withTests = @()
        foreach ($entry in $all) {
            $name, $kind = $entry.Trim() -split ' ', 2
            if ($name -match '^forgejo\.org/models/(gitea_migrations|forgejo_migrations_legacy|forgejo_migrations)(/|$)' -or
                $name -in @('forgejo.org/tests', 'forgejo.org/tests/integration', 'forgejo.org/tests/integration/migration-test', 'forgejo.org/tests/e2e')) {
                continue
            }
            $packages += $name
            if ($kind -eq 'tests') { $withTests += $name }
        }
        $expected = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'upstream-unit-packages.txt')
        $delta = @(Compare-Object $expected $withTests)
        if ($delta.Count) {
            $delta | Out-File (Join-Path $resultsDir 'Unit-package-differences.txt')
            throw 'Test package inventory differs from the cross-compiled inventory'
        }
        & go test -p 8 -count=1 -json -tags $tags @packages | Out-File -Encoding utf8 $log
    } else {
        if (-not $Forgejo) { throw 'Supply -Forgejo with the pinned patched forgejo.exe' }
        $app = (Get-Item -LiteralPath $Forgejo).FullName
        $version = & $app --version
        if ($LASTEXITCODE -or "$version" -notmatch 'Forgejo version 15\.0\.11(?:[+ -]|$)') {
            throw 'SQLite requires the matching Forgejo 15.0.11 binary'
        }
        # InitTest calls os.Stat("gitea"); native Go subprocesses resolve gitea.exe.
        foreach ($name in @('gitea', 'gitea.exe')) {
            if (Test-Path -LiteralPath $name) { throw "Use a fresh checkout without $name" }
        }
        Copy-Item -LiteralPath $app -Destination gitea.exe
        Copy-Item -LiteralPath $app -Destination gitea
        $ini = 'tests/sqlite.ini'
        if (Test-Path $ini) { throw 'Use a fresh checkout for the SQLite suite' }
        $template = [IO.File]::ReadAllText((Resolve-Path tests/sqlite.ini.tmpl))
        $config = $template.Replace('{{REPO_TEST_DIR}}', '').Replace('{{TEST_LOGGER}}', 'test,file').Replace('{{TEST_TYPE}}', 'integration')
        [IO.File]::WriteAllText((Join-Path $PWD $ini), $config)
        $env:GITEA_ROOT = $PWD.Path
        $env:GITEA_CONF = $ini
        $binary = Join-Path $resultsDir 'integration.test.exe'
        & go test -p 8 -c -tags $tags -o $binary forgejo.org/tests/integration
        if ($LASTEXITCODE) { throw 'SQLite integration test build failed' }
        & go tool test2json -t -p forgejo.org/tests/integration $binary -test.v=test2json -test.timeout=90m |
            Out-File -Encoding utf8 $log
    }
    if ($LASTEXITCODE) { throw "$Suite failed; keep $log and the build diagnostics for triage" }
    if (-not (Select-String -Quiet -LiteralPath $log -Pattern '"Action":"pass".*"Test":')) {
        throw "$Suite produced no passing test events"
    }
} finally {
    Pop-Location
}
