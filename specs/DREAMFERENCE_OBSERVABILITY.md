# Observability on the user's node

**Status.** Proposed for 0.9.12, tracker #162. The four product decisions below are fixed. The first consumer is [node health](DREAMFERENCE_NODE_HEALTH.md). This extends [LOGGING](DREAMFERENCE_LOGGING.md) and its shared field and redaction vectors.

## 1. Study of the release branch

| Producer and source anchor | What an operator can find today | Integration consequence |
|---|---|---|
| Launcher and web service, `ragon-rs/src/app.rs`, `web/src/app_server.rs`, `log/src/writer.rs` under `ragon-rs` | Launcher diagnostics on stderr. The web service masks and appends app-server stderr to its state directory's `app-server.log`, or passes it to the supervisor. The shared writer supports journal, container stderr and rotated component files. | Adapt the writer and child capture separately. Redacting recognizable secrets from a free-form line cannot remove arbitrary user content. |
| Signal and chat daemons, sync, remote-node and supervisor | Lifecycle, child failures and command diagnostics on process stderr, captured by the service manager when supervised. Bridge messages, sync payloads and supervisor child streams are separate data paths. | Emit typed outcome and duration at each boundary. Never attach the event or child output. |
| Monitor and node-monitor | Session monitoring writes check results to its state directory's `checks.log` (monitor CLI). Node-monitor samples the engine's local metrics and host sensors, keeps status snapshots and SQLite history (`metrics.rs`, `store.rs`, `fleet.rs`). | Map the existing samples to instruments once. Preserve current status readers. |
| Other launcher leaves | Advise, apps, browser, desk, delegate, image-search, names, node-locator, node-package, profile and automation commands have caller/process diagnostics. Airgapped, automations core, digest, loop-guard, masking, model-transfer, safegit, search-service, skills and tools expose results/errors to their callers. Test macros and prompt/vector assets need no runtime sink. | Instrument the owning command or worker. Keep machine-readable command output and audit records separate. |
| Search/fetch (`ragon-web-rs`) | Command results go to stdout, lookup and failure diagnostics to stderr. This is separate from the web service. | Record outcome, time and byte count. URLs, search terms and downloads are content. |
| Code and docs tools | Code index supervisor captures a per-run scratch log and appends to the state log `code-index.log` (`ragon-code-rs/src/index/supervisor.rs`, `src/paths.rs`). Docs command reports errors on stderr and opens the docs state directory's `index.log` (`ragon-docs-rs/src/main.rs`). | Include child processes, migration, error paths and rotated files in the content gate. |
| Python | `dreamference/config/setup_logging.py` selects a component writer under the state logs directory or process sink. `log_file_sink.py` rotates at 10 MiB with five files. Gate, admin commands and container services also have process output. Fleet job transcripts and session artifacts can contain full command output. | Bridge structured fields into the signal model. Do not ingest transcripts, database rows, raw stdio or product artifacts. |
| Desktop and browser | Electron installs console redaction before bootstrap. The launcher replaces `$CODEX_HOME/log/ragon-app.log` with the app's stdout/stderr each launch. Renderer diagnostics can also reach the developer console. | Instrument the send operation before IPC. Test both processes and browser console capture. |
| Engine, pinned engine API §6 and CLI startup description | Startup reports sizing, load and drafter state to process output. Containers capture that stream. The local metrics route exposes token totals, latency and time to first token. Completion IDs and streamed response IDs identify protocol objects. | Add a request span at admission and close it on the final chunk, error or cancellation. Preserve the existing metrics route and protocol IDs. |

### Dependency and distribution cost

The four upstream implementations use Apache-2.0. Pin the selected versions, retain notices, and inventory transitive licences in release artifacts. Package sizes below describe upstream inputs, not an installed-size measurement. A product binary delta depends on existing linked libraries, enabled features and target. No build was run for this study.

| Language and upstream source | Pieces required | Size evidence and cost driver |
|---|---|---|
| Rust, open-telemetry/opentelemetry-rust | API, `opentelemetry_sdk` providers for the three signals, adapter for existing writer. Only the export process needs `opentelemetry-otlp` with HTTP/protobuf and TLS. | Registry archives for SDK and OTLP 0.33.1 are 278,427 and 93,336 bytes. Protobuf and the selected HTTP/TLS stack affect stripped binary size. Avoid linking transport into each tool. |
| Python, open-telemetry/opentelemetry-python | `opentelemetry-api`, SDK, manual context propagation and local processor. No auto-instrumentation or Python OTLP client needed with a single exporter. | API and SDK 1.46.2 wheels are 66,146 and 143,543 bytes before dependencies. Count installed files, semantic conventions, import RSS and startup, in addition to the compressed wheel. |
| TypeScript, open-telemetry/opentelemetry-js | API, trace context and a manual send span. The node-side adapter handles persistence. Add SDK trace, metrics or logs modules only to the process that produces that signal. | npm unpacked API 1.10.0 is 622,898 bytes and sdk-trace-base 2.12.0 is 123,728 bytes. These include types and distributions. Measure the actual bundled renderer chunk and packaged Electron archive. |
| C++, open-telemetry/opentelemetry-cpp | Header API, SDK trace processor and bounded local adapter. Reuse existing engine counters. An OTLP HTTP build otherwise brings protobuf and HTTP transport, a gRPC build also brings gRPC. | API-only adds no separate runtime library, but instantiated headers still contribute code. SDK and exporters add linked objects. For scale, the conda-forge Linux x86-64 libopentelemetry-cpp 1.30.0 build hf0afa18_2 is 1,197,874 compressed bytes, excluding its separately packaged curl, protobuf, gRPC and other dependencies. This is a distribution example; it cannot establish the product engine delta. Measure per backend and keep export out of the inference executable. |

For O-A and O-B, require the build team to record before/after bytes for matched, stripped release artifacts, packaged dependencies, incremental idle/peak RSS and first-request latency. Compare API-only, local SDK and exporter-enabled variants with identical pins and flags. Report each platform and flag any budget overrun before accepting the dependency.

### 1.1 Local counters beside benchmark results

**0.9.13 requirement (#5568).** The profiler already reads engine
`/metrics` and `/spec_stats` (`ragon-rs/profile/src/run.rs:172–178`).
The model gate currently passes the engine's `/metrics` through its public
port and adds the node id header
(`dreamference/vllm_server/model_gate_service.py:275–291,3562–3563`,
`dreamference/vllm_server/model_gate_auth.py:69–74`).
SWE-bench keeps a run manifest
(`dreamference/swe_bench/swe_bench_run_store.py:95–97`).

**Owner default for migration.** Add a top-level `ragon_node_status`
object to `GET /v1/models` on each serving node. Keep the existing model
list intact. The status has exactly these nullable fields:

| Field | Units and source |
| --- | --- |
| `kv_pool_tokens` | Total KV capacity in tokens. Read engine loopback `/metrics`: `sglang:max_total_num_tokens` or `num_gpu_blocks` × `block_size` from `vllm:cache_config_info`. |
| `running_requests` | Current request count from engine loopback `/metrics`: `sglang:num_running_reqs` or `vllm:num_requests_running`. |
| `queued_requests` | Current request count from engine loopback `/metrics`: `sglang:num_queue_reqs` or `vllm:num_requests_waiting`. |
| `idle_seconds` | Whole seconds since the engine last had admitted work, including brief requests between probes. Zero while work is running or queued. After restart, start the idle clock at engine readiness. This gauge replaces remote comparisons of cumulative prompt tokens. |

Move the launcher compaction reader (`ragon-rs/src/compaction.rs:151–173`),
peer lane sizing (`dreamference/node/node_lanes.py:199–211`) and network
load checks (`dreamference/night_shift/night_shift_runner.py:408–424,758–765`
and `ragon-code-rs/src/index/probe.rs:50–66`) to those fields before
restricting `/metrics`. Preserve the compaction calculation and explicit
user override. Remote idle checks require zero running and queued requests
and an idle age at least as long as their configured quiet window. Local
diagnostic readers use loopback. Missing status leaves the launcher on
its configured or catalog limit. Lane sizing skips a peer with unknown KV
capacity and scheduling treats unknown load as unavailable.
Older clients continue using `/metrics` during migration. After cutover
they receive HTTP 403 remotely and keep their current missing-metrics
behavior. Launchers keep the configured or catalog limit and unattended
load checks may hold work until the client is upgraded.

Bind benchmark counter reads to loopback on the machine that owns each
source. Open no listener solely for a remote scraper. The public model
listener, FrontDoor and peer forwarding routes reject benchmark endpoints
with HTTP 403 regardless of credentials. Accept only actual loopback
ingress to a local destination, never a forwarded header. Keep the raw
engine listeners local as well. Use existing service-account protections
where applicable. The standard telemetry controls remain in §2.

**Owner default for kits and fields.** Apply the snapshot contract to
`ragon-admin profile`, SWE-bench Verified and the extra coding set (§10 of
INFERENCE), and the FrontDoor, model-sync and engine-link release kits
(§5.1 of FRONTDOOR). The #5296 gate checks completeness. Each participating
node collects these fields through loopback:

| Endpoint | Required fields per process generation |
| --- | --- |
| Service JSON `GET /ragon/benchmark-counters` (new) | `requests_started_total`, `requests_succeeded_total`, `requests_failed_total` in requests. Increment start at service admission and one terminal outcome at completion, treating cancellation as failure. For sync require `model_sync_verified_bytes_total` on the receiving service. For stage links require `stage_link_received_bytes_total` on each receiver, counting validated payload bytes once. |
| Engine `GET /metrics` | The three KV/running/queued gauges above from the same raw names. Also collect `sglang:prompt_tokens_total` or `vllm:prompt_tokens_total`, `sglang:generation_tokens_total` or `vllm:generation_tokens_total`, in tokens. For a speculative recipe require `ragon:spec_drafted_tokens_total` and `ragon:spec_accepted_tokens_total`, or vLLM's `vllm:spec_decode_num_draft_tokens_total` and `vllm:spec_decode_num_accepted_tokens_total`. For penalty drafting require `ragon:spec_penalty_fallback_total` in steps, with reason limited to `candidate_support`, `normalization` or `unsupported_row`. |

Read only the fields applicable to the pinned recipe. Sum request or token
series within the selected engine family and drop labels except the
bounded fallback reasons. A required series must be present even at zero.

At the start and end of each measured arm, the kit stores one validated
snapshot from each of the service and engine beside the local result.
On a multi-node run, each participating node captures and keeps its own
snapshots with the same run and arm IDs. Keep raw counters on their node.
Report completeness through the existing result status, with no counter
values or labels in a published or transferred summary. Use an allowlist
of aggregate fields with fixed labels and units. Each local manifest names
the source, build, phase, schema and process generation; use relative
paths and hashes to bind the samples to the result. Take snapshots outside
the timed workload and avoid a background scrape. Default to two snapshots
per source and arm, with a five-second timeout and a one MiB response cap per
snapshot. Distinguish an observed zero from an unavailable counter.

A missing, invalid, oversized or wrong-build snapshot, an intervening
source restart, or a decreasing monotonic counter invalidates the arm.
Retain the local partial artifacts and say what failed. The kit and release
gate refuse the result, with a rerun required to obtain a valid pair.
Successful output identifies the local artifact directory.

**Tests to write first.**

1. Run a small real inference workload. Check that the local service
   admission and success counts and engine prompt and output token totals
   increase. For sync or stage-link fixtures check the receiving service's
   verified byte delta. Assert the samples bind to the build and arm and
   all reads fall outside the timed interval.
2. Remove each snapshot in turn, corrupt it, swap it with a different
   arm, and restart a source mid-run. Assert no valid benchmark result
   is emitted or admitted to the gate. A valid zero-valued field passes.
3. Before cutover, exercise new readers against a node with both interfaces.
   At cutover deny remote `/metrics`, `/spec_stats` and service counter reads
   on supported address families, including through FrontDoor and peers,
   with valid credentials and spoofed forwarding headers. Assert loopback
   reads succeed, the new readers still apply the pool budget and load
   checks, and an older launcher still starts with its existing fallback.
   Missing status must skip the peer for lane sizing and hold unattended
   admission, while an observed zero queue is accepted as zero.
4. Run two nodes with distinguishable fixture counters. Verify both local
   sets are required and neither node sends its samples to the other, the
   release summary or any external endpoint.

## 2. Request and signal requirements

1. **O1 — Local by default.** Emit OpenTelemetry logs, metrics and traces to user-owned local storage. A clean or upgraded install sends nothing. Ship no vendor endpoint, third-party destination, remote discovery or background reporting. The standard OpenTelemetry SDK may sit behind Ragon's thin typed writer. Preserve the existing readable `key=value` log projection. This supersedes the older LOGGING tracing-library restriction for this use.

   A single local writer admits producers over private OS IPC. Protect the socket directory and Unix sockets with owner/group ACLs, or the Windows named pipe with a local-only DACL. Check OS peer credentials on every channel (`SO_PEERCRED`, `LOCAL_PEERCRED` or the pipe client SID), and derive the permitted component and account scopes from the authenticated peer and endpoint registration. Never use a caller-supplied component name or PID as authority. When several components share an OS identity, grant distinct protected endpoint capabilities for attribution finer than that identity. Container producers use an explicitly provisioned narrow local endpoint with a verifiable mapped identity. Unverifiable peers are refused. Bound producer and global queues in bytes and records and partition capacity per principal, so overload by one cannot evict other principals' reservations. An unavailable writer or full quota drops records, counts the drop and never blocks a turn.

   In 0.9.13 (#4850) the local writer is the library crate `ragon-telemetry-store`, run as a child process through the hidden subcommand `telemetry-store --dir DIR` of the program that owns the switch (`ragon-node-monitor` on Linux, `ragon-supervisor` on macOS and Windows; `ragon` carries the same subcommand). No separate store binary is shipped and no `opentelemetry*` or network-client crate is linked. Being started is the switch (the child reads no `config.toml`): it holds an advisory lock on `writer.lock`, binds the eleven component endpoints (`<component>.sock` mode `0600` in a `0700` folder on Unix, admitting same-UID peers `uid == store_uid` on every endpoint—including when the store UID is `0`—and cross-UID root `uid == 0` with `store_uid != 0` only on `engine` on Linux; `\\.\pipe\ragon-telemetry-<32-hex-sha256-utf16le-dir>-<component>` with `reject_remote_clients` and an owner-only DACL `D:P(A;;GA;;;{sid})` on Windows), attempts to write and flush `ready` on stdout (discarding write/flush errors so the store runs without a reader) before accepting any peer or writing or expiring any file, forwards stored OTLP batch lines on stdout (`60 KiB` buffer) and fault lines on stderr (`32 KiB` buffer) on a best-effort non-blocking basis (omitting lines when an output buffer is full even after successful disk persistence, discarding stream write errors, and waiting at most `250 ms` on exit), and stops cleanly on stdin EOF (all platforms) or `SIGTERM` (Unix only) (§3).
2. **O2 — One trace per user request.** Mint the canonical nonzero random W3C trace ID at the first trusted entry, after account authentication where applicable. Client-proposed context is never eligible to name or attach to a stored trace. Bind storage, joins and queries to the verified account and trace ID. Internal hops inherit that scope only from authenticated Ragon service or node channels and create child spans with validated version-00 traceparent or equivalent typed IPC/RPC metadata. Discard invalid context and baggage. Keep protocol request, completion, thread and session identifiers independent, including the gate's response UUIDs and compatibility headers. Account scope is protected local routing metadata, outside signal attributes and OTLP export.
3. **O3 — Entry routes.** Desktop starts the send operation in the renderer. Its trusted main process assigns the canonical ID after validating the turn on IPC and carries it to the app-server. Browser and phone web send the turn on the authenticated web frame. The web service assigns the canonical ID and binds any approved client timing to that turn. A bridge mints the root after authenticating the paired inbound message. The CLI does so for its local interactive or exec input. A direct gate client without trusted context gets a new root in the verified caller's or isolated local scope. Preserve the root over launcher/provider dispatch, primary routing, secondary gate and engine admission. Carry context by turn, never in a child process's global environment. Desktop direct and CLI need no web hop. Retries and tool/model subcalls get separate child spans. Record terminal outcomes on disconnect, cancellation and error.
4. **O4 — Content boundary.** Only typed sizes/counts, elapsed times, generated IDs, registered component/operation names and enumerated outcomes may enter logs or spans. Use bounded instrument labels. Exclude message text, code, paths, files, prompt/token IDs, arguments, environment, stack messages, exception strings, payloads, headers and resource autodetection. Enforce at creation and again before persistence/export. Levels never enable content.

   The separate content-debug switch is off by default and enabled by the user. Records stay private to that machine and are kept until that user deletes them, including across session end. List each record with its size and a delete control. Keep content out of ordinary logs, traces, metrics, viewers, exporters and support bundles. The sole bundle exception is an explicit per-record choice by that user when creating a local support bundle. A diagnostic level or previously saved preference cannot select it, and diagnostics never send it. Audit legacy `logs_2.sqlite` and turn off every target that writes user text there, superseding LOGGING O8 where required. Keep raw legacy rows out of telemetry and bundles, including on upgrade.
5. **O5 — Storage and view.** Cap ordinary diagnostics at 256 MiB with a 64 MiB trace share, using the existing LOGGING O11 binary-unit convention for the owner's 256 MB and 64 MB. Trace records expire at 14 days. Apply LOGGING O11 rotation and reserve space before each write including indexes, temporary files, WAL and rotation. Expire traces at startup, at read time and during housekeeping. Evict oldest closed records first, then drop new data if necessary. Show counts and reasons in Admin. Health history has its own stricter [health contract](DREAMFERENCE_NODE_HEALTH.md). Restrict local trace views to authorized Admin by default in 0.9.12 and enforce O2 on reads. Show the service chain, durations, retries and error kind. Show client first word separately from engine first token. Chart output speed, queue depth/wait, memory pressure/free and error totals. Broken or sampled-away spans appear as missing.
6. **O6 — Export.** Only an admin completing the existing target-bound second step may enable or change the single collector they control. Store its settings and credentials in user-owned protected state. Enabling requires explicit ownership confirmation. No shipped address or fallback. Export all three signals to a stock collector using OTLP. At effective air-gap on, unreadable policy or transition to on, refuse enablement, cancel in-flight sends, close existing connections, disable retries and discard pending batches before confirming the transition. Local diagnostics continue. Use a fresh export generation on resume: admit only records generated under a currently enabled generation, never backfill from local logs, traces or a persisted cursor. Treat uncertain generation as local-only, including after process restart or rapid toggles.
7. **O7 — Audit and transport.** Off adds no DNS or connection. On admits only the configured collector's exact scheme, authority, port and signal paths to the exporter process, with only the necessary resolver lookup. Permit cleartext HTTP only on a directly attached, explicitly trusted home-LAN interface and subnet. An address being private or a hostname looking local is insufficient. Verify the current on-link route and source interface, and connect only to the validated pinned address. Recheck address, route and policy at connect, reconnect and before batches. Exclude VPN overlays (including the WireGuard remote-access overlay), links through gateways, link-local and metadata endpoints, loopback and other addresses of the node itself, and local Ragon service targets including the engine, web and [watchdog status](DREAMFERENCE_PRIMARY_WATCHDOG.md) ports (including TCP 3197). Ambiguous or changed answers or routes fail closed. Outside home LAN require encrypted, authenticated OTLP with certificate and name validation and collector authentication. Never downgrade HTTPS. The cleartext path carries no reusable credential. Refuse redirects, inherited proxies, SDK environment overrides and alternate destinations. Audit the exporter and child processes as well as ordinary entry points. Any bundled collector must pass the same audit. Two-family security review gates export.

### 2.1 Telemetry schema v1 (O-A1)

The writer and producers share this schema. A change to a field's meaning, type or allowed
values requires a versioned schema change and updated conformance vectors. Apply an
allowlist at record creation and again at the local writer and exporter. Refuse records
with unknown fields or invalid types. The local writer may project the approved fields
into the existing readable format; its OpenTelemetry library stays behind the typed writer.
The feature switch is `[features] telemetry`, off by default. O-B0 exercises both
states: off creates no telemetry socket or file, and on exercises the local writer.
Export (O6, O7) has a switch of its own, `[features] telemetry_export`, also off by default. It needs
`telemetry` on, a collector set with the admin action `telemetry.export.set`, and the air gap off.
`ragon-telemetry-export` is the only program that connects; the supervisor starts it with an empty
environment. This first version sends over HTTPS only, also on the home LAN, and it runs where the
supervisor in Rust runs the writer: on a Mac or a Windows node. The gauges of the node monitor stay on
the machine.

A record leaves only with `exportable: true`, the optional field its producer sets when it knew the
session and the folders of the turn and the air gap was off there from the turn's beginning until the
record was made. The web service and the launcher set it; records of messengers, the desktop app and
the gate stay local until they do. Setting the collector looks its name up once and stores the
addresses as approved: an answer with any other address ends the export until the collector is set
again. It is refused, and nothing is looked up, while the air gap would hold an export. A batch counts
as sent only when the collector's whole answer was read and refuses no record. A file created, removed
or renamed in the folder of the project's or of the user's policy file during a turn keeps
that turn local too: a policy may have come and gone. Admin reports the air gap as on after the next
exporter has answered that it reads it as on. A refusal is written down beside the collector's settings:
until an exporter gives that answer or the admin sets the air gap off, Admin says "not confirmed",
nothing is exported, and the supervisor starts an exporter only to answer a new request. With a switch off
or without a collector no exporter can answer, and Admin reports the air gap as on; the question is kept,
and the next exporter answers it before it may connect; if the policy files say off again by then, the
question is moot. An exporter sends nothing while the policy files say on, also when
`DREAMFERENCE_RAGON_AIRGAPPED` says off where it runs: for the export the variable can only tighten.
The exporter's home folder may be another one than Admin's. So Admin writes the path of its policy file to
`admin-policy` in the folder of the collector's settings at every change of the air gap, also where the
exporter is not installed, and reports no success without it; setting a collector writes it too where
none is and the policy file exists. Nothing removes it. The exporter reads that file beside its own policy files and sends only when all of them
allow it; one that is missing or cannot be read counts as on.

| Field | Type and scope |
|---|---|
| `schema_version` | Integer, fixed at 1 for the local record envelope. |
| `ts` | UTC Unix time in nanoseconds, unsigned 64-bit. A span uses its start time. |
| `component`, `operation` | Registered pair from the table below. |
| `trace_id`, `span_id`, `parent_span_id` | Nonzero 16-, 8- and 8-byte IDs encoded as lower-case hex in the local envelope. Both IDs are required on spans; the parent is present only on child spans. Logs may carry the trace/span pair. Metrics carry no IDs. |
| `outcome` | `ok`, `error`, `cancelled`, `disconnected`, `refused`, or `timeout`. Required at span close and allowed on terminal log events. Use one terminal outcome per attempt. |
| `error_kind` | Optional on failure. One of `invalid_request`, `not_authorized`, `unavailable`, `resource_exhausted`, `upstream_error`, `internal`. Omit when no kind applies. |
| `duration_ns` | Unsigned 64-bit monotonic elapsed nanoseconds. |
| `bytes`, `count` | Optional unsigned 64-bit sizes or counts. `bytes` counts bytes, including UTF-8 bytes for text. |
| `attempt` | Unsigned 32-bit attempt number starting at 1. Retries produce distinct span IDs under the same trace. |
| `severity` | Logs only. `trace`, `debug`, `info`, `warn`, or `error`. A log event is identified by its registered operation and typed fields. |
| `instrument`, `value` | Metrics only. Instrument name, unit and numeric kind come from the instrument registry. O-B adds no instruments. Later instrument work must register each name, kind, unit and allowed label set before it emits. |

For a metric instrument, at most `component`, `operation`, `outcome` and `error_kind`
are dimensions, and each instrument uses only its registered subset. This bounds labels
by the sizes of the tables above and below. Counts, times, attempts, IDs and data
derived from request content are excluded as dimensions. Resource attributes are
limited to the registered service component. SDK resource detectors stay disabled.

Use the existing [logging component registry](../ragon-rs/vectors/logging/components.txt).
O-B may emit only the following pairs. The issue column identifies the consumer.

| Component | Operation names | O-B issues |
|---|---|---|
| `app` | `desktop.send`, `desktop.ipc` | #174 |
| `web` | `web.submit`, `web.turn` | #175, #176 |
| `app-server` | `app-server.turn` | #174, #175 |
| `chat`, `signal`, `matrix` | `messenger.accept`, `messenger.forward` | #176 |
| `launcher` | `cli.turn`, `cli.exec`, `provider.dispatch`, `provider.retry`, `tool.call`, `model.call` | #174, #175, #177 |
| `gate` | `gate.request`, `gate.route`, `gate.forward` | #178 |
| `admin` | `admin.command` | #178 |
| `engine`, `sglang` | `engine.request` | #179 |
| `launcher` | `telemetry.write` | #173 |

On the desktop, `desktop.send` lasts from the page's send to the end of the turn and
`desktop.ipc`, its child, from the main process to the app-server's answer. Both are records of
the main process: the page gives only how long it held the turn. The `trace` field of the app-server
protocol's `turn/start` names `desktop.ipc`, and `app-server.turn` is its child. A message queued
behind a running turn or steering one from the desktop starts no trace yet.

In the web service, `web.submit` lasts from a browser's or phone's send to the end of the turn and
`web.turn`, its child, from the arrival at the web service to the app-server's answer. Both are its
own records, made after sign-in and the message policy, and `trace` names `web.turn`. A trace in a
message from the page is removed, with telemetry on or off.

A messenger bridge records `messenger.accept`, from its acceptance of a paired message to the end of
the turn, and its child `messenger.forward`, from the send to the web service to the app-server's
answer, with outcome and duration only. It names `messenger.forward` in `traceparent` beside the
message it sends, not in the message. The web service reads that field only from a signed-in bridge
of the same account and then records `web.turn` as its child, without a `web.submit`. A message that
steers a running turn starts no trace; one that waited for another answer is timed from the start of
its own turn. Matrix turns use the component `matrix`; the other messengers of `ragon chat` use `chat`.

In a terminal session and in `ragon exec` the turn's root is `cli.turn` or `cli.exec`, from the
start of the turn to its end, made in the process that runs the turn. Below it, and below
`app-server.turn` in an app-server, each `model.call` is one answer the turn waited for, with
`provider.dispatch` for the first attempt and one `provider.retry` for every further one, numbered by
`attempt`. An attempt that was dropped without an error gets its outcome from what followed. Repeats
the HTTP client makes before it has an answer are inside one attempt. Each `tool.call` is one call
with its outcome, without the tool's name. The trace stays in the process: it is on no request to the
model server yet and never in the environment of a child process. Turns of subagents, `review`,
and a terminal session attached to another app-server start no trace.

The model gate records `gate.request` for each generation request in the OpenAI format, from its head
to its end, with `gate.route` (admission and routing) and `gate.forward` (the engine's connection and
answer) below it. It continues the trace of a `traceparent` only when the caller's socket belongs, in
the kernel's socket table, to the account the gate runs as on the same machine (Linux); any other
caller starts a new trace. To the engine it sends one `traceparent` of its own, naming `gate.forward`,
and drops the caller's `traceparent`, `tracestate` and `baggage`. When the cluster's nodes
answer, `gate.forward` covers the choice of a node, the wait and the answer; no node is sent a
`traceparent`, as headers pass to a node by a fixed list only (FRONTDOOR R17). The random IDs of the compatibility
headers are unrelated and unchanged. While telemetry is on, the gate's container gets the writer's
directory read-only, with an empty file system over the stored traces. The gate reads the switch when
its container is made. An error inside an answer that began well is not seen, and the Claude format
(`/v1/messages`) starts no trace yet. Each `ragon-admin` command is one root span `admin.command`,
without its name or arguments. Both use a producer of the Python standard library; no OpenTelemetry
package is loaded.

`ragon-serve` records `engine.request` from the admission of a generation request to the end of its
answer. The start of the Linux node's engine names the writer's socket with `--telemetry` and gives its
container the same read-only folder as the gate's, only while telemetry is on and only when the
image that starts is a pinned one whose engine takes the flag (`QWEN38_RAGON_IMAGE_TAKES_TELEMETRY` in the model
registry, each pin for itself; any other image counts as not taking it); the switch is read at the start. An image
may list `telemetry` only after tracker #1800: until then the writer refuses the spans of an engine that runs as
root in its container. An image without it, SGLang and the engines of the Mac and Windows nodes start without
the flag, and one line in the log of the start or in `supervisor.log` says so.

Phone browser submits use `web.submit`. The same gate operations apply on primary and
secondary nodes. O-B7 exercises these registered pairs across platforms.

In the legacy writer (`ragon-rs/log/src/writer.rs`) a closing line uses `ms` and
`finish=error` for sampling. Project `duration_ns` to `ms` as needed, and keep the
legacy `finish` semantics distinct from the telemetry `outcome` enum. Likewise
`site`, `reason`, `count`, `errors`, `p50_ms` and `p95_ms` on legacy
suppression, drop and summary lines retain their existing formats. A legacy `site`,
free-form error or other text field cannot become a telemetry label or attribute.

While `[features] telemetry` is on the text logs hold no content either (O4). A line keeps its form
and its numbers, ids, enums, versions and error class. A note, a path, a URL, a pseudonym and an
error's message are written as `<key>_bytes`, at every level, and an address other than loopback as
`[addr]`. In front of the file, the journal and the container's stream each line is checked again; one that
could hold text is replaced by `log line refused reason=content bytes=N`. Of the output of another
program only the size of each line or run is kept: the app-server's in `app-server.log` or the
supervisor's journal, a sidecar's in its log, an indexer's in `code-index.log`, and in `engine.log`
that of an engine started without a container (macOS, Windows). What a tab shows of
the app-server's output is not stored and stays. A support bundle takes from a component's log the
lines that pass the same check and counts the others, so logs from before the switch leak nothing
through it; it leaves out structured files and files and folders with other names. The stored
records under `logs/telemetry/` are never in a bundle, also when the switch is off again. The shared cases
are in [content-free.json](../ragon-rs/vectors/logging/content-free.json). A process reads the switch
when it starts. Off, the default, all of this is as before.

### 2.2 Trace context and content vectors

The internal carrier accepts exactly the [W3C Trace Context version-00 layout](https://www.w3.org/TR/trace-context/#traceparent-header),
`00-<32 lower-case hex>-<16 lower-case hex>-<2 lower-case hex>` (55 ASCII bytes).
Both IDs must be nonzero. Read only the low bit of the flag byte as the sampled bit.
Send version 00 with reserved flag bits cleared. Reject other versions, extra characters
and combined or duplicate values. Discard separate baggage and tracestate headers.
A valid carrier is eligible for inheritance only from an authenticated Ragon
service or node channel in the verified account scope. At a trusted entry, mint
a fresh root for invalid, absent or untrusted context in the verified caller's
or isolated local scope, as specified by O2 and O3. These vectors cover syntax.
Producer tests must separately verify channel trust and account isolation.

The shared [v1 vectors](../ragon-rs/vectors/logging/telemetry-v1.json) record a complete parsed result
`[trace_id, parent_span_id, flags_byte]` or `null` for each carrier string.
The content entries provide synthetic prompt, code and file values and their expected
UTF-8 byte counts. Producer tests inject those values and check that their ordinary
records contain only the allowed metadata and omit the content. Sink tests use the same
sentinels against raw and decoded outputs, as specified by O-C. O-A1 exercises
test-only reference parsers and the existing typed size projection in Python and Rust.
Subsequent producers exercise the same file through their production entry points.

### 2.3 Instruments and the Admin view (O-D1)

The names of the measurements, their kinds, units and permitted dimensions are one list in
[instrument.rs](../ragon-rs/log/src/telemetry/instrument.rs). The view, the node monitor and the exporter take
them from there, so a sample is mapped once. The node monitor keeps its samples in its own database and
answers `ragon-node-monitor instruments --days N`; they are not copied into the trace store. Queue depth, the
engine's mean time to the first token and memory pressure are sampled only while telemetry is on.

**First word.** The service that takes a turn in writes one event in its root span when the first piece of
the answer's text arrives: the operation of that span, `severity` `info`, `duration_ns` from the send to
that moment, and no `outcome`. The desktop app and `ragon web` write it. The engine's first token is the
same event of `engine.request`; until an engine writes it the view says "not recorded", and the monitor's
mean per interval is shown as a chart, never as the value of a trace. Queue wait is the duration of
`gate.route`. A terminal turn has no first word event yet.

**View.** `GET /api/admin/v1/nodes/{nodeId}/traces?days=1..14` and `/traces/{id}` read the primary's store for
a signed-in administrator. While `[features] telemetry` is off, for an admin key, for another node and for an
unknown trace they answer as a path that does not exist, and Admin has no Traces page. A span whose parent is
not in the store is drawn below a missing step, which was not recorded, was sampled away or is still
running. The page shows the counters of the writer by reason. The view's answer to one store is the shared
vector [trace-view.json](../ragon-rs/vectors/logging/trace-view.json), read by the crate, the web server and
the page's tests.

### 2.4 The content-debug store (O4, #182)

`ragon content-debug on` makes `content-debug/on` in the user's Ragon home (`CODEX_HOME` or `~/.ragon`). That file is the only switch: no feature flag, level, project or imported setting turns it on. While it is there, each turn that this account's `ragon` or app-server runs makes one record `<milliseconds>-<8 hex>.jsonl` with the turn's input and each finished part of the answer. Tool results are not recorded. Directory 0700, files 0600.

- **Quota:** 256 MiB for all records, separate from the ordinary diagnostics. Full, the store refuses new text, counts it and shows that at the session's start and in the list. It never evicts.
- **Failures.** A turn that could not be recorded, or only in part, for another reason than the quota leaves a marker. The session's start and the list say it until the next `ragon content-debug on`; the store itself writes nothing to the terminal.
- **Kept until deleted.** Turning it off or ending a session deletes nothing. `ragon content-debug` lists each record with its size; `delete <id>` and `delete --all` delete. A record deleted while its turn runs is not made again.
- **Sinks.** The logs, the trace store, the Admin pages and the exporter do not read the directory. A support bundle skips it. `ragon-admin diag --content-record <id>` adds one named record, redacted, with its last 256 KiB; the Admin's bundle job has no such input.
- **`logs_2.sqlite`** keeps the size of a text in place of the text, always ([codex-log-store.md](../docs/dev/codex-log-store.md)).
- **Open:** a list with a delete button in the desktop app and `ragon web`.

## 3. Build and acceptance

| Step | Work and test | Depends on | Box |
|---|---|---|---|
| O-A S | Freeze schema and context vectors (#171) and detail storage budgets and per-target size measurement recipe (#172). | — | none |
| O-B L | Wire five entries, gate and engine. Demonstrate one local answer trace, concurrent turns, cross-account context isolation, retry, stream failure and cancellation. Measure artifact deltas. | O-A | Spark, Mac, Windows for parity |
| O-C M | Adapt log sinks. Check sentinels for prompt, code and file bytes, including escaped/encoded forms, failures, child stderr, SQLite, journal, compressed rotations, bundles and decoded OTLP. Audit legacy TRACE targets and inject a deliberately leaky emitter to prove the test fails. Check debug persistence, size/delete, default bundle exclusion and per-record opt-in. | O-B | fixtures |
| O-D M | Instrument metrics and Admin viewer. Run clock-controlled tests for queues and first word, slow writer, unauthorized IPC peers, one principal flooding its quota, full disk, 14-day expiry, restart, concurrent rotation and visible drops. | O-C | fixtures, then resident model |
| O-E L | Admin step-up, OTLP and allowlist. Exercise off/on/air-gap, live toggle and restart without air-gap backfill, directly attached LAN HTTP, external authenticated TLS, DNS and route changes, blocked local and overlay targets, redirects, stale credentials and denied non-admin. Verify all signals at a stock collector. | O-D | platform egress gates |

Five ordered deliveries. Within O-B the clients and engine can proceed in parallel against O-A vectors. Native and live platform verification follows the release capacity rules.

### Storage budgets

| Limit | Value | Accounting |
|---|---:|---|
| Diagnostics directory | 256 MiB | All diagnostics under the managed directory |
| Trace storage | 64 MiB | Included in the 256 MiB directory total |
| Queued telemetry per node (provisional) | 8 MiB | Sum across all producers and pending signal batches, including framing |
| Framed record size (provisional) | 4 KiB | Serialized bytes including framing, checked before enqueue and persistence |
| Trace retention | 14 days | From recording, including when a segment contains multiple records |

MiB and KiB are binary units. The writer reserves space before writing, including for indexes, WAL, temporary files and peak overlap during rotation. At the retention boundary it removes expired closed trace segments, then evicts closed trace segments by oldest record first until the write fits both byte limits. If it cannot safely reclaim enough space, it drops the new record. Ordinary diagnostic files are managed by LOGGING O11. The separate user-retained debug store uses its own quota under §4. The writer must also apply expiry before serving retained traces and on startup or idle housekeeping so that a quiet node cannot serve stale records.

Admin shows record counts by reason from the writer. Count discarded records on successful expiry or eviction, with separate reasons for oversized records, full queues, exhausted storage and storage errors. Use the same reason keys as the storage policy. The storage policy defaults to disabled and requires explicit enablement to admit a record or reserve space. The O-B0 writer wires this policy to `[features] telemetry`, disabled by default, and the O-D1 Admin view shows its counters.

### Local telemetry store: on-disk format, old files, limits and dependencies (0.9.13, #4850)

**On-disk format (`otlp/` and `counters.json`).** Under the telemetry directory (`~/.local/state/dreamference/logs/telemetry` on Linux and macOS, or `$XDG_STATE_HOME/dreamference/logs/telemetry`; `%LOCALAPPDATA%\dreamference\logs\telemetry` on Windows), the store locks `writer.lock`, creates `otlp/` (mode `0700` on Unix) and writes one signal per file in OTLP JSON-lines: `otlp/traces-<first_ms:013>-<number:06>.jsonl` (`TracesData` `resourceSpans`) and `otlp/logs-<first_ms:013>-<number:06>.jsonl` (`LogsData` `resourceLogs`), opened with `create_new` (mode `0600` on Unix), one compact JSON object and trailing `\n` per `write_all`. `first_ms` is the writer's UTC millisecond clock when the segment is opened. Every line sets resource `service.name = "ragon"` and groups records lexicographically by component into scopes `name = "ragon.<component>"`, `version = "1"` (`schema_version`), preserving batch order within each component:

- **Spans (`TracesData`):** lower-case hex `traceId` (32 digits), `spanId` (16 digits) and optional `parentSpanId` (16 digits), `name` (`operation`), `kind = 1`, decimal-string `startTimeUnixNano` (`ts`) and `endTimeUnixNano` (`ts.saturating_add(duration_ns)`), `status` (`{"code": 1}` for `ok`, `{}` for `cancelled`, `{"code": 2}` for other outcomes), and `ragon.*` attributes (`ragon.outcome`, `ragon.error_kind`, `ragon.bytes`, `ragon.count`, `ragon.attempt`, `ragon.exportable`).
- **Log events (`LogsData`):** decimal-string `timeUnixNano` (`ts`), `severityNumber` (`1` trace, `5` debug, `9` info, `13` warn, `17` error), upper-case `severityText`, `body = {"stringValue": "<operation>"}`, optional `traceId` and `spanId`, and `ragon.*` attributes (`ragon.outcome`, `ragon.error_kind`, `ragon.bytes`, `ragon.count`, `ragon.attempt`, `ragon.operation`, `ragon.duration_ns`, `ragon.exportable`).
- **Integer range and strict OTLP decoding:** OTLP 64-bit integer attribute and metric values above `i64::MAX` (`9,223,372,036,854,775,807`) are clamped to `i64::MAX` as decimal strings on write, and larger values are refused on read. OTLP wire messages (`otlp::decode`, 4-byte big-endian payload length + one JSON object) and stored `otlp/*.jsonl` lines (`otlp::decode_line`) are rejected if they contain backslash escapes, duplicate JSON keys at any depth, unknown fields or unregistered `(component, operation)` pairs. In 0.9.13, non-OTLP wire frames fall back to `decode_v1` (`Record::from_json` and the legacy `{"dropped": ...}` loss-report parser) and 0.9.12 `traces/*.jsonl` lines are read via `Record::from_json`: both legacy parsers use ordinary `serde_json` deserialization (accepting JSON escapes and last-key-wins duplicate keys) while still enforcing the schema field/type/operation allowlist, and accepted wire records are always persisted as re-encoded strict OTLP JSON rather than raw wire bytes.
- **Drop reports and `counters.json`:** producer loss frames (`MetricsData` monotonic sum `ragon.telemetry.dropped`, unit `"{record}"`, `ragon.reason` data-point attribute, `aggregationTemporality = 2` cumulative with `ragon.producer` resource attribute or `1` delta without) are flushed on the `1 s` save tick (`SAVE_EVERY`) and on close into `counters.json` (`{"schema_version": 1, "written": <u64>, "dropped": {<reason>: <u64>}, "reported": [[<16-hex id>, {<reason>: <u64>}], ...]}`) and emit `launcher` / `telemetry.write` warning log events into `otlp/logs-*.jsonl` only for newly counted losses: for cumulative reports (`ragon.producer` present), only positive increases (`total > seen`) above that producer's remembered total emit a warning event and increment `dropped` (a repeat at the same or a lower total produces no new count or warning event; delta reports without `ragon.producer` count each reported entry directly). `counters.json` is read once at open (capped at `1 MiB`; missing starts silently at zero, damaged or over `1 MiB` logs one stderr fault line and starts at zero) and saved atomically every `1 s` when changed and on close via `counters.json.new` rename.

**Old files (`traces/` from 0.9.12).** Legacy `traces/<first_ms:013>-<number:06>.jsonl` segments (one schema-v1 `Record` JSON object per line) are not converted or rewritten. While `[features] telemetry` is off, normal switch-driven supervision (`ragon-node-monitor run` on Linux, `ragon-supervisor` on macOS and Windows) starts no store child and leaves `traces/` and `otlp/` untouched; invoking the hidden `telemetry-store --dir DIR` subcommand directly does not consult `config.toml` and locks and opens `DIR` immediately. At store startup `FileWriter::open` lists segments across both `otlp/` and `traces/`, sets the next segment number to `last + 1` (monotonically increasing within one store lifetime even if all files are deleted), and removes nothing before `ready`. `ragon_log::telemetry::view` (`overview` and `trace`, served to Admin by `ragon web` and to the CLI by `ragon-node-monitor traces [--days N | --trace ID] [--dir DIR]`) reads both `otlp/` and `traces/` in `(first_ms, number, path, bytes)` order, accepting padded or unpadded decimal numbers and skipping any unterminated last line; `ragon-node-monitor instruments --days N` continues to query only its SQLite `monitor.db` gauges. Legacy `traces/*.jsonl` files count toward the `64 MiB` trace and `256 MiB` diagnostics caps and `14-day` retention window: expired closed segments (`first_ms <= now_ms - 14 days`) are removed first, then the oldest open or closed segment across `otlp/` and `traces/` and across both signals is closed and evicted, decoding lines to count removed records under `expired` or `storage_evicted`. In 0.9.13 the receiver still decodes 0.9.12 schema-v1 wire records and loss reports (`decode_v1`), writing accepted records into `otlp/`, and physical `14-day` file expiry occurs only while the store runs (`view` only hides expired segments at read time without deleting them). Removing `decode_v1` and `traces/` reader support is planned for `0.9.14` (not implemented in `0.9.13`, and any legacy files on a node where the store never ran would remain on disk until deleted or until the store runs).

**Sizes and limits in code.**

| Bound | Value in code | Behaviour |
|---|---:|---|
| Diagnostics budget (`diagnostics_bytes`) | `256 MiB` | Total across the diagnostics directory; sibling files re-measured every `60 s` (`MEASURE_MS`). |
| Trace store budget (`trace_bytes`) | `64 MiB` | Sum of open and closed segments across `otlp/` and `traces/`; unrecovered overflow drops the batch (`storage_full`). |
| Segment rotation (`segment_bytes`, `segment_age`) | `4 MiB`, `1 day` | Active segment per signal closes before a line that would exceed `4 MiB` or at `86,400 s` age; a write error counts `storage_error`, closes the segment and unlinks any `0`-byte file. |
| Retention (`max_age`, `EXPIRE_EVERY`) | `14 days`, `3,600 s` | Checked before writes, on the hourly timer (first tick right after `ready`), and at read time in `view`. |
| Framed wire message (`RECORD_MAX_BYTES`) | `4 KiB` (`4,096` B) | 4-byte big-endian length + JSON payload; larger frames count `record_too_large` and end the connection. |
| Connections and producer queues | `128` nominal (`121` effective: `11` / component), `64 KiB` / `256` records | `NODE_QUEUE_MAX_BYTES = 8 MiB` divided by nominal `CONNECTIONS_MAX = 128` gives `64 KiB` per producer (`1 s` write timeout and `1 s` reconnect backoff), while each of the `11` component endpoints runs its own accept loop capped at `128 / 11 = 11` active readers (`11 * 11 = 121` maximum simultaneous admitted readers, `7,744 KiB` effective aggregate producer-queue budget). |
| Store intake queue (`WAITING_MAX_*`) | `1 MiB`, `2,048` records | Weighed by `otlp::encode` byte length; full refuses the new record immediately (`queue_full`) without evicting queued records. |
| Batcher (`BATCH_MAX_*`, `BATCH_WINDOW`) | `64` records, `60 KiB`, `1 s` | Closes at `64` records, before exceeding `61,440` bytes, or `1 s` after the batch's first record. |
| Stored line and counters caps | `60 KiB + 1` (`61,441` B), `1 MiB`, `512` producers | `LINE_MAX_BYTES` per segment line including `\n`; `COUNTERS_MAX_BYTES = 1 MiB`; `REPORTS_MAX = 512` (`4 * CONNECTIONS_MAX`) remembered producer IDs. |
| Stop drain, pipes and owner supervision | `64 KiB` / conn, `60 KiB` stdout, `32 KiB` stderr, `2 s` grace | On stop, pending peers per endpoint (up to its `11`-reader cap, scanning at most `128` queued accepts) are accepted without waiting and up to `64 KiB` (`LAST_BYTES`) already buffered per connection is drained; `Teller` drops a line that would take its unwritten bytes over `60 KiB` (stdout) / `32 KiB` (stderr) and waits at most `250 ms` at exit; owner polls every `100 ms` (`2 s` grace before kill) and restarts unexpected exits with `5 s`..`60 s` doubling backoff. |
| Admin view caps (`view.rs`) | `4,096` segments, `64 MiB`, `100` traces, `1,000` spans, `120` points | Keeps the newest `4,096` segments (`SEGMENTS_MAX`), reads up to `trace_bytes`, lists `100` newest traces (`LIST_MAX`), up to `1,000` spans per trace (`SPANS_MAX`), and `120` chart buckets (`POINTS`). |

**Dependencies, licences and sizes.**

| Piece | Version and licence | Size | Role in the build |
|---|---|---:|---|
| Translated Collector queue/batcher (`ragon-rs/telemetry-store/src/queue.rs`) | OpenTelemetry Collector `b9b1982ddf`, `Apache-2.0` (`THIRD_PARTY_NOTICES.md`) | `6,349` B (`177` lines) | In-tree Rust translation of `memory_queue.go` and `partition_batcher.go` inside `ragon-telemetry-store` (`AGPL-3.0-or-later`). |
| `ragon-log` (`ragon-rs/log`) | `0.1.0`, `AGPL-3.0-or-later` | workspace crate | Typed `Record`, IPC helpers, `otlp.rs` JSON codec (`serde_json` only) and `view.rs` reader; already linked by host binaries. |
| `serde_json` | `1.0.149` (`codex-patches/Cargo.lock`), `MIT OR Apache-2.0` | `155,994` B `.crate` | OTLP JSON encoding, strict decoding and `counters.json`; already linked by host binaries. |
| `tokio` | `1.52.3` (`codex-patches/Cargo.lock`), `MIT` | `901,393` B `.crate` | `default-features = false`, features `io-util`, `macros`, `net`, `rt`, `signal`, `sync`, `time` on a single-threaded `new_current_thread` runtime; already in the workspace lockfile, newly linked into `ragon-node-monitor` and `ragon-supervisor` via `ragon-telemetry-store`. |
| `libc` (`cfg(unix)`) | `0.2.191` (`codex-patches/Cargo.lock`, manifest `0.2.182`), `MIT OR Apache-2.0` | `855,401` B `.crate` | Unix UID/permission syscalls; already linked. |
| `windows-sys` (`cfg(windows)`) | `0.52.0` (`codex-patches/Cargo.lock`), `MIT OR Apache-2.0` | `2,576,877` B `.crate` | Named-pipe security descriptor and client SID checks (`Win32_Foundation`, `Win32_Security`, `Win32_Security_Authorization`, `Win32_System_Threading`); already linked. |
| Python and Electron producers | Python stdlib; Node built-ins + existing `smol-toml` | `0` new packages | `telemetry_producer.py` and `model_gate_trace.py` import no third-party or `opentelemetry` module; `desktop/electron/src/telemetry.ts` adds no OpenTelemetry npm package. |
| OpenTelemetry SDK / OTLP / HTTP / TLS crates in `ragon-telemetry-store` | forbidden (`tests/deps.rs`) | `0` B | `cargo tree -e normal -p ragon-telemetry-store` rejects `aws-*`, `curl`, `h2`, `http`, `hyper`, `native-tls`, `openssl`, `opentelemetry*`, `quinn`, `reqwest`, `rustls` and `tonic`. |

### O-B per-target measurement recipe

1. On each supported OS, architecture and packaging target, build the baseline without telemetry and the API-only, local SDK and exporter-enabled variants. Use the same source revision with variant selections recorded, or the exact baseline and candidate revisions if a variant cannot be built from one revision. Record the dependency locks, target triple, compiler, release profile, features, linker flags, strip command and package settings. Build all variants with matched settings apart from the telemetry changes being measured.
2. Measure the byte length of each matched stripped executable or platform bundle, the shipped archive or installer, and the unpacked installed payload. List added runtime dependencies and their installed bytes, including any exporter sidecar. Count shared files once in the package total.
3. On the same target host, use identical configuration, input, model, concurrency and workload. For each repeat start a fresh process tree and wait for the same readiness signal and fixed idle interval. Measure idle and peak RSS in bytes for the same process set, including the writer and exporter when present. Record the sampling interval and OS tool. Compute the process-tree peak from the largest simultaneous sum, and list the exporter separately. Keep the collector outside the measured process tree.
4. After readiness and the idle interval, time the first request with a monotonic clock from submission to its first response byte. Use the same controlled cold or warm cache policy for every variant. Record the raw samples, repeat count, median latency and RSS summaries, plus absolute byte and latency deltas from baseline. Report unsupported variants as unavailable and flag any budget overrun before accepting the dependency.

## 4. Open design details

- The debug store, its quota, its command-line list and the per-record bundle choice are built (§2.4). O-D still owes the list with a delete button in the app.
- O-A2 may exercise provisional 8 MiB aggregate queued bytes and 4 KiB framed record size behind the telemetry switch. These are engineering limits for the staged contract, pending confirmation before the budget freeze. Set artifact-size, incremental RSS and latency ceilings from matched platform builds after 0.9.11 ships.
- O-E must qualify the native interface and route classifiers and collector authentication configuration. Any LAN collector requiring reusable credentials uses TLS. Extending trace views to non-admins requires a separate account-scoped access design and confirmation.
