# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# Run the reported legacy-path cases under separate pytest worker roots.
$tempRoot = [IO.Path]::GetTempPath()
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
if (!$env:RUN_PYTHON) { $env:RUN_PYTHON = 'python' }

Invoke-IssueRun '4675' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $python = $env:RUN_PYTHON
    $longPaths = Get-ItemPropertyValue 'HKLM:\SYSTEM\CurrentControlSet\Control\FileSystem' 'LongPathsEnabled' -ErrorAction SilentlyContinue
    if ($longPaths -eq 1) { throw 'Use a Windows runner with legacy path limits' }
    # In the failing run the worker's root lay below 74 characters. Six more, and each of the three
    # unrepaired fixtures (grading, certificate, checkpoint) exceeds the limit, not the first two alone.
    $baseLength = 80
    $baseTemp = Join-Path $tempRoot ('r4675-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    if ($baseTemp.Length -gt $baseLength) { throw 'Use a Windows runner with a short local TEMP root' }
    $baseTemp = $baseTemp.PadRight($baseLength, 'x')
    New-Item -ItemType Directory -Path $baseTemp -ErrorAction Stop | Out-Null
    Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
    $report = Join-Path $evidence 'pytest.xml'
    try {
        Set-Location $env:RUN_REPO
        Invoke-Logged 'pytest-preflight.log' $python @('-c', 'import pytest, xdist')
        Invoke-Logged 'pytest.log' $python @('-m', 'pytest', '-q', '-n', '2',
            '--basetemp', $baseTemp, '--junitxml', $report, '-p', 'no:cacheprovider',
            'tests/test_swe_bench.py::test_grading_fixture_leaves_room_for_windows_report_paths',
            'tests/test_swe_bench.py::test_eval_with_remove_images_grades_in_chunks',
            'tests/test_swe_bench.py::test_eval_with_remove_images_grades_one_repository_at_a_time_and_removes_what_it_pulled',
            'tests/test_swe_bench.py::test_smoke_validates_the_fixed_set_runs_the_agent_and_records_the_pass',
            'tests/test_swe_bench.py::test_the_regrade_drops_test_files_in_a_series_of_its_own_and_leaves_the_plain_grading_alone',
            'tests/test_remote_public_web_certificate.py::test_a_long_valid_name_is_requested_by_san_only_and_issued',
            'tests/test_airgap_fetch_refusals.py::test_a_broken_checkpoint_leaves_the_vllm_container_online[airgapped-a part missing]',
            'tests/test_airgap_fetch_refusals.py::test_a_broken_checkpoint_leaves_the_vllm_container_online[airgapped-a part of the index missing]',
            'tests/test_airgap_fetch_refusals.py::test_a_broken_checkpoint_leaves_the_vllm_container_online[open-a part missing]',
            'tests/test_airgap_fetch_refusals.py::test_a_broken_checkpoint_leaves_the_vllm_container_online[open-a part of the index missing]')
        [xml]$xml = Get-Content -LiteralPath $report -Raw
        if (@($xml.SelectNodes('//testcase')).Count -ne 10 -or
            @($xml.SelectNodes('//testcase[skipped or failure or error]')).Count) {
            throw 'Expected all 10 selected tests to pass'
        }
    } finally {
        Set-Location $work
        Remove-Item -LiteralPath $baseTemp -Recurse -Force -ErrorAction Stop
    }
}
