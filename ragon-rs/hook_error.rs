// Included by the exec renderer so the upstream patch only needs the call site.
|run: codex_app_server_protocol::HookRunSummary| {
    use codex_app_server_protocol::HookEventName;
    use codex_app_server_protocol::HookOutputEntryKind;

    if run.event_name == HookEventName::Stop {
        for entry in run.entries {
            if matches!(
                entry.kind,
                HookOutputEntryKind::Error | HookOutputEntryKind::Warning
            ) {
                eprintln!("{}", entry.text);
            }
        }
    }
}
