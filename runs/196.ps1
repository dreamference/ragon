# est_minutes=12 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar
# covers: Windows half of #196. The watchdog's kill and hang repairs, the record of its actions across a restart and
# the delivery of its alert, against a stand-in for the computer and for the Matrix service. The real service manager
# is the hosted Windows step that runs/197.sh reads. The hardware reset timer is not built and is not shown here.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '196' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs', 'contracts', 'dreamference')
    # The watchdog builds outside the Codex workspace.
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/watchdog/Cargo.toml'
    foreach ($name in @(
            'repair_tests::every_killed_or_hung_service_is_restarted_once_and_never_with_the_switch_off',
            'repair_tests::a_service_that_stays_dead_gets_one_restart_and_then_an_alert',
            'status_tests::a_failed_ladder_alerts_once_and_the_page_keeps_its_actions',
            'status_tests::a_test_alert_and_the_page_need_no_other_service',
            'alert_tests::a_real_exchange_needs_an_acknowledgement')) {
        $log = ($name -replace '^.*::', '') + '.log'
        Invoke-Logged $log cargo.exe @('test', '--manifest-path', $manifest, '--lib', $name, '--', '--exact')
        Assert-CargoPass $log $name
    }
}
