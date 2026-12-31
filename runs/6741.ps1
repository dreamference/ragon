# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# The staging sweep tests expect what Windows does with a folder that has no lock file.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6741' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 3 @(
            'tests/test_node.py::test_receive_removes_the_staging_folder_of_a_dead_process',
            'tests/test_node.py::test_receive_keeps_the_folder_of_a_running_receive_of_the_old_layout',
            'tests/test_node.py::test_receive_goes_on_when_another_folders_lock_cannot_be_opened')
    } finally { Set-Location $work }
}
