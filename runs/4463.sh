#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,mac,spark scope=shared kit=none
# Proof for #4463 on three stand-in nodes: the nightly backup reaches one other node, the first
# node goes away, nothing takes over by itself, and one command restores the forge there.
# Also check that backups and restores refuse a database whose Git data is missing,
# that a repository still being migrated, which has none yet, blocks neither, that a dump which would
# not restore replaces no older set, and that a move without a set ships nothing and unfreezes pushes.
# RUN_PYTHON names a Python that has pytest; without it the checkout's own .venv is used.
set -u
export PYTHONDONTWRITEBYTECODE=1

root=$(cd "$(dirname "$0")/.." && pwd -P) || exit 1
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null)}
head=${head:-unknown}
case "$(uname -s)" in
    Darwin) platform=mac ;;
    *) platform=linux ;;
esac
platform=${RUN_PLATFORM:-$platform}
python=${RUN_PYTHON:-}
if [ -z "$python" ]; then
    python=python3
    [ -x "$root/.venv/bin/python" ] && python="$root/.venv/bin/python"
fi

result=FAIL
status=1
work=$(mktemp -d) || exit 1
trap 'rm -rf -- "$work"' EXIT
mkdir "$work/home"
# Exercise the three nodes and the backup, restore and move refusals.
if (cd "$root" && HOME="$work/home" PYTHONPATH="$root" "$python" -B -m pytest -q \
    -p no:cacheprovider --basetemp "$work/nodes" \
    "tests/test_forge_three_nodes.py::test_the_backup_of_the_first_node_is_restored_on_the_node_that_holds_it" \
    tests/test_forge_backup.py::test_restore_refuses_database_repositories_missing_from_the_dump \
    tests/test_forge_backup.py::test_backup_and_restore_take_readable_history_with_format_errors \
    tests/test_forge_backup.py::test_a_backup_takes_a_shallow_repository \
    tests/test_forge_backup.py::test_restore_refuses_unreadable_repository_objects \
    tests/test_forge_backup.py::test_backup_keeps_the_previous_set_when_a_repository_is_added_after_the_ref_scan \
    tests/test_forge_backup.py::test_a_repository_still_being_migrated_blocks_neither_backup_nor_restore \
    tests/test_forge_backup.py::test_backup_keeps_the_previous_set_when_the_dump_would_not_restore \
    tests/test_forge_backup.py::test_backup_keeps_the_previous_set_when_objects_are_unreadable \
    tests/test_forge_backup.py::test_a_backup_takes_every_dump_a_restore_takes \
    tests/test_forge_backup.py::test_a_backup_recovers_packed_objects_without_the_alternate_source \
    tests/test_forge_backup.py::test_a_refused_backup_in_the_second_of_the_last_one_leaves_that_one \
    tests/test_forge_move.py::test_a_hand_over_whose_set_is_refused_ships_nothing_and_unfreezes \
    tests/test_forge_move.py::test_a_move_whose_set_is_refused_sends_nothing_and_unfreezes) \
    >"$work/log" 2>&1 && grep -q '^50 passed' "$work/log"; then
    result=PASS
    status=0
fi
tail -n 30 "$work/log"

printf 'RUN-RESULT issue=4463 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
