#!/usr/bin/env bash
# est_minutes=12
# The sandbox keeps host sockets, processes and calls out of reach (trackers #3561, #3563, #3750, #2575, #1037).
# RAGON_BIN names a built ragon (default: the one the builder installs); PYTHON a Python with the project's test extras.
set -u
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cd "$root" || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
python=${PYTHON:-$root/.venv/bin/python}
[ -x "$python" ] || python=python3
rc=0

# A copy of the two crates, those they take by path and the tables ../log reads, without the folder above
# them (its manifest needs the Codex workspace).
mkdir "$fixture/src" && cp -R ragon-rs/{supervisor,airgapped,safegit,node-package,log,vectors} "$fixture/src/" || exit 1

# A filter that matches no test succeeds and a skipped test proves nothing: each one must be seen to pass.
rust() { # crate, test
    CARGO_TARGET_DIR="$fixture/target" cargo test --manifest-path "$fixture/src/$1/Cargo.toml" "$2" >"$fixture/log" 2>&1 &&
        grep -q "$2 \.\.\. ok" "$fixture/log" && return
    tail -n 60 "$fixture/log"
    echo "not shown: $1 $2"
    rc=1
}
py() { # file, test
    "$python" -m pytest "tests/$1" -k "$2" -v -p no:cacheprovider >"$fixture/log" 2>&1 &&
        grep -q "::$2.* PASSED" "$fixture/log" && ! grep -q "::$2.* SKIPPED" "$fixture/log" && return
    tail -n 60 "$fixture/log"
    echo "not shown: $1 $2"
    rc=1
}

rust airgapped the_logins_runtime_folder_counts_beside_the_one_the_environment_names
rust supervisor airgapped_off_allows_the_network_but_never_the_host_control_sockets
py test_codex_branded_builder.py test_ragon_sandbox_leaves_the_terminal_rule_out_only_where_macos_lacks_the_name
if [ "$platform" = linux ]; then
    RAGON_BIN=${RAGON_BIN:-$("$python" -c 'from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B; print(B.executable_path())')}
    export RAGON_BIN RAGON_REQUIRE_BUILT=1 RAGON_RELEASE_GATE=1
    py test_sandbox_host_sockets.py test_sandboxed_command_refuses_host_control_sockets_only_at_airgapped_on
    py test_ragon_compat_offline.py test_an_offline_tool_server_is_refused_where_bwrap_gives_it_no_process_space
    py test_ragon_compat_offline.py test_an_offline_tool_server_sees_no_host_process_and_leaves_none_when_its_session_is_killed
    py test_sandbox_notice_real_app_server.py test_a_window_hears_once_that_bubblewrap_is_missing
    py test_sandbox_notice_real_app_server.py test_a_window_hears_once_that_bubblewrap_is_refused
fi
result=PASS
[ "$rc" = 0 ] || result=FAIL
printf 'RUN-RESULT issue=4942 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
