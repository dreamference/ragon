#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo,python3.11
# covers: a pairing key whose .pub file is gone gets it back from the private key, in Python and in the launcher; the
# private key, which every paired node trusts, is never replaced; callers at once and a cut write get the whole one key.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6117 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
command -v ssh-keygen >/dev/null
select_run_python
if ! "$RUN_PYTHON" -c 'import pytest, requests, yaml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    prepare_run_python
fi
cd "$RUN_REPO"
run_pytest 10 \
    tests/test_node_pairing.py::test_a_public_key_file_that_holds_part_of_a_key_is_made_whole \
    tests/test_node_pairing.py::test_a_public_key_file_whose_write_was_cut_is_made_whole \
    tests/test_node_pairing.py::test_two_callers_at_once_get_the_one_key \
    tests/test_node_pairing.py::test_ensure_key_rebuilds_missing_pub_from_private_key \
    tests/test_node_pairing.py::test_a_private_key_that_ssh_keygen_cannot_read_is_kept_and_reported \
    tests/test_node_pairing.py::test_a_failing_ssh_keygen_is_reported_when_there_is_no_key

export_codex || exit 1
# The export must hold the code of this head.
cmp "$RUN_REPO/ragon-rs/src/node_pairing.rs" "$fixture/src/codex-rs/ragon/src/node_pairing.rs"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-6}"
cd "$fixture/src/codex-rs"
for test in ensure_key_rebuilds_missing_pub_without_replacing_private_key \
    callers_at_once_get_the_one_key_and_never_a_cut_public_file \
    a_public_key_file_cut_before_its_first_byte_is_made_whole \
    a_public_key_file_with_part_of_a_key_is_made_whole \
    no_private_key_is_made_beside_a_public_file_that_cannot_be_removed; do
    name=node_pairing::tests::$test
    cargo test --release -p ragon-launcher --lib -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/cargo-$test.log"
    expect_cargo_pass "$RUN_EVIDENCE/cargo-$test.log" "$name"
done
finish_run
