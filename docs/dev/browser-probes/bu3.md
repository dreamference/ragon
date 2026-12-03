# BU3 probe findings: the turn-end hook route and approval routing (P0.6, P0.9)

Read 2026-12-03 in the pinned Codex tree (`codex/` at `rust-v0.158.0`, commit `064c6b8c737f5b41d171fdda80bd9ef10ad06eb3`), from an export; `codex/` was not built or modified. Every path below is under `codex-rs/` at that commit unless it starts with `ragon-rs/`. Each finding is marked **read** (from the source) or **run** (seen on a GB10 box with the installed `ragon` 0.9.9.2, which is built from the same Codex commit; no build was needed). The live probe is a stdlib-only stdio MCP server and an app-server driver, kept in the coordinator's scratch directory `browser-probes/hooks/` (`server.py`, `driver.py`, `summary.py`, logs in `out/`); it ran with a throwaway `HOME` and `DREAMFERENCE_VLLM_HOST` pointing at the box's resident model server.

## Summary

| Question | Answer | Codex patch |
|---|---|---|
| P0.6: can a Stop or Interrupt hook reach an MCP server? | Yes (read and run). A trusted hook of `type = "mcp_tool"` calls a tool of a configured MCP server over the existing MCP connection, with the hook event's `turn_id` in its arguments. No local socket is needed. The tool must answer with hook JSON (`{}`) and must be served while another call of the same server is still running. | none |
| P0.6: does the server learn the turn id of each tool call? | Yes (read and run). Every tool call carries `_meta["x-codex-turn-metadata"].turn_id`, the same id the Stop and Interrupt hooks receive. | none (the spec's fallback patch is not needed) |
| P0.9: do the annotations stop the core asking? | Yes (read and run), with `approval_mode` `auto` (the default), except in a turn where strict automatic review is on. | none |
| P0.9: does a form elicitation reach the user under the automatic reviewer? | Yes (read and run), as long as its `_meta` carries none of the `codex_*` approval keys. | none |
| P0.9: under Full Access? | No (read and run): a form with fields is **declined** without asking (fail closed). A form with no fields is **accepted** without asking. | only if gated actions must be askable under Full Access in the terminal (BU20, scope changed) |
| P0.9: under `ragon exec`? | Every elicitation is declined by the core, whose approval policy there is `never`, before the exec client sees it; an unannotated tool is refused (read and run). | none |

## P0.6 The turn-end hook route

**read** `config/src/hook_config.rs:161-201`: a hook handler is `type = "command"` or `type = "mcp_tool"` (`server`, `tool`, `input`, `timeout`, `statusMessage`); `prompt` and `agent` are parsed and skipped.

**read** `hooks/src/engine/discovery.rs:582-634`: an `mcp_tool` handler from any config layer (user, project, session flags, managed) is accepted for every event except `SessionEnd` (`discovery.rs:589`, "MCP hooks are not supported"). An empty `server` or `tool` is skipped.

**read** `hooks/src/engine/discovery.rs:740-763`: `Interrupt` (and `SessionEnd`) hook timeouts default to `1` s and are clamped to `1`-`3` s; every other event defaults to `600` s.

**read** `hooks/src/engine/mcp_runner.rs:27-90` and `core/src/hook_mcp_executor.rs:18-56`: the handler expands `${field}` placeholders in `input` from the hook event JSON (a whole-string placeholder keeps its JSON type; a missing field fails the hook), then calls `McpRuntime::latest_call_tool(server, tool, …, wait_for_server = false)` with `_meta` holding `threadId`. A server that is not connected fails the hook; it does not wait. **run** The hook's call arrived with `_meta` = `{threadId, progressToken}` only, without `x-codex-turn-metadata` (the Stop and Interrupt paths pass no request metadata), so the turn id reaches the server only through `input`.

**run** The tool's text result is parsed as the event's hook output. A result of `ok` marked the hook failed ("hook returned invalid stop hook JSON output"; "Interrupt hook returned non-JSON stdout"), which the terminal shows as a failed hook; a result of `{}` completed both (`stop completed`, `interrupt completed`).

**run** On Interrupt the hook's call arrives while the interrupted tool call of the same server is still open. A probe server that answered requests one at a time could not answer within the Interrupt timeout, and the hook failed after `3002` ms; served concurrently, `turn_ended` arrived with `event = "Interrupt"` and the interrupted turn's id. So `ragon browser serve` reads requests while a tool call runs.

**read** `hooks/src/schema.rs:588-638`: the Stop input carries `session_id`, `turn_id`, `cwd`, `hook_event_name`, `model`, `permission_mode`, `stop_hook_active`, `last_assistant_message`; Interrupt carries `session_id`, `turn_id`, `cwd`, `hook_event_name`, `model`, `permission_mode`. Both `turn_id` values are `turn_context.sub_id` (`core/src/hook_runtime.rs:198`, `:527`).

**read** `hooks/src/events/interrupt.rs:56-110` and `hooks/src/events/stop.rs:214`: both events run their handlers through `dispatcher::execute_handlers_with_metadata`, which runs `McpTool` handlers (`hooks/src/engine/dispatcher.rs:209-224`). The early return for `McpTool` at `hooks/src/engine/command_runner.rs:130` is the async-command path, which `mcp_tool` handlers never take (they are `Sync`, `hooks/src/engine/mod.rs:149`). Interrupt hooks are not run for sub-agent sessions (`core/src/hook_runtime.rs:507`); sub-agents end with `SubagentStop`.

**read** `core/src/mcp_tool_call.rs:1310-1333` with `core/src/turn_metadata.rs:271-301` and `core/src/responses_metadata.rs:321-336`: every ordinary MCP tool call sends `_meta` with `callId`, `threadId`, `sessionId` and `x-codex-turn-metadata` = `{session_id, thread_id, turn_id, …}`; that `turn_id` is the same `sub_id` (`core/src/session/turn_context.rs:980-987`). So `ragon_browser` can key turn-lifetime approvals by `turn_id` from the call's `_meta` and drop them when the hook reports that `turn_id` ended.

**read** Trust: `hooks/src/engine/discovery.rs:713-734` runs a non-managed hook only if `hooks.state."<key>".trusted_hash` equals its current hash (`hook_trust_status`, `discovery.rs:794-811`), or with `--bypass-hook-trust` (a global CLI flag that trusts every hook, repository hooks included; not usable for this). The launcher already writes trusted session-flag hooks this way: `ragon-rs/src/compat_hooks.rs:260-360` (`trust_hash`, `session_flags_source`, the one `-c hooks={…}` setting), and `ragon-rs/src/guard.rs` adds its own `Stop` and `PostToolUse` command hooks. `compat_hooks::trust_hash` builds only the `command` shape. For `mcp_tool` the hashed identity is `{event_name, hooks: [{type: "mcp_tool", server, tool, input, timeout, statusMessage?}], matcher?}` (`discovery.rs:616-622`, `:775-790`), canonical JSON, SHA-256 (`config/src/fingerprint.rs:54-66`); `input` is a map and is part of the identity even when empty. BU11 checks its recipe against `codex_config::version_for_toml`, as `compat_hooks.rs` does in `the_trust_hash_is_the_one_codex_computes`. **run** The recipe `sha256` of the key-sorted compact JSON `{"event_name":"stop","hooks":[{"input":{…},"server":…,"timeout":10,"tool":…,"type":"mcp_tool"}]}` matched: with the trust entries the hooks ran; without them no hook ran. The trust entries must be given as one inline table (`-c 'hooks.state={"/<session-flags>/config.toml:stop:0:0"={trusted_hash=…}, …}'`): a dotted `-c 'hooks.state."<key>"=…'` is split at the dot inside `config.toml` and ignored ("Codex is ignoring 2 unrecognized configuration settings"), and then no hook runs. The trust key counts groups per event among the session-flag hooks, so the browser hook has to join the same `-c hooks=` table as the compatibility hooks rather than add a second setting.

**read** Hiding the hook's tool from the model: `codex-mcp/src/connection_manager/tool_catalog.rs:37-61` drops a tool whose `_meta.ui.visibility` is an array without `"model"` from the model's tool list. `codex-mcp/src/connection_manager.rs:970-996` (`call_tool`, the hook's route) checks only the `enabled_tools`/`disabled_tools` filter, not visibility. So the server lists `turn_ended` with `_meta: {"ui": {"visibility": ["app"]}}` and does **not** put it in `disabled_tools` (that would block the hook too). **run** Asked to name every tool of the probe server, the model listed the five visible tools and not `turn_ended`; the hook called it all the same. Upstream lists no hidden `turn_ended` in core; its bundled hooks (`plugin/src/bundled_hooks.rs:27-111`) call `node_repl`/`cua_repl` `turn_ended` and need no trust because they are allowlisted plugin hooks.

**Route for BU11 (no codex patch):** the launcher adds, to its `-c hooks=` setting, `Stop` and `Interrupt` groups (and `SubagentStop` if sub-agents may use the browser) with one handler each: `{type = "mcp_tool", server = "ragon_browser", tool = "turn_ended", input = {turn_id = "${turn_id}", event = "${hook_event_name}"}, timeout = <s>}` plus their `trusted_hash` entries; `turn_ended` answers `{}`. The spec's command hook (`ragon browser turn-ended` on a local socket) also works, with the same trust step, but needs a socket the server owns; the `mcp_tool` route needs none.

## P0.9 Approval routing

### Tool calls: the annotations

**read** `core/src/mcp_tool_call.rs:226-229`: for a server other than `codex_apps` the mode is `tool_approval_mode()`: `mcp_servers.<s>.tools.<t>.approval_mode`, else `default_tools_approval_mode`, else `auto` (`codex-mcp/src/server.rs:428-434`; enum `config/src/mcp_types.rs:26-34`: `auto`, `prompt`, `writes`, `approve`).

**read** `core/src/mcp_tool_call.rs:1476-1587` (`maybe_request_mcp_tool_approval`), in order:
1. `mcp_permission_prompt_is_auto_approved` (`codex-mcp/src/mcp/mod.rs:91-110`): mode `approve` → no prompt; approval policy `never` with full disk write (Full Access) → no prompt.
2. `requires_mcp_tool_approval_for_mode` (`mcp_tool_call.rs:2461-2473`) with `auto` → `requires_mcp_tool_approval` (`:2442-2459`): `destructiveHint: true` asks; `readOnlyHint: true` does not; otherwise it asks unless `destructiveHint: false` **and** `openWorldHint: false`.
3. Both steps are skipped when the turn has strict automatic review on (`mcp_tool_call.rs:1496-1526`); then every MCP tool call goes to `request_approval`. Strict review is switched on only by a granted `request_permissions` answer with `strict_auto_review` for that turn (`core/src/session/mod.rs:3267-3276`); the `request_permissions_tool` feature is under development and off by default.

So the spec's annotations (§4.2) suffice with the default mode; `approval_mode = "auto"` in the launcher's declaration changes nothing (it is the default). `approve` would skip the prompt whatever the annotations say. A tool that asks with approval policy `never` is denied ("requires approval, but approval policy is never", `mcp_tool_call.rs:1616-1620`), so a mis-annotated tool fails closed in `ragon exec`.

**read** No other path asks for an MCP call of a custom server: the launcher's own hooks are `PostToolUse` and `Stop` only (`ragon-rs/src/guard.rs:58-76`), no `PermissionRequest` hook; the `codex_apps` policy branch (`mcp_tool_call.rs:226`, `:234`) applies only to the `codex_apps` server.

### Elicitations

**read** The router (`codex-mcp/src/elicitation.rs:321-470`), in order, for a form elicitation from `ragon_browser`:
1. `auto_deny` → decline (`:321`). Set only for the Xcode 26.4 client (`app-server/src/request_processors/thread_processor.rs:5545-5554`).
2. `_meta.codex_approval_kind = "tool_suggestion"` → decline (`:329`).
3. `_meta.codex_strict_auto_review = true` → only the automatic reviewer answers; anything else declines (`:365-412`).
4. Full Access (`never` + full disk write) and a form with **no fields** → **accept without asking** (`:415-426`, `can_auto_accept_elicitation` `:563-575`). The same shortcut sits in the reviewer (`core/src/session/mcp.rs:767-792`).
5. Full Access and a form **with fields**: surfaced to the user only if the client declared the `openai/standard-form-input` MCP extension and `_meta` has no `codex_approval_kind` (`:428-449`; the switch is set at `core/src/thread_manager.rs:2333-2343` for user threads). Otherwise `elicitation_is_rejected_by_policy(never)` → **decline** (`:451-458`, `:552-559`). The terminal declares no extensions (`app-server-client/src/lib.rs:246`, `extensions: None`), so in the terminal under Full Access every gated action is declined.
6. Granular policy without MCP elicitations → decline.
7. The reviewer (`core/src/session/mcp.rs:740-1009`, installed for every session at `core/src/session/mcp_runtime.rs:139`) returns "not reviewed" unless `_meta.codex_request_type = "approval_request"` (`:1044-1051`); and it declines a form with fields even then (`:1059-1063`). "Not reviewed" falls through to the user prompt (`elicitation.rs:466-470` onward). So under `approvals_reviewer = auto_review` the automatic reviewer never answers a `ragon_browser` form that leaves the `codex_*` keys out.
8. The user prompt. The terminal renders `string`, `boolean` and `enum` fields as text or select inputs (`tui/src/bottom_pane/mcp_server_elicitation.rs:513-614`).

**read** `ragon exec` answers every elicitation with cancel (`exec/src/lib.rs:1922-1928`, `:1997-2007`).

**read** While an elicitation waits, the MCP tool-call timeout is paused (`rmcp-client/src/rmcp_client.rs:197-234`, `ElicitationPauseState`), so a slow answer does not time the call out.

**Rules for BU19 (from the above):** the form always has a required field (`decision`, an enum); its `_meta` carries none of `codex_approval_kind`, `codex_request_type`, `codex_strict_auto_review`, `codex_sensitive_action`, `codex_requires_user_input`, `persist` (`protocol/src/mcp_approval_meta.rs:1-30`); decline, cancel, a timeout or an unparseable answer deny. Put no default on `decision` that allows (the terminal preselects `default`).

**For BU20:** the spec's patch (keep `ragon_browser` elicitations from the automatic reviewer and the Full Access shortcut) is not needed for safety: with the rules above, the reviewer does not answer and Full Access declines. What a patch would add is asking under Full Access in the terminal: declaring `openai/standard-form-input` in `app-server-client/src/lib.rs:241-252` (the in-process client's `InitializeCapabilities`) surfaces forms with fields under Full Access for every MCP server, not only `ragon_browser`. The desktop app talks to `ragon app-server` over stdio and can declare the extension in its own `initialize` without a codex patch.

## Live check (run)

Probe server tools: `page_read` (`readOnlyHint: true`), `page_click` (`destructiveHint: false`, `openWorldHint: false`; elicits a form with one required `decision` enum), `page_confirm` (the same hints; elicits a form with no fields), `page_wait` (read-only; waits), `control_plain` (no annotations), `turn_ended` (hidden). Each cell is one turn through `ragon app-server` (the driver answers every elicitation it receives), except the last, which is `ragon exec`.

| Cell | Policy, reviewer, sandbox | Seen |
|---|---|---|
| c1 | `on-request`, `user`, `workspace-write` | `page_read` ran with no prompt. `page_click`'s form reached the client (`mcpServer/elicitation/request`, `_meta: null`, field `decision`, with the turn id). `control_plain` asked first: an elicitation with `_meta.codex_approval_kind = "mcp_tool_call"` and no fields. Each call's `_meta["x-codex-turn-metadata"].turn_id` equalled the turn id. |
| c2 | `on-request`, `auto_review`, `workspace-write` | `page_click`'s form reached the client; the automatic reviewer did not answer it. The Stop hook called `turn_ended` with `{"turn_id": <the turn's id>, "event": "Stop"}`. |
| c3 | `never`, `user`, `danger-full-access` (Full Access) | `page_click`'s form was declined without reaching the client (`{"action": "decline"}`). `page_confirm`'s empty form was accepted without reaching the client (`{"action": "accept", "content": {}}`). `control_plain` ran with no prompt. |
| c4 | `on-request`, `user`, interrupted during `page_wait` | The Interrupt hook called `turn_ended` with `event = "Interrupt"` and the turn's id (after the probe server was made concurrent, see P0.6). |
| c5 | as c1, trust entries left out | No hook ran. The model listed the tools without `turn_ended`. |
| c6, c7 | as c1 and c4, `turn_ended` answering `{}` | `stop completed`, `interrupt completed`. |
| c8 | `ragon exec` (approval `never`) | `page_read` ran; `page_click`'s form was declined; `control_plain` failed with "MCP tool call requires approval, but approval policy is never". |
