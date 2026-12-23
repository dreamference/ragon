# Codex's log store, `logs_2.sqlite`

An audit (LOGGING §13 P7) of the SQLite log store that Codex keeps in `CODEX_HOME`, which for `ragon` is `~/.ragon/logs_2.sqlite`: what it stores, for how long, and whether a secret reaches it. It covers `ragon` 0.9.1 and 0.9.12, both built on the pinned `rust-v0.158.0`. Re-run it after a Codex bump (see "Method" below).

## What writes it

`codex-rs/state/src/log_db.rs` installs a tracing layer that sends events into the store. The layer has its own fixed filter, `default_filter()`, which is TRACE by default and is independent of `RUST_LOG`: setting `RUST_LOG=trace` changes stderr but not the store.

- **The TUI** (`ragon`) and **the app-server** (`ragon app-server`, behind `ragon web` and the desktop app) install the layer.
- **`ragon exec`** does not install it (`log_db: None`). The file is created but gets no rows. Night Shift, SWE-bench and the egress audit therefore write nothing to the store.

The filter in `default_filter()`:

- caps `h2`, `hyper_util`, `tonic::transport` and `tower::buffer` at WARN;
- turns off `log`, `sqlx`, the OpenTelemetry targets and two token-estimate targets;
- caps the MCP client targets at INFO;
- caps `codex_http_client::transport`, `codex_api::sse` and two TUI streaming targets at DEBUG.

As a result, full HTTP request and response bodies and per-chunk SSE events stay out of the store.

## Schema and retention

`logs(id, ts, ts_nanos, level, target, feedback_log_body, module_path, file, line, thread_id, process_uuid, estimated_bytes)`. Writes are batched: a queue of 2,048 events, flushed in batches of 512 or every 10 s.

- **Per partition.** Each thread has a partition, and so does each process for its threadless rows. A partition is capped at 10 MiB and 1,000 rows (`LOG_PARTITION_SIZE_LIMIT_BYTES`, `LOG_PARTITION_ROW_LIMIT`); the insert transaction enforces both.
- **By age.** Rows older than 10 days (`LOG_RETENTION_DAYS`) are deleted only by the startup maintenance, `run_logs_startup_maintenance`. A long-lived app-server never prunes by age, so a store held open by the desktop app or `ragon web` keeps rows older than 10 days.
- **Deleted text lingers.** The database uses `auto_vacuum=INCREMENTAL`, but nothing calls `incremental_vacuum` and nothing sets `secure_delete`. Deleted rows stay in free pages until SQLite reuses them; in a real store, pruned message text was still readable in the file.

The file is created with the umask (0644 here); `~/.ragon` itself is 0700.

## What a row keeps

A row has its time, level, target, module, file and line, thread and process, which name the message in the source. Of the event and of the spans around it, patch `0037` keeps only:

- **numbers and booleans;**
- **identifiers:** the fields listed in `IDENTIFIERS` in `ragon-rs/src/codex_log_rows.rs` (`thread_id`, `turn_id`, `call_id`, `tool_name`, `server_name`, `model`, `operation` and others like them), when the value has the form of an identifier and at most 128 characters;
- **the messages listed in `MESSAGES`,** which hold no value.

Of every other field and message it keeps the size: `message=[60 bytes]`. A field that a later Codex adds is therefore a size until somebody reads its source and lists it.

There is no switch for this. The text of turns has its own store, `ragon content-debug` (OBSERVABILITY §2.4), which is off until the user turns it on.

## What used to reach it

The first audit (0.9.1) found two leaks, the submission's payload and the reply in `codex_tui::markdown_stream`. `0037` closed both at their source: the Submission line logs the id and the operation's kind, and `default_filter()` caps `codex_tui::markdown_stream` at DEBUG.

The second audit (0.9.12) went through the log calls of the same Codex that pass `default_filter()` and found more text, which the rule above now replaces by its size:

| Where | What it logged |
|---|---|
| `codex_core::spawn` (TRACE) | the arguments and the environment of each child process |
| the app-server's process and command execution (DEBUG) | the command |
| `codex_app_server::outgoing_message` (INFO) | responses and notifications to the client, with their content |
| realtime (DEBUG, TRACE) | the text sent, and payloads of the connection |
| `codex_core::event_mapping` (WARN) | an output text found in a user message |
| MCP clients (INFO and up) | what a server writes to stderr and its log messages |
| Code Mode and the exec-server | the stderr of the host |
| the rollout reader | a line of a session that is not valid JSON |
| `apply_patch` and tools (ERROR, WARN) | error texts, with file content, paths and commands in them |
| feedback tags and spans | the working directory and other paths |

Capping targets one by one would have to be repeated for every new event, and would lose the rows. The rule keeps the rows and fails closed.

**What this costs:** the message of an error is no longer in the store. Its row still names the file and line and has the ids and numbers. `ragon-admin logs mcp` works as before: it needs the server's name and the listed messages.

**The other stores in `~/.ragon` hold the conversation by design and are not logs:** the rollout files under `sessions/`, `state_5.sqlite`, `thread_history_1.sqlite` and the TUI's `history.jsonl`.

## The patch

`codex-patches/0037-submission-log-without-payload.patch` has one hook in `log_db.rs`, which takes the formatter of rows from `ragon-rs/src/codex_log_rows.rs`, and the two changes of the first audit. Codex's own unit tests of the store read back the texts they log, so in `cfg(test)` of `codex-state` the file gives them Codex's formatter. `ragon-rs/tests/codex_log_store.rs` tests the product's: it opens the real store with the real filter, logs a sentinel at the places of the table and looks for it in every row and every byte of the files.

Subscribers on stderr (`RUST_LOG=trace`) still see text, as documented in LOGGING §2.3.

**The patch does not scrub existing stores.** Rows an older version wrote go when the startup maintenance next runs, 10 days after they were written, and their text can survive in free pages after that. They leave the machine by no way Ragon has: a support bundle takes no database, and the logs page of the Admin and `ragon-admin logs mcp` show only server names and the listed states. To clear an old store, delete `~/.ragon/logs_2.sqlite*` while no `ragon` process runs; Codex recreates it.

## Method

These canary runs, each in a temporary `CODEX_HOME` against the local model server, are the way to repeat the audit:

- **The test.** Use random tokens: one in the prompt, one in a file the agent is asked to `cat`, one in the environment. After the run, look for each token in three places: in each row of `logs` (`level`, `target`, `feedback_log_body`); in each target's rows joined in id order, since a streamed reply is split across rows; and as raw bytes in every file under `CODEX_HOME`, including the WAL and the free pages.
- **The app-server** was driven over JSON-RPC (`initialize`, `thread/start`, `turn/start`), once with the default environment and once with `RUST_LOG=trace`.
- **The TUI** ran under a pty, with the folder trusted and a window size set, and the prompt was typed into it.
- **`ragon exec`** ran once.
- **A real store** was scanned by counts only: levels, targets, row age, free pages, and secret patterns (bearer tokens, `sk-`, GitHub, AWS, JWT, PEM, `hf_`, `key=value`, Slack). None of its content belongs in the repository. The secret-pattern scan found nothing, but the store held conversation text from the Submission rows.

**Not exercised:** the desktop app's renderer (it uses the same app-server) and MCP servers that log their own arguments. MCP targets are capped at INFO.

**0.9.12, with the rule of "What a row keeps":** the app-server ran one turn against a scripted model on loopback, with tokens in the prompt, in the command the model called, in the file it read and in the environment. The store got 103 rows, with the Submission row among them, and no token was in a row, the WAL or the shared-memory file; with `ragon content-debug on` too, where only that turn's record and the conversation's own stores held them. The TUI was not run again; it opens the same store with the same layer.
