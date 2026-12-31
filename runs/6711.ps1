# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar
# covers: #6711. Desk Undo recognises a local volume in a debug and in a release build, wherever the build's stack
# puts the answer of FileRemoteProtocolInfo, and takes a snapshot there.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6711' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/desk', 'ragon-rs/airgapped', 'ragon-rs/safegit')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    # Without debug information the debug build puts the answer off the boundary for every snapshot.
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $manifest = Join-Path $checkout 'ragon-rs/desk/Cargo.toml'
    foreach ($build in @('dev', 'release')) {
        foreach ($name in @(
                'undo::workspace::os::tests::a_local_volume_is_recognised_wherever_the_stack_puts_the_answer',
                'undo::windows_tests::undo_does_not_destroy_the_stream_of_a_folder_it_cannot_keep')) {
            $log = "$build-$($name -replace '^.*::').log"
            Invoke-Logged $log cargo.exe @('test', '--profile', $build, '--manifest-path', $manifest, '--lib',
                $name, '--', '--exact')
            Assert-CargoPass $log $name
        }
    }
}
