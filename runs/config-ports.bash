# Shared fixture for the configuration-save and configured-port proofs, sourced after common.bash and start_run.
# prove_config EXPECTED TEST...: the named tests in a writable copy, with a home of their own and no setting of the box.
prove_config() {
    prepare_run_python || return 1
    copy_source . || return 1
    mkdir "$fixture/home" || return 1
    export HOME="$fixture/home"
    unset DREAMFERENCE_CONFIG_PATH DREAMFERENCE_VLLM_HOST DREAMFERENCE_MODEL \
        DREAMFERENCE_DIFFUSION_MODEL DREAMFERENCE_DRAFT_MODEL DREAMFERENCE_SPECULATIVE_TOKENS \
        DREAMFERENCE_AGENT DREAMFERENCE_RUNNER HF_TOKEN DREAMFERENCE_HF_TOKEN \
        DREAMFERENCE_SERVER_ENGINE DREAMFERENCE_USE_TENSORIZER DREAMFERENCE_RAGON_GMAIL \
        DREAMFERENCE_RAGON_COMPACTION_LEDGER DREAMFERENCE_RAGON_AIRGAPPED RAGON_LOG \
        DREAMFERENCE_RAGON_PROMPT DREAMFERENCE_RAGON_REFINE DREAMFERENCE_RAGON_REFINE_VERSION
    cd "$fixture/source" || return 1
    run_pytest "$@"
}
