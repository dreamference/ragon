# The checks of package #4942, one function for each of its issues. Sourced after common.bash by runs/4942.sh and by the
# scripts of the issues. A check that found no test, or whose test was skipped, has shown nothing and fails.
failed=0

not_shown() {
    printf 'not shown: %s\n' "$*" >&2
    failed=1
}

# In a copy: the source of a run is read-only. With `codex`, the patched Codex tree is in $fixture/src as well.
prepare_checks() {
    export RAGON_BIN='' RAGON_REQUIRE_BUILT=1 RAGON_RELEASE_GATE=1 CARGO_INCREMENTAL=0
    unset DREAMFERENCE_VLLM_HOST
    if [[ ${1:-} == codex ]]; then
        export_codex || return 1
    else
        copy_source . || return 1
    fi
    # The two crates and those they take by path, without the folder above them: its manifest needs the Codex workspace.
    mkdir "$fixture/crates" || return 1
    (cd "$fixture/source/ragon-rs" && cp -R supervisor airgapped safegit node-package log telemetry-store vectors "$fixture/crates/") || return 1
    cd "$fixture/source" || return 1
}

# RUN_RAGON names a built ragon where a person starts the script; the planner gives a kit.
prepare_ragon() {
    local ragon=${RUN_RAGON:-} app
    if [[ -z $ragon && $RUN_PLATFORM == mac ]]; then
        app=$(mac_app 2> /dev/null) && app=$(dirname "$(dirname "$app")")/Resources/ragon
        for ragon in "${RUN_KIT:-}/bin/ragon" "${RUN_KIT:-}/ragon" "$app"; do
            [[ -f $ragon && -x $ragon ]] && break
        done
    elif [[ -z $ragon ]]; then
        ragon=$(RUN_KIT=${RUN_KIT:-/nonexistent} && linux_launcher) || return 1
    fi
    if [[ ! -f $ragon || ! -x $ragon ]]; then
        printf '%s\n' 'No built ragon: the script needs RUN_KIT or RUN_RAGON' >&2
        return 1
    fi
    RAGON_BIN=$ragon
    prepare_run_python > /dev/null
}

rust() { # crate, test, [--ignored]
    local log=$RUN_EVIDENCE/$1-$2.log
    CARGO_TARGET_DIR=$fixture/target cargo test --manifest-path "$fixture/crates/$1/Cargo.toml" --lib "$2" -- ${3:-} \
        > "$log" 2>&1 && grep -Eq "^test (.*::)?$2 \.\.\. ok$" "$log" && return
    tail -n 60 "$log"
    not_shown "$1 $2"
}

python_tests() { # name, file, test...
    local name=$1 file=$2 test
    local -a chosen
    shift 2
    for test in "$@"; do chosen+=("tests/$file::$test"); done
    run_pytest "$#" "${chosen[@]}" || not_shown "$name: $file"
    mv "$RUN_EVIDENCE/pytest.xml" "$RUN_EVIDENCE/$name.xml"
    mv "$RUN_EVIDENCE/pytest.log" "$RUN_EVIDENCE/$name.log"
}

# #4942: an open session stays open, and one that was sealed for a moment does not.
check_4942() {
    rust airgapped a_session_level_that_came_and_went_in_between_ends_open
    rust airgapped a_look_that_was_held_up_is_made_once_more
    [[ $RUN_PLATFORM != mac ]] || return 0
    rust airgapped a_disk_root_that_is_looked_at_during_a_change_leaves_open
    rust airgapped a_session_is_open_where_a_tmpfs_above_takes_no_file
    rust airgapped a_plain_folder_mounted_from_another_disk_is_no_root --ignored
}

# #1037: the stand-in for an old and a new Mac, and the real sandbox of this one. Needs `prepare_checks codex`.
check_1037() {
    python_tests terminal-rule test_codex_branded_builder.py \
        test_ragon_sandbox_starts_nothing_where_macos_cannot_guard_the_terminal
    [[ $RUN_PLATFORM == mac ]] || return 0
    python_tests terminal test_ragon_sandbox_terminal_mac.py \
        test_a_sandboxed_command_types_nothing_into_the_terminal_or_is_not_started
}

# #3561: the sockets of the login and NetBird's, and the seals of the login's runtime folder.
check_3561() {
    rust supervisor airgapped_off_allows_the_network_but_never_the_host_control_sockets
    [[ $RUN_PLATFORM != mac ]] || return 0
    rust airgapped the_logins_runtime_folder_counts_beside_the_one_the_environment_names
    rust airgapped a_login_folder_that_cannot_be_looked_at_is_never_open
    rust airgapped a_login_folder_that_came_and_went_in_between_ends_open
    rust airgapped a_session_without_a_login_is_open
    python_tests login-sockets test_sandbox_host_sockets.py \
        test_a_command_at_airgapped_on_reaches_no_login_manager_and_no_netbird
}

# #3563: the sockets of the Ragon home.
check_3563() {
    python_tests home-sockets test_sandbox_host_sockets.py \
        test_the_sockets_of_the_ragon_home_are_listed_where_their_owners_keep_them \
        'test_sandboxed_command_refuses_host_control_sockets_only_at_airgapped_on[False]' \
        'test_sandboxed_command_refuses_host_control_sockets_only_at_airgapped_on[True]'
}

# #3750: an offline tool server is alone, or it is not started.
check_3750() {
    local -a linux=()
    if [[ $RUN_PLATFORM != mac ]]; then
        linux=(
            test_an_offline_tool_server_is_refused_where_bwrap_gives_it_no_process_space
            test_an_offline_tool_server_is_refused_where_bwrap_never_answers
            test_an_offline_tool_server_does_not_run_where_only_the_check_was_confined
            test_an_offline_tool_server_starts_where_only_bwrap_is_on_the_path
            test_an_offline_tool_server_gets_its_variables_and_bwrap_gets_none_of_them
            test_an_offline_tool_server_sees_no_host_process_and_leaves_none_when_its_session_is_killed
        )
    fi
    # An empty list is "unbound" to the bash 3.2 of macOS.
    python_tests offline-server test_ragon_compat_offline.py ${linux[@]+"${linux[@]}"} \
        test_an_offline_tool_server_is_refused_where_there_is_no_bwrap
}

# #2575: a window hears once that the sandbox cannot start, and nothing where it can.
check_2575() {
    python_tests notice test_sandbox_notice_real_app_server.py \
        test_a_window_hears_once_that_bubblewrap_is_missing \
        test_a_window_hears_once_that_bubblewrap_is_refused \
        test_a_window_with_full_access_hears_nothing_of_the_sandbox \
        test_a_window_hears_nothing_where_the_sandbox_works
}

# #4120: the proxy test where the build folder is a link. Needs `prepare_checks codex`.
check_4120() {
    local log=$RUN_EVIDENCE/linked-helper.log
    local test=suite::managed_proxy::managed_proxy_mode_routes_through_bridge_and_blocks_direct_egress
    if ! (cd "$fixture/src" && patch -p1 --fuzz=0 -s \
        < "$fixture/source/codex-tests/patches/0030-tests-proxy-helper-behind-a-link.patch"); then
        not_shown 'the test patch does not apply'
        return
    fi
    mkdir "$fixture/real-target" && ln -s real-target "$fixture/linked-target" || return 1
    if (cd "$fixture/src/codex-rs" && CARGO_PROFILE_DEV_DEBUG=0 RUST_MIN_STACK=8388608 cargo test -p codex-linux-sandbox \
        --test all --target-dir "$fixture/linked-target" -- --exact "$test" --show-output) > "$log" 2>&1 &&
        expect_cargo_pass "$log" "$test" && ! grep -q '^skipping' "$log"; then
        return
    fi
    tail -n 60 "$log"
    not_shown "$test"
}
