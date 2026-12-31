#!/usr/bin/env bash
# est_minutes=60
# Update rollback, containers and models (package #4924): #1566, #1957, #2020 to #2025, #4156, #4157, #4158,
# #4209, #4212.
# The tests of the committed head, in a copy of it. PARTS picks some: crates docker launcher; only all three
# together can say PASS.
# docker: one test against a real Docker, in a Docker of its own inside a container (privileged, about 3 GB of
# memory). It starts and removes only containers and volumes called ragon-4924-<random>; the images it pulls
# (docker:dind, ubuntu:24.04) stay. Without Docker this part fails and says so.
# Needs: Rust; for the launcher PYTHON with the repository's dev extras and CODEX, a checkout of the pinned
# Codex commit (default: the codex submodule). WORK keeps the build between runs; JOBS bounds it.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
pin=$(git ls-tree HEAD codex | awk '{ print $3 }')
codex=${CODEX:-$PWD/codex}
python=${PYTHON:-python3}
parts=${PARTS:-crates docker launcher}
temporary=
inner=0
result=FAIL
finish() {
    local status=$?
    if [ "$inner" = 1 ]; then
        {
            docker rm -f "$own-test" "$own-docker"
            docker volume rm "$own-data" "$own-run"
        } > /dev/null 2>&1
    fi
    [ -z "$temporary" ] || rm -rf "$temporary"
    [ "$status" = 0 ] || result=FAIL
    printf 'RUN-RESULT issue=4924 result=%s platform=%s head=%s needs=none\n' "$result" "$(uname -s)-$(uname -m)" "$head"
    [ "$result" = PASS ] || exit 1
}
trap finish EXIT
trap 'exit 1' INT TERM HUP
temporary=$(mktemp -d) || exit 1
own=ragon-4924-${temporary##*.}
work=${WORK:-$temporary/work}
tree=$work/tree
export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export CARGO_BUILD_JOBS=${JOBS:-8} PYTHONPATH=$tree
mkdir -p "$work/home/.local/bin" || exit 1
export HOME=$work/home
rm -rf "$tree" && mkdir "$tree" && git archive HEAD | tar -x -m -C "$tree" || exit 1
result=PASS

fail() {
    echo "FAIL $*"
    result=FAIL
}
# run LOG COMMAND...: the command succeeds; its output stays in LOG.
run() {
    local log=$work/$1.log code=0
    shift
    "$@" > "$log" 2>&1 || code=$?
    grep -E '^test result: ' "$log"
    [ "$code" = 0 ] && return
    fail "exit $code: $*"
    grep -E '^(test .*FAILED|error)' "$log" | head -n 40
    tail -n "${TAIL:-60}" "$log"
}
# green LOG ITEM NAME...: every named test ran and passed.
green() {
    local log=$work/$1.log item=$2 name missing=
    shift 2
    for name in "$@"; do
        grep -Eq "^test ([a-z0-9_]+::)*$name \.\.\. ok\$" "$log" || missing+=" $name"
    done
    if [ -z "$missing" ]; then echo "ok   $item: $# tests"; else fail "$item: not green:$missing"; fi
}
# The crate by itself: without the launcher's manifest above it, which only the exported workspace can read.
crate() { (cd "$work/crates/update-rollback" && cargo test --target-dir "$work/target-crate" "$@"); }
watchdog() { (cd "$work/crates/watchdog" && cargo test --target-dir "$work/target-crate" "$@"); }
# The launcher in the exported Codex workspace, without the web page and the programs beside it.
export_workspace() {
    (cd "$tree" && "$python" - "$work/export") <<'PY'
import sys

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PY
}
workspace() {
    (cd "$tree" && "$python" - "$work/export" "$work/target" "$@") <<'PY'
import os
import subprocess
import sys

from dreamference.runner.codex_branded_builder import RELEASE_PROFILE_OVERRIDES, CodexBrandedBuilder

export, target, *wanted = sys.argv[1:]
v8 = CodexBrandedBuilder.fetch_rusty_v8(export)
if not v8:
    sys.exit("no V8")
command = ["cargo", "test", "--release", "--target-dir", target, *wanted]
environment = {**os.environ, **v8, **RELEASE_PROFILE_OVERRIDES}
sys.exit(subprocess.run(command, cwd=f"{export}/codex-rs", env=environment, check=False).returncode)
PY
}

real=a_real_docker_gives_the_volume_back_after_an_interrupted_return
# A Docker with its own data and socket, and the test in a second container that has only those two.
real_docker() {
    local loader binary i
    loader=ld-musl-$(uname -m).so.1
    binary=$(crate --test units --no-run --message-format=json |
        sed -nE 's/.*"executable":"([^"]*\/units-[^"]*)".*/\1/p' | tail -n 1)
    [ -x "$binary" ] || { echo "the test program was not built"; return 1; }
    inner=1
    docker run -d --privileged --memory 3g --name "$own-docker" -v "$own-data:/var/lib/docker" \
        -v "$own-run:/var/run" -e DOCKER_TLS_CERTDIR= docker:dind || return
    for ((i = 0; i < 60; i++)); do
        docker exec "$own-docker" docker version > /dev/null 2>&1 && break
        sleep 1
    done
    # An image of what that container already has, so the inner Docker pulls nothing.
    docker exec -e LOADER="$loader" "$own-docker" sh -ec '
        mkdir /w; cd /w; cp /bin/busybox bb; cp "/lib/$LOADER" ld
        printf "%s\n" "FROM scratch" "COPY ld /lib/$LOADER" "COPY bb /bin/busybox" "COPY bb /bin/sh" \
            "VOLUME /state" "CMD [\"/bin/busybox\",\"sleep\",\"600\"]" > Dockerfile
        docker build -q -t t .; cp /usr/local/bin/docker /var/run/docker-cli' || return
    docker run --rm --memory 2g --name "$own-test" -v "$own-data:/var/lib/docker" -v "$own-run:/var/run" \
        -v "$binary:/t:ro" -e DOCKER_IMAGE=t ubuntu:24.04 sh -ec '
        cp /var/run/docker-cli /usr/bin/docker; exec /t --ignored --exact "$1"' sh "$real"
}

if [[ " $parts " == *" crates "* || " $parts " == *" docker "* ]]; then
    rm -rf "$work/crates" && cp -R "$tree/ragon-rs" "$work/crates" && rm "$work/crates/Cargo.toml" || exit 1
fi
rmdir "$tree/codex" 2> /dev/null
ln -sfn "$codex" "$tree/codex"
for part in $parts; do
    case $part in
    crates)
        run crate crate --no-fail-fast
        # The watchdog's test of the rollback is built on this crate and on its test support.
        run watchdog watchdog --no-fail-fast
        green watchdog "the watchdog and the rollback" \
            a_failed_update_is_undone_after_the_softer_steps_and_the_incident_survives
        green crate "#1566 a list that a user could have written" \
            a_list_of_containers_that_a_user_could_have_written_is_refused
        green crate "#1957 the preallocated file" \
            the_set_up_does_not_follow_a_link_at_the_name_of_the_preallocated_file \
            the_preallocated_part_is_never_the_file_of_somebody_else
        green crate "#2020 made and never started" \
            a_container_that_a_person_made_and_never_started_is_left_alone
        green crate "#2021 anonymous volumes" a_container_that_is_made_again_has_its_anonymous_volumes
        green crate "#2022 a stop after the list was written" \
            a_stop_by_the_memory_guard_wins_over_what_was_written_down \
            a_stop_by_a_person_wins_over_what_was_written_down a_stop_while_another_container_starts_is_kept
        green crate "#2023 one run at a time" an_update_waits_for_a_run_that_puts_containers_back
        green crate "#2024 a start counts for the policy" a_pending_start_counts_for_the_policy \
            a_start_counts_although_the_run_was_killed_after_it a_start_that_never_came_counts_for_nothing
        green crate "#2025 an interrupted return" the_undo_makes_a_container_whose_return_was_interrupted \
            the_undo_keeps_a_missing_container_on_the_list_until_it_is_made \
            the_undo_keeps_a_container_on_the_list_until_it_has_started \
            the_undo_gives_a_container_up_in_the_next_boot
        green crate "#4156 no version without its containers" \
            a_rollback_whose_containers_cannot_be_written_down_does_not_end_on_its_target \
            an_interrupted_rollback_does_not_end_on_a_version_without_its_containers
        green crate "#4157 the revision of a model" the_revision_of_a_model_is_read_only_in_its_cache \
            a_repository_requires_the_configured_cache_mount
        green crate "#4158 a model that is not there" \
            a_model_that_is_not_there_refuses_before_the_version_is_left
        green crate "#4209 what stays down is on the disk" \
            what_stays_down_is_on_the_disk_before_the_version_is_back
        green crate "#4212 what a cut-off run stopped" the_undo_starts_again_what_a_cut_off_run_stopped \
            the_next_version_starts_again_what_a_cut_off_run_stopped \
            the_undo_keeps_its_list_until_what_it_stopped_runs_again \
            the_undo_starts_nothing_again_that_a_person_stopped
        ;;
    docker)
        if ! docker version > /dev/null 2>&1; then
            fail "#2025 with a real Docker: this machine has no Docker that answers; run PARTS=docker on one"
            continue
        fi
        run docker real_docker
        green docker "#2025 with a real Docker" "$real"
        ;;
    launcher)
        if [ "$(git -C "$codex" rev-parse HEAD)" != "$pin" ] || ! export_workspace; then
            fail "no exported workspace; CODEX must be at $pin"
            continue
        fi
        run launcher workspace -p ragon-launcher --lib -- \
            on_a_real_machine_both_refuse_with_one_line_and_change_nothing
        green launcher "#1566 update and rollback still refuse on a real machine" \
            on_a_real_machine_both_refuse_with_one_line_and_change_nothing
        ;;
    whole-launcher) # not in the list above: every test of the launcher, in the workspace of the part before
        run whole-launcher workspace -p ragon-launcher --tests --no-fail-fast
        ;;
    *) fail "no part is called $part" ;;
    esac
done
for part in crates docker launcher; do
    [[ " $parts " == *" $part "* ]] || fail "the part $part did not run; the others are above"
done

[ "$result" = PASS ]
