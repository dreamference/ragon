# Troubleshooting

When `ragon` misbehaves, start with the debug log. Problems of the node around it have their own
pages:

- The model server: [Models](../models/overview.md) and its troubleshooting notes.
- Night Shift: [Manage Night Shift](../night-shift/manage.md#troubleshooting).
- Reaching a DGX Spark from elsewhere: [Away from home](../nodes/remote.md#what-if-it-does-not-work).
- The node's own checks: [Node monitoring](../nodes/monitoring.md#where-to-look-when-a-check-is-not-ok).

## Debug logs
Set `RUST_LOG` (for example `RUST_LOG=codex_mcp=trace ragon`). The
interactive interface writes its log to `~/.ragon/logs_2.sqlite`, which
`ragon-admin logs mcp` reads.
