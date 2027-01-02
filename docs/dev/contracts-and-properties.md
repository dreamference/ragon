# Runtime contracts and property-based tests

## The ranked list

The twenty functions and boundaries that gain most, by the bugs filed against them in the 30 days before
2027-01-02 (the counts and the way a bug was linked to a function are in the job's report on #7362). The order
is a snapshot; a repair on any of them adds a property.

| # | Function or boundary | Where | Property |
| --- | --- | --- | --- |
| 1 | Update: version comparison and the update state machine | `ragon-rs/src/update.rs`, `ragon-rs/update-rollback/` | |
| 2 | The primary's address and node record | `node_locator.rs` (both copies) | yes |
| 3 | Served model, model server address and port | `ModelMatrixRegistry.key_for_served_id`, the launcher, `PortTransition` | served model |
| 4 | Text and approval framing of the messenger bridges | `ragon-rs/chat/`, `ragon-rs/signal/` | |
| 5 | Air-gap level and policy files | `AirgappedResolver`, `ragon-rs/airgapped/` | Python reader |
| 6 | `config.toml` read and rewrite | the launcher and its `hold_user_config` | |
| 7 | Release check suites: selection and verdict | `scripts/release_check_suites.py` | verdict |
| 8 | One spelling of a source address | `AccountsSource.address`, `ClusterDoor.address` | yes |
| 9 | Git status and diff parsing | `desktop/electron/src/git.ts` | status |
| 10 | Automation TOML read and patch | `desktop/electron/src/automations.ts` | patch |
| 11 | One folder, one path key | `desktop/electron/src/platform.ts` | yes |
| 12 | Hand-off transfer file | `desktop/electron/src/handoff.ts` | |
| 13 | Quiet hours and schedule windows | `BackgroundQuietHours`, Admin | reader |
| 14 | The sign-in address rule (#6951) | accounts issuer checks | |
| 15 | Command-line pass-through to `ragon` | `ragon-rs/src/lib.rs`, `ragon-admin run` | |
| 16 | Web search and fetch addresses | `ragon-web-rs/` | |
| 17 | Model gate door line and routing | `ModelGateDoor.parse`, the router | |
| 18 | Admin job records | `dreamference/admin/jobs.py`, `job_units.py`, the native runner | |
| 19 | `dreamference.toml` load and save | `ConfigFileStorageManager` | yes |
| 20 | Redaction of secrets in logs | `LogRedactor`, `ragon-rs/masking/` | |
