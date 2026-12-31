# Shared fixture for the code index proofs, sourced after common.bash and start_run.
# The staged source is read-only, so the crate is built in a copy. CARGO_TARGET_DIR is cargo's own.
prepare_index() {
    copy_source ragon-code-rs ragon-rs tests/fixtures/code_index || return 1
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

# prepare_indexers: the pinned scip and rust-analyzer in the fixture, for a test that runs the real tools.
prepare_indexers() {
    local pins=$RUN_REPO/dreamference/cli/code_index_pins/code-index.sha256 arch pin url toolchain
    case "$(uname -m)" in
        aarch64) arch=arm64 ;;
        x86_64) arch=amd64 pins=${pins%.sha256}-x86_64.sha256 ;;
        *) return 1 ;;
    esac
    read -r pin _ _ url _ < <(grep -F "/scip-linux-$arch.tar.gz" "$pins") || return 1
    mkdir "$fixture/tools" "$fixture/rustup" || return 1
    curl -fsSL -o "$fixture/scip.tar.gz" "$url" || return 1
    printf '%s  %s\n' "$pin" "$fixture/scip.tar.gz" | sha256sum -c - || return 1
    tar -xzf "$fixture/scip.tar.gz" -C "$fixture/tools" scip || return 1
    # The box's own cargo is found before RUSTUP_HOME names the fixture's toolchain.
    toolchain=$(dirname "$(rustup which cargo)") || return 1
    export RUSTUP_HOME="$fixture/rustup" RAGON_CODE_TOOLS_DIR="$fixture/tools"
    rustup toolchain install 1.95.0 --profile minimal --component rust-analyzer --no-self-update || return 1
    export PATH="$toolchain:$PATH" RAGON_REQUIRE_INDEXERS=1
}
