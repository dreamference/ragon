# Shared fixture for the code index proofs, sourced after common.bash and start_run.
# The staged source is read-only, so the crate is built in a copy. CARGO_TARGET_DIR is cargo's own.
prepare_index() {
    copy_source ragon-code-rs ragon-rs || return 1
    cd "$fixture/source/ragon-code-rs" || return 1
    export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
}

# prove_index TEST TARGET...: the one named test of the target ran and passed.
prove_index() {
    local name=$1
    shift
    cargo test --locked "$@" "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/${name//:/-}.log" || return 1
    expect_cargo_pass "$RUN_EVIDENCE/${name//:/-}.log" "$name"
}
