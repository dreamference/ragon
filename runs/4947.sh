#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared
# The terminal commands of a built ragon (RUN_RAGON, or the one on PATH) against a loopback stand-in for the model.
# RUN_PYTHON: a Python with the test packages, else one is made here. RUN_EXPORT: the patched Codex tree the binary was
# built from; with it the Rust test of the helper's folder runs too.
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    rc=$?
    if [ -n "$fixture" ]; then rm -rf "$fixture" || rc=1; fi
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=4947 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
    case "$(uname -s)" in
        Linux) platform=linux ;;
        Darwin) platform=mac ;;
        *) exit 1 ;;
    esac
fi
ragon=${RUN_RAGON:-$(command -v ragon || true)}
if [ ! -x "$ragon" ]; then echo "no built ragon: set RUN_RAGON" >&2; exit 1; fi

fixture=$(mktemp -d)
python=${RUN_PYTHON:-}
if [ -z "$python" ]; then
    python3 -m venv "$fixture/venv"
    python=$fixture/venv/bin/python
    "$python" -m pip install --quiet -e "$repo[dev,sdk]" pytest Markdown
fi

# All are run whatever the first one says, and any failing fails this. A skipped test is no proof.
rc=0
part() {
    log=$fixture/part.log
    # A temp folder of its own: the shared one under /tmp may belong to another user.
    (cd "$repo" && PYTEST_DEBUG_TEMPROOT=$fixture RAGON_STAND_IN_BIN=$ragon RAGON_E2E_RAGON=$ragon RAGON_REQUIRE_BUILT=1 \
        "$python" -m pytest -q -rs -p no:cacheprovider "$@") > "$log" 2>&1 || rc=1
    tail -n 25 "$log"
    grep -Eq '^[0-9]+ passed' "$log" || rc=1
    if grep -Eq '[0-9]+ skipped' "$log"; then rc=1; fi
}
part tests/test_docker_image_checks.py
session=tests/test_ragon_session_with_stand_in.py
part "$session::test_a_start_through_a_link_uses_the_helper_beside_the_real_program" \
    "$session::test_the_help_of_the_compat_mode_names_the_commands_it_answers"
# These read Linux's paths and terminals.
if [ "$platform" != mac ]; then part tests/test_ragon_commands_built.py -k completion; fi

if [ -n "${RUN_EXPORT:-}" ]; then
    # In a copy without the build output: the test-only patch is not left in the tree the binary came from.
    mkdir "$fixture/export"
    (cd "$RUN_EXPORT" && tar --exclude=./codex-rs/target --exclude=.git -cf - .) | tar -xmf - -C "$fixture/export"
    (cd "$fixture/export" && patch -p1 --fuzz=0 -s \
        < "$repo/codex-tests/patches/0029-tests-code-mode-host-through-a-symlink.patch")
    (cd "$fixture/export/codex-rs" && cargo test -p codex-install-context --lib code_mode_host \
        --target-dir "$fixture/target") > "$fixture/rust.log" 2>&1 || rc=1
    tail -n 25 "$fixture/rust.log"
    grep -q 'code_mode_host_program_is_beside_the_executable_a_symlink_names ... ok' "$fixture/rust.log" || rc=1
else
    echo "not run: the Rust test of the helper's folder (set RUN_EXPORT)"
fi
[ "$rc" -eq 0 ]
