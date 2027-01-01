# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# Pytest creates the directory, link and junction stand-in within the run's temporary fixture.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '7173' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', 'ragon-rs', 'docs')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 1 @(
            'tests/test_misc_gaps_0911_pass9.py::test_windows_listing_skips_junctions_and_a_symlinked_directory')
    } finally { Set-Location $work }
}
