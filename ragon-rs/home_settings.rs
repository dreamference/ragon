// The settings in the agent's own `config.toml` (`$CODEX_HOME`, else `~/.ragon`) that Ragon reads and Codex
// does not know. Codex's start warning about ignored settings leaves them out (codex-patches/0068, which
// includes this list). A setting that Ragon reads only from `~/.config/dreamference/config.toml` does not
// belong here: in the agent's file it is ignored, and the warning is right (tracker #2009).
[
    "automations",
    "features.approve_for_me",
    "features.automations_wave2",
    "features.bridge_browser",
    "features.browser_airgap_layers",
    "features.browser_attach_windows",
    "features.browser_composer",
    "features.browser_firefox",
    "features.browser_idle_close",
    "features.browser_summaries",
    "features.browser_user_rules",
    "features.chat_heartbeats",
    "features.desk_office",
    "features.desk_work",
    "features.desktop_file_edit",
    "features.desktop_languages",
    "features.desktop_mcp_signin",
    "features.desktop_review_settings",
    "features.desktop_update_notice",
    "features.ide_dev_containers",
    "features.ide_native_diffs",
    "features.ide_version_check",
    "features.jetbrains_plugin",
    "features.remote_browser_approvals",
    "features.remote_default",
    "features.scheduled_view",
    "features.telemetry",
    "features.telemetry_export",
]
