# Claude API on a Ragon node, and the gate for "fully compatible with Claude and OpenAI" (0.9.11)

**Status:** *Proposed 2026-12-08 for 0.9.11; nothing built.* The owner added this scope on 2026-12-08 together with the tagline "Frontier AI on hardware you own. Fully compatible with Claude and OpenAI.", which is published already: until the gate of §11 passes, the tagline describes 0.9.11, not the shipped release. Requirement ids (CL-n) are stable, not ordered: ids added in a later fold carry higher numbers where they belong in the text. The owner's answers of the same evening (labelled C-1 to C-15 below, "owner answer C-n of 2026-12-08") are folded in. Open points carry "DEFAULT, open point Pn" (§14; owner questions Q126 of 2026-12-08, Q128 to Q132 and Q136) and are worked on with that default until the owner answers. **[?]** marks a fact about the public API or a client that row CA0 checks before code relies on it.

**Builds on:** [AUTH](./DREAMFERENCE_AUTH.md) (accounts, `sk-ragon-` keys, the node's CA), [SINGLE_ENDPOINT](./DREAMFERENCE_SINGLE_ENDPOINT.md) (the primary's sticky `/v1/*` proxy, the model list), [INFERENCE](./DREAMFERENCE_INFERENCE.md) and [MODELS](./DREAMFERENCE_MODELS.md) (ragon-serve, the SGLang fallback, structured output), [RAGON_CLAUDE](./DREAMFERENCE_RAGON_CLAUDE.md) (the Claude Code compatibility mode of `ragon`, a different thing: a client mode, not a server route), [PUBLIC_WEB](./DREAMFERENCE_RAGON_PUBLIC_WEB.md) (what is reachable from the internet), [RELEASE_0911_PLAN](./DREAMFERENCE_RELEASE_0911_PLAN.md) (the gate RG-11).

---

## 0. Decisions

| # | Decision | Source |
|---|---|---|
| C0.1 | **A Ragon node serves Claude's API beside the OpenAI routes:** the Messages route with streaming, tool use, system prompts, token counting and the model list, as Claude Code and other Claude clients call it, so Claude Code, the Claude Agent SDK and other Claude clients can point at a node. | Owner, 2026-12-08 |
| C0.2 | **"Fully" is the bar:** the conformance suite of §10 and a Claude Code smoke session pass on every node platform (§11). | Owner, 2026-12-08 |
| C0.3 | **The product side follows:** settings, skills and plugins are taken over from Claude Code where the launcher already links them (§9). | Owner, 2026-12-08 |
| C0.4 | The tagline is published now. | Owner, 2026-12-08 |
| C0.5 | **The Claude clients that must work:** Claude Code in the terminal and in its IDE extensions, apps built on the Claude API and its SDKs, and Claude Code's skills, plugins and settings taken over by Ragon. The Claude desktop app is not chosen. | owner answer C-1 of 2026-12-08 |
| C0.6 | **Every Claude model name is accepted and served by the node's model;** the answer says which model really served it. | owner answer C-2 of 2026-12-08 |
| C0.7 | **Claude features the node lacks: accept and do the best possible;** an unsupported option is ignored or mapped, and a response header says which. | owner answer C-3 of 2026-12-08 |
| C0.8 | **Ships in 0.9.11 as part of its gate.** | owner answer C-4 of 2026-12-08 |
| C0.9 | **One command, `ragon claude`, and a button in the app** start Claude Code pointed at the node with a node key; it installs Claude Code if missing, asking once and then running the vendor's official installer. | owner answers C-5 and C-9 of 2026-12-08 |
| C0.10 | **Claude Code started by Ragon has telemetry, error reports and update checks off;** the egress audit checks it. | owner answer C-6 of 2026-12-08 |
| C0.11 | **Air-gapped: Claude clients connect on the local network only.** | owner answer C-7 of 2026-12-08 |
| C0.12 | **No cloud model inside Ragon:** every answer comes from a local model. | owner answer C-8 of 2026-12-08 |
| C0.13 | **Ragon's own agent takes over from Claude Code:** skills, plugins and slash commands, hooks and permission settings, and `CLAUDE.md` project instructions beside `AGENTS.md`. | owner answer C-10 of 2026-12-08 |
| C0.14 | **The OpenAI half of the claim:** OpenAI SDK apps (chat completions and responses), the unmodified upstream Codex CLI against a node; the embeddings and audio routes served, by small local models beside the main one. | owner answers C-11 and C-13 of 2026-12-08 |
| C0.15 | **The proof is public:** a conformance table of every route and feature of both APIs (pass, mapped, not supported), generated from the test suite each release. | owner answer C-12 of 2026-12-08 |
| C0.16 | **Images** where the platform's engine has them, a clear refusal elsewhere; macOS and AMD image input ships with 0.9.11 as already planned. | owner answer C-14 of 2026-12-08 |
| C0.17 | **Outside clients:** per-key usage (requests, tokens) is counted and shown in the Admin UI; no limits by default. | owner answer C-15 of 2026-12-08 |

### 0.1 What "fully compatible" can and cannot mean, said plainly

Compatibility here is the protocol: every route, field, event, header and error that a client of Claude's API or of the node's `/v1` API sends or reads is served in the documented shape; a feature the node lacks is ignored or mapped and named in a response header (C0.7), and a whole route §12 puts out of scope is answered with the documented not-found error. It is **not** the model: the node serves its own model (Qwen3.8-27B by default), so answers, quality and speed are the node's; token counts come from the node's tokenizer and differ from Claude's; a thinking block's signature is the node's own; prompt caching has no price; and the routes §12 lists (batches, files and others) are not served. The Claude desktop, web and mobile apps talk only to the vendor's service and are outside the claim (C0.5). The docs page, the public conformance table and `ragon claude` say all of this in these words. A client that works only with Claude's own models' behaviour (a fixed context window, a specific tokenizer) is outside the claim.

---

## 1. Scope

In scope for 0.9.11:

- `POST /v1/messages` with and without streaming, including the `?beta=true` query that Claude Code adds **[?]**;
- `POST /v1/messages/count_tokens`;
- `GET /v1/models` and `GET /v1/models/{model_id}` in Claude's shape when the request is a Claude request (§3.5);
- client tools, tool results, the tool types Claude defines for client-side tools (bash, text editor, memory) and the server tools web search and web fetch through the node's own sidecars (§5.4);
- system prompts, images where the platform's engine serves them, extended thinking and the effort field (§6);
- Claude's headers, versions, request ids and error shapes (§7);
- sign-in with the node's accounts and keys (§8);
- what Claude Code and the Agent SDK need (§9), with `ragon claude` and a button in the app (C0.9);
- Ragon's own agent taking over Claude Code's files (§9.2, C0.13);
- the OpenAI half of the claim (§10.5, C0.14): its conformance suite, the client smokes, and the embeddings and audio routes;
- per-key usage in the Admin UI (CL-47);
- the public conformance table (CL-48);
- the primary's single endpoint proxying the new routes, sticky like the OpenAI ones.

Out of scope: §12.

---

## 2. Where it lives

- **CL-1. One adapter, every engine.** The Claude routes are served by the node's model gate (`dreamference/vllm_server/model_gate_service.py`), in a new standard-library module `model_gate_claude.py` beside `model_gate_compat.py`, which already answers upstream Codex in its vendor's shapes. The adapter turns a Messages request into a request to the engine's `/v1/chat/completions` on loopback, and the engine's answer back into a Messages answer. Every engine the node can run (ragon-serve, the SGLang fallback, the native engines on macOS and Windows) is served by the same code, because the gate sits in front of all of them.
- **CL-2. The engine is not asked to speak Claude's API.** Engine work is limited to what the adapter cannot do from outside (§4.3): token counting, the streaming of tool-call arguments, the thinking switch and budget, the stop sequence that matched, and the cached-prefix count.
- **CL-3. The gate on each platform.** On Linux the gate is a container beside the engine. On macOS and Windows row CA0 records how the gate runs (a host process or a service) **[?]**; the adapter is imported there unchanged. A platform where no gate runs gets one in row CA13 before its gate run.
- **CL-4. The OpenAI routes are unchanged.** No OpenAI request changes shape or answer because of this spec, and the time the gate adds to an OpenAI request grows by less than one millisecond at the median; the existing gate tests run unchanged (row CA1's acceptance).

---

## 3. The Messages route

### 3.1 Request fields

Every field of the public API reference's Messages request is listed in the conformance suite with one of three verbs: **served** (it changes the answer as documented), **mapped** (it changes the answer through a stated mapping) or **ignored** (it is read, validated and has no effect). Following C0.7, a feature the node lacks is never refused for that reason alone: the request is answered as well as the node can, and the answer header `ragon-compat` names every field, block type, tool type and beta name that was ignored or mapped (§7.1), so nothing is dropped without a trace. A malformed request is still refused as the API refuses it (CL-5).

| Field | Verb | How |
|---|---|---|
| `model` | mapped | §3.4 |
| `max_tokens` | served | required, as in the API; a value larger than the context left is cut to what is left, and the answer stops with `max_tokens` or `model_context_window_exceeded` (§3.3) |
| `messages` | served | roles `user` and `assistant`; content a string or blocks: `text`, `image`, `tool_use`, `tool_result`, `thinking`, `redacted_thinking`, `document` (CL-49), `server_tool_use` and the search and fetch result blocks; a block type the node does not know is ignored and named in `ragon-compat` |
| `system` | served | a string or text blocks; becomes the engine's system message, joined with blank lines |
| `stream` | served | §3.2 |
| `stop_sequences` | served | passed to the engine; the matched one is reported (§3.3) |
| `temperature`, `top_p`, `top_k` | served | passed through under `2023-06-01`; refused under `2026-10-21` as the API refuses them (§7.1); absent, the checkpoint's sampling defaults apply as for every other route |
| `tools`, `tool_choice` | mapped | §5 |
| `thinking` | mapped | §6.2 |
| `output_config.effort`, `output_config.format` | mapped | §6.3 |
| `cache_control` at the top level, `speed`, `inference_geo`, `thread`, `fallbacks`, `diagnostics` **[?]** | ignored | named in `ragon-compat` |
| `metadata.user_id` | mapped | its hash is the session key for sticky routing (CL-33) and is logged hashed; never stored in clear |
| `cache_control` on any block | ignored | the engine's prefix cache is automatic; usage reports the prefix the engine reused (§3.3) |
| `service_tier` | ignored | the answer reports `standard` |
| `container`, `mcp_servers`, `context_management` and other fields of features the node lacks **[?]** | ignored | named in `ragon-compat` (C0.7); the docs list them |

- **CL-5. Validation as the API does it.** A missing `max_tokens`, an empty `messages`, a malformed tool block and a field the request's version forbids (§7.1) are refused with `invalid_request_error` and a message in the API's wording where the reference gives one **[?]**. What the API accepts the node accepts the same way: `system` messages inside `messages` are mapped to system text at their place (one with `clear_at: "next_user_message"` is left out once a later user turn exists, and `clear_at` anywhere else, or with another value, is refused; `tool_addition` and `tool_removal` blocks in one are ignored and named, and the tools stay those of the request), and neighbouring turns of one role are merged as the API merges them **[?]**. An unknown block type is ignored and named in `ragon-compat` (C0.7). The suite has one case per rule.
- **CL-49. Documents, as well as the node can (C0.7).** A `document` block with plain text is given to the model as text; a PDF document is turned into text by the node with the extractor the local file index already uses **[?]**, and its pages' images are dropped where the engine has no images; `citations` are ignored and named in `ragon-compat`.
- **CL-6. Mapping to the engine.** A `user` turn's text and image blocks become one user message; `tool_result` blocks, which may come in any order, become tool messages in the order of the preceding `tool_use` blocks, matched by id (a chat template that writes no ids leaves the model only the order); an `assistant` turn's `text` becomes the assistant content, its `tool_use` blocks the assistant's tool calls with their ids kept, its `thinking` the reasoning content of that turn (the model's chat template decides what the model then sees). A prefilled last assistant turn (a trailing assistant message) is continued, not restarted, as the API documents. ragon-serve does not continue it yet: its model reads the turn as one more user message, so on that engine `ragon-compat` says `ignored=prefill`.

### 3.2 Streaming

- **CL-7. The event sequence is the API's:** `message_start` (with the message's id, the model field and initial usage) is sent only after the engine accepts the request (#5756). While the request is queued, send no response headers, body or events. An admission refusal returns the normal HTTP error before a stream starts. After acceptance, send for each content block `content_block_start`, one or more `content_block_delta` and `content_block_stop`, then `message_delta` (stop reason, stop sequence, final usage) and `message_stop`. `ping` events are sent while the engine has produced nothing for a while, including prompt processing after acceptance (every ten seconds, a lead default stated in §14), so proxies and clients do not time out; the primary's proxy (CL-33) passes every event on at once and never buffers a stream.
- **CL-8. Delta kinds:** `text_delta`; `input_json_delta` carrying the tool input's JSON as it is generated, in pieces that concatenate to the final input; `thinking_delta` and a `signature_delta` before a thinking block stops; no `citations_delta` (citations are ignored, CL-49).
- **CL-9. Errors in a stream** after the first event are sent as an `error` event in the API's shape and the stream ends; nothing is retried after the first event (SINGLE_ENDPOINT §4).
- **CL-10. A client that disconnects** cancels the engine's request within one second, as on the OpenAI routes.

### 3.3 The answer

- **CL-11.** The answer is `{id, type: "message", role: "assistant", content, model, stop_reason, stop_sequence, stop_details, usage}`, with `stop_details` null **[?]**. Ids are `msg_` plus random characters; tool use ids are `toolu_` plus random characters, kept unique per node.
- **CL-12. Stop reasons:** the engine's natural end becomes `end_turn`; its `max_tokens` limit `max_tokens`; generation that reaches the end of the context window `model_context_window_exceeded`; a matched stop sequence `stop_sequence` with `stop_sequence` set to it; a turn that ends in tool calls `tool_use`. A prompt that does not fit at all is not a stop reason: it is the API's `400` "prompt is too long" error, in the exact shape the reference gives (§9.1 relies on it). `pause_turn` is used only by the server tools of §5.4 when their loop hits its limit; `refusal` is never sent (the node's model has no refusal classifier of that kind).
- **CL-13. Usage, counted as the API counts it:** `input_tokens` is the prompt tokens the engine did **not** take from its prefix cache (the engine's prompt count minus the cached count), `cache_read_input_tokens` the prompt tokens it did take from the cache (§4.3; zero when the engine does not report it), `cache_creation_input_tokens` zero, so their sum is the whole prompt and nothing is counted twice; `output_tokens` from the engine's count, thinking included; `server_tool_use` counts the searches and fetches of §5.4. These are the node's tokens, not Claude's (§0.1).

### 3.4 Model names

- **CL-14. The node's own names always work:** every id and alias of the node's model list (`ragon`, `ragon-default`, the served id; SINGLE_ENDPOINT §3).
- **CL-15. Claude model names** (any id beginning `claude-`, and the short aliases a client may send) are all accepted and served by the node's default model (C0.6). The answer says which model really served it: the answer's `model` field carries the served model's id, and the header `ragon-served-model` names it too. If row CA0 finds a client that breaks when `model` differs from the name it sent **[?]**, the field echoes the sent name for that client's requests and the header alone names the served model; the docs say which. Any other unknown name is answered with `not_found_error`, the API's answer for an unknown model; so is an adapter's name that is not plain printable ASCII, since the header repeats it.
- **CL-16. No name sends a request anywhere but the node's engine.** A mapped name never reaches a vendor; the egress audit's case of §10 checks it.

### 3.5 The model list

- **CL-17.** `GET /v1/models` answers in Claude's shape (`data` with `type: "model"`, `id`, `display_name`, `created_at`, and the fields `max_input_tokens`, `max_tokens` and `capabilities` filled with the node's real context, output limit and features **[?]**, plus `has_more`, `first_id`, `last_id`) when the request carries the `anthropic-version` header or the `x-api-key` header; otherwise it answers in the OpenAI shape as today. `GET /v1/models/{model_id}` answers one entry, a Claude model name included (C0.6, with the served model's values), or `not_found_error`. On the primary the list is the union of the group (SINGLE_ENDPOINT §3.1).
- **CL-18.** Pagination fields (`limit`, `before_id`, `after_id`) are served on the list, which is short.

---

## 4. Token counting and the engine rows

### 4.1 `count_tokens`

- **CL-19.** `POST /v1/messages/count_tokens` takes the Messages request's fields (without `max_tokens`) and answers `{input_tokens}`: the number of tokens the engine would read for that request, counted with the served model's tokenizer and chat template, tools and system prompt included. It is exact for the node and differs from Claude's count (§0.1). It does not run the model.
- **CL-19 as built (row CA7):** the gate maps the request as it maps a message and asks ragon-serve's `POST /tokenize`, which renders the chat template with the tools and does not run the model. An engine without that route is answered `not_found_error` naming the count route. The comparison with the engine's own prompt count on a hundred requests is owed: it needs a real engine.

### 4.2 Images

- **CL-20.** `image` blocks with a base64 source in the formats the reference lists are passed to the engine where the platform's engine serves images (`vision` in its recipe; the platform table of §13). An engine without images refuses an image with `invalid_request_error` naming the node's platform, never by dropping it. Images inside `tool_result` blocks are passed the same way.
- **CL-20 as built, formats:** JPEG, PNG and WebP, the formats the engine decodes. The reference also lists GIF; neither the engine nor the gate has a decoder for it, so the gate refuses it with `invalid_request_error`, as data by its `media_type` and by URL by its first bytes, once the image is fetched. Not refused is a GIF, like any picture, in the document of a `web_fetch_tool_result` that a client sends back. The node's own fetches return text only, so such a result comes from another server, and the client sends it again at every turn: a refusal would end that conversation for good. The model reads that the document could not be read, a URL in it is not fetched, and `ragon-compat` names `document` (C0.7). In a user turn the whole block is ignored and named. On an engine without images the refusal of CL-20 comes first.
- **CL-21. An image given by URL** is fetched by the node under ragon-fetch's rules (size cap, no private addresses, no redirects to them) and refused at `/airgapped on` (DEFAULT, open point P2).
- **CL-21 as built (row CA6):** `model_gate_claude_images.py` fetches the image after every other check of the request, so a request that is refused, one to an engine without images included, fetches nothing; the engine gets the bytes as data and never the URL. The level is asked of the accounts service first, for a client on the node too, and one that cannot be read counts as `on`; then no name is looked up either. Limits: http and https, 5 MB an image and 10 redirects (ragon-fetch's numbers), 60 s for a request's images, and the request's own size limit for all its images together, those sent as data included, each counted in every place as the engine is sent it (413 `request_too_large`, before a waiting server-tool call runs or the engine is asked; a download ends once the rest of the limit is used up). A URL with port 0 is refused as not valid, in a redirect too. A host with one address that is not public (private, loopback, link-local, site-local, shared, multicast, an IPv6 address that carries such an IPv4 one, or a network this machine is on) is refused, at each redirect anew, and the gate connects to the address it checked. It connects directly: a proxy set for ragon-fetch is not used. The type is read from the image's first bytes. Images are not kept: a conversation that names a URL again has it fetched again. The check on an engine with images is owed.

### 4.3 What the engines must add (engine rows, strongest model)

| Need | Why | Engines |
|---|---|---|
| A tokenize route on loopback that applies the chat template, tools included | CL-19 | ragon-serve, the native macOS and Windows engines; SGLang has one **[?]** |
| Streaming of tool-call arguments as they are generated, not only at the end of the call | CL-8, and Claude Code shows a tool's input while it is written | ragon-serve **[?]**, the native engines |
| The thinking switch and a thinking budget per request | CL-26, CL-27 | every engine |
| Which stop sequence matched | CL-12 | every engine |
| The count of prompt tokens served from the prefix cache | CL-13 | every engine that has a prefix cache |

All five are row CA4, run on the strongest model, with the engine's own tests and a quality night when it can change outputs (it should not: these are reporting and switches).

---

## 5. Tools

### 5.1 Client tools and the grammar

- **CL-22. Definitions.** Each tool's `name`, `description` and `input_schema` become one function of the engine's request, with the schema unchanged. Names and schemas the reference refuses are refused the same way.
- **CL-23. Grammar-constrained calls.** ragon-serve already constrains tool calls with its grammar library (`tool_choice` and `parallel_tool_calls` are enforced, INFERENCE §4): the adapter maps `tool_choice` `auto` to `auto`, `any` to `required`, `{type: "tool", name}` to that named function, and `none` to no tools offered for the turn while the definitions stay in the prompt. When a call is made, its input is generated under the tool's `input_schema`, so a `tool_use` block's `input` always parses and matches the schema. The SGLang fallback uses its own structured-output backend the same way. A schema feature the grammar cannot express (row CA0 lists them) is passed unconstrained, and the suite's case says which.
- **CL-24. Parallel calls.** Without `disable_parallel_tool_use`, the model may make several calls in one turn, as with Claude (DEFAULT, open point P4); with it set to true, at most one. The engine's current default of one call per turn for the OpenAI routes is unchanged.
- **CL-25. Tool results.** A `tool_result` with `is_error: true` is given to the model marked as an error in the chat template's way; its content may be a string or text and image blocks. A `tool_result` whose `tool_use_id` matches no call in the preceding assistant turn is refused as the API refuses it.

### 5.2 Claude's own client-tool types

The tool types Claude defines for tools the client runs (the bash tool, the text editor tool and the memory tool, each by its versioned `type` name **[?]**) are expanded by the adapter into their published input schemas, so the model can call them and the client runs them as it would against Claude. The suite has one case per type and version the reference lists. Computer use is out of scope (§12).

### 5.3 Fine-grained tool streaming

Fine-grained tool streaming, now asked per tool with `eager_input_streaming: true` **[?]** (and by its older beta header), is accepted: the node already streams tool input as it is generated once the engine row of §4.3 lands, so the field changes nothing. A tool's `strict: true` is served by the grammar of CL-23.

### 5.4 Server tools: web search and web fetch

- **CL-45. Web search** (the server tool's documented `type` **[?]**) runs on the node through its search sidecar (`ragon-search`, SearXNG), and **web fetch** through `ragon-fetch`. The answer carries `server_tool_use` and the documented result blocks, with `max_uses`, allowed and blocked domains honoured. Every dated version of the two tool types the reference lists is accepted **[?]**. A search or fetch that cannot run (at `/airgapped on`, or when the sidecar fails) is answered as the API answers a failing server tool: status 200, with an error object and its `error_code` inside the result block **[?]** and, at `/airgapped on`, a sentence naming the level (DEFAULT, open point P5).
- **CL-45 as built (row CA9):** `model_gate_claude_web.py` offers the model the two tools as plain functions and builds the blocks; a call is run by `ragon-gate-web.service` (`dreamference/node/gate_web_service.py`), a user service that exists only while `[features] claude_api` is on and that the gate reaches over a Unix socket. It asks for the air-gap level anew at every request and runs `ragon-search` or `ragon-fetch --public-only`: a fetch reaches public addresses only and does not go through a proxy, and the domain lists are checked before each request of a fetch, redirects included. Four programs run at once; sixteen more requests wait, for at most 30 s, and the rest are answered `too_many_requests`. A program whose client has gone is ended. The log has the kind of a failure, never what was searched or read. One request takes at most ten answers of the engine, and a turn that still searches then ends in `pause_turn`. A fetched page reaches the model as text, cut at 20,000 characters, or at four characters for each of `max_content_tokens` up to 100,000. A search result's `encrypted_content` is packed, not encrypted, and is read back when a client returns it.
- **CL-46.** Other server tools (code execution, the tool search tool, the MCP connector) are left out of the tools the model is offered, and `ragon-compat` names them (C0.7); the model answers without them. Since the tool search tool is left out, tools marked `defer_loading: true` are offered to the model directly, as if the mark were absent.

---

## 6. System prompts, thinking and effort

### 6.1 System prompts

`system` as a string or as text blocks is the engine's system message; the node adds nothing of its own to a Messages request (no Ragon prompt is prepended, unlike `ragon`'s own sessions).

### 6.2 Thinking

- **CL-26.** The current form, `thinking: {type: "adaptive"}` with the effort of §6.3, leaves the depth of reasoning to the model under that effort; this is the main path, the one current Claude clients send **[?]**. The older form `{type: "enabled", budget_tokens}` is served for the requests that send it: reasoning on, stopping within 5 % of the budget or 64 tokens past it, whichever is larger, then the answer. `{type: "disabled"}` switches reasoning off. `thinking.display` (`summarized`, `omitted`, `updates` **[?]**) is served as far as the node can: `omitted` returns the block with empty text and a signature over that empty text (the signature always covers the text as sent, CL-27), so omitted reasoning is not restored when the block comes back; the other values return the full reasoning, and `ragon-compat` names the mapping. The `between_tools` type **[?]** is mapped to adaptive thinking between tool calls. An absent field leaves the served model's default.
- **CL-27. Thinking blocks out:** the model's reasoning is returned as a `thinking` block before the text and tool use blocks of the turn, with a `signature` that is an HMAC of the block's text as sent to the client under a signing key shared by every node of the group (distributed by the primary with the group's other secrets, rotated monthly, the previous key accepted for a week), so a session moved to another node of the group (CL-33) still verifies. **Thinking blocks in:** a thinking block sent back in an assistant turn is checked against those keys; a block whose signature does not verify (forged, changed, or signed with a key older than the week of grace, as when a session is resumed long after) is dropped before the model sees it and named in `ragon-compat`, so a resumed session goes on (C0.7), and `redacted_thinking` blocks are accepted and dropped (the node never produces them). Interleaved thinking between tool calls is served as the model does it.
- **CL-28.** Thinking with a forced tool choice is refused where the reference refuses the combination **[?]**.
- **CL-26 to CL-28 as built (row CA5):** `model_gate_claude_thinking.py` and `model_gate_claude_keys.py`. The budget goes to ragon-serve as `thinking_token_budget`; an engine that keeps none has `thinking.budget_tokens` named as ignored, and its model entry says `enabled` is not supported. A tool that is forced without `enabled` thinking is called without reasoning. An absent field leaves the served model's default, so its reasoning comes back as a block. A signing key signs for 30 days and is accepted for 7 more. **The group's keys are the primary's**, in its gate's `runtime` folder. A node with the Messages API on names the ids of those it holds in its report to the primary (`thinking_keys`), and the primary sends what differs with its next question, over the link's mutual TLS (`ragon-thinking-keys`), so a new key is at every node within two checks, 6 s. The node signs with the group's newest key and still accepts blocks it signed with its own before. It wipes the group's keys when its certificate is gone, and then signs with its own again. A primary whose Messages API is off hands nothing over, and a node that leaves goes on without the group's earlier thinking, which `ragon-compat` names.

### 6.3 Effort

`output_config.effort` takes the five documented values `low`, `medium`, `high`, `xhigh` and `max` **[?]**, needs no beta header, and maps onto the model's reasoning budget: `max` leaves the model's default, each lower value a smaller budget. Row CA4 picks the budgets on the node's quality set so that the mean reasoning length and the score rise with each level and no level's score falls more than the spread below the next; the budgets go into the model registry. Said plainly in the docs: effort changes how long the node's model thinks, not which model answers. `output_config.format` (structured output) is served by the grammar of CL-23.

**As built (row CA5):** the value goes to the engine as `reasoning_effort`, and the served model's chat template maps it onto the levels it was trained with (`high` and `max` are its `xhigh`, an absent effort its `medium`). The measured budgets above are still owed by CA4; until then two values can give the same depth. With `disabled` thinking the effort is named as ignored.

---

## 7. Headers, versions and errors

### 7.1 Headers

| Header | Handling |
|---|---|
| `x-api-key` | sign-in (§8) |
| `Authorization: Bearer` | sign-in (§8) |
| `anthropic-version` | both documented versions are accepted, `2023-06-01` and `2026-10-21` **[?]**, and requests are validated per version: under `2026-10-21` the fields that version refuses (`temperature`, `top_p`, `top_k`, a `document` block in an assistant turn, a user `text` block with `citations` **[?]**) are refused as the API refuses them; an unknown version is refused with `invalid_request_error`; a missing one is read as `2023-06-01` (more lenient than the API, said in the docs) |
| `anthropic-beta` | §7.2 |
| `request-id` (answer) | set on every answer, also inside error bodies as the API does **[?]** |
| `retry-after` (answer) | set on 529 answers (an engine starting, the memory guard, the accounts service; CL-30), from the expected wait; a benchmark hold is a 403 without it |
| `ragon-served-model` (answer) | the model that answered (CL-15) |
| `ragon-compat` (answer) | the fields, block types, tool types and beta names of the request that were ignored or mapped, as `ignored=a,b; mapped=c,d`; absent when none (C0.7) |
| rate-limit headers of the API | not sent: there are no limits by default (C0.17); a client reading them sees none |

### 7.2 Beta headers

Every beta name the reference lists is in a table in `model_gate_claude_betas.py` with one of: *served* (prompt caching, interleaved thinking, fine-grained tool streaming, the token-efficient tools beta, the long-context beta up to the node's own context), *ignored* (betas that only change pricing or limits, and betas of features the node lacks: files, code execution, computer use, the MCP connector, context management **[?]**), each named in `ragon-compat`. An unknown beta name is ignored, named the same way and logged, so a newer client keeps working (C0.7).

### 7.3 Errors

- **CL-29.** Every error body is `{type: "error", error: {type, message}, request_id}` with the API's HTTP status per type: `invalid_request_error` `400`, `authentication_error` `401`, `billing_error` `402` **[?]** (never produced: the node bills nothing), `permission_error` `403`, `not_found_error` `404`, `conflict_error` `409` **[?]**, `request_too_large` `413`, `rate_limit_error` `429`, `api_error` `500`, `timeout_error` `504` **[?]** (an engine request that runs past the gate's limit), `overloaded_error` `529`.
- **CL-30. The gate's own refusals in Claude's shape:** an engine that is starting, the host-memory guard's `host_memory_low` and the accounts service being briefly unavailable (the gate's `accounts_unavailable`) are answered `overloaded_error` with status 529 and `retry-after`, since Claude clients retry that status and these pass in seconds to minutes (an engine start takes minutes), with `retry-after` carrying the expected wait. A benchmark run holding the model gate lasts hours, so it is answered at once with `permission_error` 403 and a sentence saying the node is reserved for a benchmark run until about which time and how to let requests through, which clients show instead of retrying. A body over the node's cap is `request_too_large`.
- **CL-29 as built (row CA7):** every error also has `x-should-retry`, which the vendor's SDKs follow: `true` for `rate_limit_error`, `api_error`, `timeout_error` and `overloaded_error`, else `false`. The first two and the timeout come from the engine; the gate itself limits no rates. A route of the API that the node lacks (§12) is refused in this shape when the request has the `anthropic-version` header; without it the request is another client's and goes on as before.

---

## 8. Sign-in, the primary and the internet

- **CL-31. The node's accounts and keys.** `x-api-key: sk-ragon-…` and `Authorization: Bearer <sk-ragon- key or access token>` are both accepted and checked exactly as the OpenAI routes check them (AUTH §13, §5); a service account's key works as on the OpenAI routes. The Messages routes always need a credential, also on a node whose OpenAI routes still answer older clients without one (`auth_enforce`, AUTH §5): no older client calls them. A credential from another machine is taken over HTTPS only, and a node without a certificate serves these routes to itself alone. A missing or wrong credential is `authentication_error`; a key barred from the model (AUTH) is `permission_error`.
- **CL-32. Keys for Claude clients** are ordinary `sk-ragon-` keys; `ragon claude` (§9) creates one with the name `claude-code-<machine>` the first time and keeps it in the user's config, never in a repository.
- **CL-47. Per-key usage (C0.17).** The gate counts requests, input tokens and output tokens per key and per day, on the Claude and the OpenAI routes alike, and the Admin UI's keys page shows them; there is no limit by default, and the counts never leave the node. The engine reports a stream's usage only when it is asked to, so the gate asks and keeps the report from a client that did not ask. When a client leaves before the report, the gate counts an estimate from the text it saw, three bytes to a token. The counts are written within a second or so, tried again after a failed write, and written once more when the gate is stopped.
- **CL-33. The primary's endpoint** proxies `/v1/messages` and `/v1/messages/count_tokens` like the other `/v1/*` routes (SINGLE_ENDPOINT §2), sticky by a session key: the hash of the observed `x-claude-code-session-id` header (§10.1, Local client observations) when present, else the hash of `metadata.user_id`. The nodes get an opaque hash, never the name the client sent. A request that names no session has no home node (FRONTDOOR §3 rule 3, A65) and goes to the node with the most room. Native macOS and Windows primaries, paired-node coverage, real-session proof and turning the switch on by default are specified in §16 (#5247).
- **CL-34. Not on the public page.** The model routes stay on the node's model port and the overlay; the public web UI's listener (PUBLIC_WEB) does not serve `/v1/*`, so these routes are not reachable from the internet unless the user exposes the model port, which the docs advise against.
- **CL-50. Air-gapped (C0.11).** At `/airgapped on` the Claude routes accept a connection from loopback and the local network only; one that arrives any other way (the remote-access overlay included) is answered `permission_error` with a sentence naming the level. The gate asks the node's accounts service for the level on each request that comes from elsewhere; a level that cannot be read counts as `on`.

---

## 9. Claude Code and the Agent SDK against a node

### 9.1 What Claude Code needs

What Claude Code needs **[?]** (each checked in row CA0 against the current release of Claude Code and its gateway documentation):

| Need | What the node and Ragon do |
|---|---|
| A base URL serving `/v1/messages` and `/v1/messages/count_tokens`, with the version and beta headers passed through | CL-1, §7 |
| A credential: `ANTHROPIC_AUTH_TOKEN` (sent as Bearer) or `ANTHROPIC_API_KEY` (sent as `x-api-key`) | CL-31 |
| Trust in the node's certificate | the node's CA through `NODE_EXTRA_CA_CERTS`, which Claude Code reads whether it runs on Node.js or as its native build **[?]**; for the Python SDK and Python apps `SSL_CERT_FILE` as well; `ragon claude --env` prints both |
| Model names: `ANTHROPIC_MODEL`, the per-tier defaults for the opus, sonnet and haiku aliases, and the small fast model for background calls (`ANTHROPIC_SMALL_FAST_MODEL`, deprecated in favour of the haiku default **[?]**, both set) | a name Claude Code treats as able to think and take effort: if CA0 finds that Claude Code sends no thinking or effort fields for a non-Claude name such as `ragon` **[?]**, `ragon claude` sets a Claude model name, which the node serves by C0.6, so §6 is used; background calls (titles, summaries) go to the same model and count in the node's load |
| Its context window, which it assumes from the model name **[?]** | the setting Claude Code offers for it, set to the node's context, and the model list's `max_input_tokens` (CL-17); where neither is read, the node's "prompt is too long" error in the API's exact shape lets Claude Code compact and retry **[?]**; the output-token limit and the API timeout settings **[?]** are set from the node's limit and its prompt-reading speed, so a long prompt read is not cut off |
| Web fetch on the client | Claude Code's own fetch tool may first ask the vendor about a domain **[?]**; `ragon claude` sets the setting that skips that check, and the egress case of CL-44 catches it if the setting is missing |
| No traffic to the vendor | `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1` (no telemetry, error reports, update checks) and `CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL=1` (without it an interactive session of 2.1.355 fetches the vendor's plugin marketplace even with the first one set); the egress case of §10 checks that the session talks to the node only |
| Thinking and effort fields | §6: mapped, not ignored |
| Prompt caching breakpoints | accepted (§3.1) |
| Parallel tool calls | CL-24 |

- **CL-36. `ragon claude` (C0.9).** One command starts Claude Code pointed at the node: the base URL of the primary, the node key of CL-32, the node's CA file, the model names, the context setting and the traffic switch of C0.10, set in the environment of that one session; it changes no file of Claude Code's, and its first line says what §0.1 says. Arguments after `ragon claude` go to Claude Code unchanged, so `ragon claude -p "…"` works. A button in the desktop app and in `ragon web` ("Open Claude Code on this node") runs the same command in a terminal. `ragon claude --env` prints the same settings for the user's shell (POSIX shells and PowerShell) for SDK apps, which take them from the environment. An IDE extension started from the desktop does not inherit a shell's environment **[?]**, so `ragon claude --settings` writes the same block into the `env` section of Claude Code's user settings file **[?]** after showing the change and asking; it is the only time Ragon writes a Claude Code file, and only on that command.
- **CL-35. Installing Claude Code (C0.9).** When Claude Code is missing, `ragon claude` asks once ("Claude Code is not installed. Install it with Anthropic's official installer? It downloads from Anthropic."), remembers the answer in the user's config, and on yes runs the vendor's official installer from its fixed address; on no it says how to install it by hand. At `/airgapped on` it does not offer the install and says why. Ragon never ships, bundles or patches Claude Code. Said plainly: the install downloads and runs the vendor's code from the internet, once, after the user's yes; it is the only vendor traffic Ragon ever starts, and it is outside the session's egress audit.
- **CL-51. The trade-mark risk, stated.** RAGON_CLAUDE §2.4 reads the vendor's terms as forbidding the vendor's names as part of another product's or feature's name. The command name `ragon claude` and the button's label are the owner's choice (C0.9); the docs describe them as starting the user's own Claude Code, and the name is not reversed here.
- **CL-37. The Agent SDK** (Python and TypeScript) runs Claude Code underneath and takes the settings from its environment (`ragon claude --env`); whether it also reads the settings file of `--settings` by default is checked in CA0 **[?]**; the smoke of §10 runs one agent loop with each.
- **CL-38. What Claude Code keeps.** Pointed at a node, Claude Code keeps its own settings, skills, plugins, hooks and subagents, all client-side and unchanged. The one exception is `ragon claude --settings` (CL-36): when the user asks for it, it shows the change, asks, and writes only the `env` block of Claude Code's user settings.

### 9.2 Ragon's own agent takes over Claude Code's files (C0.13)

Set `[features] claude_takeover = true` in the user's `~/.config/dreamference/config.toml` to read Claude Code project files in the default terminal interface. The feature starts off, and a project's config cannot enable it. Repository rules and a repository's own settings hooks require project trust; the user's own and the managed hooks run in every folder, trusted or not. The project is the session's directory, so `-C` is honoured for every reader. A repository's command hooks also retain the native hook approval. At `/airgapped on` every settings hook is skipped, and the session says so at its start and when the level is set. On Windows, where these hooks and the permission rules cannot be enforced yet, the switch reads none of the files and the session says so. Use `ragon compat doctor` to inspect the readers.

- **CL-52. Project instructions:** `CLAUDE.md` (project, user and local scopes as Claude Code reads them) is read beside `AGENTS.md`, both in the prompt: `AGENTS.md` first, then `CLAUDE.md` (DEFAULT, open point P7), under the shared project-doc size budget. A project the user marked `untrusted` contributes neither. Trusted projects also contribute Markdown rules from `.claude/rules/`. A rule with `paths` frontmatter includes its path scope in the session instructions.
- **CL-53. Slash commands, skills and plugins:** `.claude/commands`, `.claude/skills` and plugins already on disk (`.claude-plugin/plugin.json`) appear as Ragon's slash commands and skills, through the compat mode's readers; nothing is fetched from a marketplace. A plugin counts when `~/.claude/plugins/installed_plugins.json` records it for the user or for this trusted project and `enabledPlugins` in Claude Code's settings files switches it on (a project's settings only when the project is trusted; the managed file wins). Its skills are linked as `from-claude-plugins` and switched with the `claude` skill source; its commands and skills are typed as `/plugin:name`, where `${CLAUDE_PLUGIN_ROOT}` becomes the plugin's folder. A plugin's hooks, MCP servers, agents and language servers are not used. `ragon compat doctor` lists the plugins and what was left out.
- **CL-54. Hooks:** the hook events Codex shares with Claude Code run the user's hook commands with the documented input and output, through the compat mode's translation; an event Ragon lacks is listed by `ragon doctor`, not silently skipped.
- **CL-55. Permission settings:** `permissions.allow`, `ask` and `deny` rules become Ragon's approval rules; a rule never widens Ragon's sandbox or air-gap level beyond what the user set in Ragon, and Claude Code's bypass mode is not taken over as Full Access (DEFAULT, open point P8).
- **CL-56.** `--compat off` (and `ragon_compat = "off"`) turns the takeover off for a user who wants `AGENTS.md` only.

---

## 10. The conformance suite

- **CL-39. Built from the public API reference only.** For each documented route, request field, content block, stream event, delta kind, header, beta name, stop reason and error type, one or more cases, each with the reference section it comes from. The case list is a checked-in table (`tests/claude_api/cases.toml`), so a reference change shows as a diff. No call to the vendor is made to build or run it (DEFAULT, open point P6 asks whether recorded vendor answers may be added as fixtures).
- **CL-40. Three clients:** raw HTTP (exact bytes, headers and event order), the official Python SDK and the official TypeScript SDK (each parses the node's answers with its own types; a parse failure is a failed case).
- **CL-41. Two layers:** against a stub engine in the gate's own test run (fast, every commit; the gate's tests stay off the real machine as every test does), and against the real engine on a node (the gate run of §11).
- **CL-42. A case passes** when the answer has the documented shape and the documented meaning: a tool call's input matches its schema, a stop sequence is reported, a forced tool is called, a thinking block verifies on the way back, an error has the right type and status. A case for a feature the node lacks passes when the request is answered and `ragon-compat` names the feature as its case says (C0.7); a case for a route §12 lists passes when it is answered `not_found_error` naming the route.
- **CL-39 to CL-42 as built (row CA10):** `tests/test_claude_conformance.py` puts every Claude row of [CA0's table](../tests/fixtures/gate_ca0/cases.tsv) to the real gate over raw HTTP, against a stub engine, in the normal test run. [cases.toml](../tests/claude_api/cases.toml) says how each group of rows is asked and what must be seen. It is red when the table, these rules and the node disagree, or when a row has no rule. A gap is listed there with today's answer and the tracker issue that closes it, and either answer passes, so that closing a gap breaks nothing. Two of the three clients, the vendor's SDKs, are in `tests/test_gate_vendor_sdks.py`; the OpenAI rows belong to row CA8. **Against a node:** `RAGON_API_KEY=... python3 scripts/claude_conformance_node.py` in a checkout puts the same rows to a running node with the switch on, over HTTPS (`--url`, `--ca`; a loopback node hands out its own CA), and then checks with the real model that a forced tool gets a fitting input, a token limit and a stop sequence are reported, a thinking block verifies on its way back, and the token count of 100 prompts is the engine's own. It changes nothing on the node, asks about 2,000 short requests, and exits 1 when anything disagrees. A field whose effect cannot be seen from outside, and an answer a healthy node does not give on demand (an engine failure, a benchmark run), is counted as "not seen here" with its reason, never as agreeing; the stub run covers those. Still owed: a recorded run on a node of each platform (§11).
- **CL-43. The Claude Code smoke session:** a scripted session started by `ragon claude` (`ragon claude -p` with a fixed prompt, and an interactive session driven in a terminal multiplexer), and one session in Claude Code's VS Code extension with the settings written by `ragon claude --settings` (C0.5, CL-36), on a small repository: read files, edit one, run its tests, fix a failing test, handle a tool error, use a subagent, use web search through the node, run long enough to compact once, and end with the tests green. Plus one Agent SDK loop in Python and one in TypeScript. Each run records the routes called, any non-200 answer and the network connections of Claude Code's own process (only the node, CL-16). The JetBrains plugin runs the same scripted session with the same settings, since C0.5 names Claude Code's IDE extensions; it fits inside CA11's size.
- **CL-44. The egress cases:** the smoke session under the egress audit's tracer on the client shows connections to the node only, with the traffic switch set; and the node's gate and engine under the same tracer during the whole conformance run show no connection beyond loopback and the sidecars' own allowed fetches, so no Claude name ever reaches the vendor (CL-16, C0.12).
- **CL-43 and CL-44 as built (row CA11):** `tests/test_gate_claude_sessions.py` runs the released terminal client (one prompt, an interactive session with `/compact`, and started by `ragon claude`), one loop of each Agent SDK, one session in the VS Code extension and one that the JetBrains plugin opens in IntelliJ IDEA, through the real gate, against a recorded engine and under `strace`. In the two IDEs the settings come from the user's settings file, and the rule on connections covers Claude Code's own processes, not the IDE's; the JetBrains session also talks to the plugin's server on the same machine. The sessions started by `ragon claude` need a built launcher: the workflow job `claude-sessions` takes one from the run named in its input `ragon_run`. Web search is not in it. [sessions.toml](../tests/claude_sessions/sessions.toml) names what each waits for, and lists every session with a real model as not yet run.

- **CL-48. The public conformance table (C0.15).** Each release's gate run writes one table of every route and feature of both APIs (from the case tables of §10 and §10.5) with *pass*, *mapped* or *not supported* per node platform; the docs site publishes it beside the release notes, generated, never edited by hand.

### 10.1 CA0 case inventory

Use [cases.tsv](../tests/fixtures/gate_ca0/cases.tsv) and [scopes.tsv](../tests/fixtures/gate_ca0/scopes.tsv) as input to the adapter and gate tests. Each row has a vendor, case kind, case identifier, target disposition, and one or more scope IDs. Expand a row once per scope ID. A scope names the HTTP method and path, an OpenAPI component, a shared HTTP contract, a stream event, or a recorded client. The identifiers preserve request/response direction and distinguish standard and beta operations. OpenAI field identifiers use schema paths, including union branches. Follow `ref` entries to the named component. Response headers have a row in the scope that declares them: a component's header is reached through the `ref` entry of the operation and status, and an inline header also has a row with its status in the path. The Claude reference writes a type out once per page and only names it afterwards. A type that only its resource page defines, as a list of values, gets those values wherever an operation names it. The inventory repeats the type's fields at each place, and ends a type nested in itself at its own row. On unsupported Claude routes, a named block shares its field rows through the nearest `<Type>` in the path. Arbitrary maps, such as a tool's input schema, have a row for the map itself.

| Target | Adapter test expectation |
|---|---|
| works | Assert the documented wire shape and semantics. |
| partly | Assert the row's local mapping or limit. For a mapped or ignored request feature, assert the corresponding `ragon-compat` entry. |
| not supported | For an entire route, assert a vendor-shaped 404. For an optional feature within a supported route, check the ignored-feature behavior in §3.1 or §10.5, subject to version-specific validation. For a hosted-only error or response field, check the local equivalent or omission. |

The dispositions describe the target for CA1–CA10, CA16 and CA17. CA17 covers embeddings, transcriptions and speech. Billing, organization administration, hosted agents and other vendor-side services have unsupported route entries. Platform proof belongs to CA13. With the adapter switch off, the existing node front behavior is the baseline. CA0 ships data and tests and has no switch of its own.

#### Public reference snapshots

- Claude's [API reference](https://platform.claude.com/llms-full.txt) supplies the direct and published alternate API operation and field inventory. The [errors](https://platform.claude.com/docs/en/api/errors), [shared error schemas](https://platform.claude.com/docs/en/api/$shared#error_details), [rate-limit headers](https://platform.claude.com/docs/en/api/rate-limits#response-headers), [versions](https://platform.claude.com/docs/en/api/versioning), and [streaming](https://platform.claude.com/docs/en/build-with-claude/streaming) pages supplement shared and streaming cases.
- OpenAI's [published OpenAPI snapshot](https://github.com/openai/openai-openapi/blob/bcebb19ea6f419e0aa129b54b0ee1079017536e7/openapi.yaml) supplies operations, shared schemas, and event types. The [error guide](https://developers.openai.com/api/docs/guides/error-codes) and [rate-limit headers](https://developers.openai.com/api/docs/guides/rate-limits#rate-limits-in-headers) add shared HTTP cases.
- Both sources were read on 2026-12-22 UTC. [The inventory builder](claude-api/build_case_inventory.py) takes the source directory, destination directory, and recorded request fixture. It expects `claude-full.txt`, `claude-errors.md`, `claude-shared.md`, `claude-limits.md`, `claude-stream.md`, `openai.yaml`, `openai-errors.md` and `openai-limits.md`. It reads those files locally and records their addresses, sizes and SHA-256 digests in [sources.tsv](../tests/fixtures/gate_ca0/sources.tsv). When a rebuild changes the case tables and leaves `sources.tsv` as it was, the builder changed; when a digest changes, the published reference did. The case tables carry identifiers and dispositions without carrying reference prose.

#### Local client observations

[The request fixture](../tests/fixtures/gate_ca0/requests.json) records requests to a loopback stub from released packages, with isolated homes and a network namespace that contains only loopback. It records methods, paths, query keys, header names, allowlisted public header values and JSON structure. Auth values, IDs, model names, prompts and other JSON string and numeric values are excluded. Streaming flags are retained. The API SDK probes exercised plain, streamed and tool-definition requests. The stub supplied synthetic responses and the tools were never executed.

| Clients | Observed requests |
|---|---|
| Anthropic Python 2.24.0 and TypeScript 1.24.0 | Messages, count tokens and models. Both sent `Authorization` and version `2026-10-21` with the supplied synthetic API key. |
| Claude Code 2.1.355 and Claude Agent SDK Python 0.2.202 / TypeScript 0.3.355 | Streamed Messages with `beta=true`, `x-api-key`, version `2023-06-01`, and `x-claude-code-session-id`. The requests included `thinking`, `output_config` and `context_management`. The separate served model ID was accepted by all three one-turn probes. |
| OpenAI Python 3.74.1 and TypeScript 7.80.0 | Responses, Chat Completions and Models with `Authorization`. |
| Codex CLI 0.179.0 | Streamed Responses via a custom provider configured for HTTP SSE. The request included `tools`, `tool_choice`, `reasoning`, `include`, `store` and `prompt_cache_key`. The request carried `session-id` and `thread-id` header names. |

For CA7, the current-version sampling parameter rejection applies to `temperature`, `top_p` and `top_k` even though older clients can send them. The 2026 version also rejects assistant-turn document blocks and nonempty citations in user text. The 2023 client still needs its own validation cases. [Claude version differences](https://platform.claude.com/docs/en/api/versioning#version-history)

For CA8, distinguish credentials by both supported auth header forms and distinguish the Claude Models API by version. The current Anthropic SDKs use bearer auth in this capture, while the terminal path uses `x-api-key`. The session header in the terminal fixture provides the CL-33 session key candidate.

These probes cover local Linux terminal/API requests. IDE sessions, client-side TLS, WebSocket transport, engine capabilities, model selection for CA17, and cross-platform gate behavior require their corresponding later rows.

### 10.5 The OpenAI half of the claim (C0.14)

- **CL-57. OpenAI SDK apps:** a case table built the same way from OpenAI's public API reference for the routes the node serves (chat completions and responses, with streaming, tools, structured output and images), run with the official Python and TypeScript SDKs; a feature the node lacks is ignored or mapped and named in `ragon-compat`, as on the Claude side.
- **CL-58. The unmodified upstream Codex CLI** of the same release Ragon is built from, pointed at a node by its documented provider settings, runs the smoke repository of CL-43 to green tests.
- **CL-59. The client smokes of the gate** are those of the clients Ragon supports: Claude Code (§11 item 2) and the upstream Codex CLI (CL-58); a failure holds the release like any gate case. Cline, Continue and OpenHands are not in the gate from 0.9.13, which removes their runners ([RAGON_CODEX §9](./DREAMFERENCE_RAGON_CODEX.md#9-supported-client-boundaries-after-bundled-runner-removal); default for the owner).
- **CL-60. Embeddings and audio (C0.14):** `/v1/embeddings` is served by a small local embedding model, `/v1/audio/transcriptions` by the speech-to-text sidecar the node already runs for voice, and `/v1/audio/speech` by a small local text-to-speech model, each a sidecar beside the main model under the node's memory budget (host safety), started by `server start` and proxied by the gate; the models are chosen in row CA0 by licence, size and quality, and named in the docs. Where a platform cannot run a sidecar yet, the route answers the API's error shape with a sentence naming the platform, and the gate case for that platform fails until it can.
- **CL-60 as built so far (row CA17, the part without a GPU):** behind the same switch `model_gate_api_services.py` answers the three routes under the rules of §8 (air gap, HTTPS, a key of its own, one request counted per key) and passes them to a program on the node's loopback, without the caller's credential. Speech to text is the sidecar of `ragon-admin voice start`: the request's `model` becomes the served one, named in `ragon-compat` and `ragon-served-model`. Embeddings and text to speech are two CPU containers that `server start` creates on a Linux node (`api_sidecars.py`), both from the speech-to-text image: `dreamference-embeddings` (port 8201) runs `dreamference/chat/embedding/` with the document index's `snowflake-arctic-embed-m-v2.0` (int8, Apache-2.0), `dreamference-tts` (port 8202) serves Kokoro-82M (Apache-2.0); the request's `model` becomes theirs too. Each has a hard cap of 2 GiB without swap, set aside by the pre-load memory check. On an air-gapped node `server start` creates the embedding service without pulling its image, and does not create text to speech, which fetches its model from the internet; one that already runs stays. Of the caps, the embedding service's follows a measured peak of 1,556 MiB at its longest text (2,048 tokens), text to speech's one of 1,269 MiB for a text of 4,000 characters and 1,844 MiB for two at once; three such texts at once pass the cap and end the container, whose restart policy starts it again. Both speech models reach their server's cache whole or not at all (`speech_model_fetch.py`), so until then the answer is the 503 that names the missing model. Where the owner names a port (`embeddings_port`, `speech_port` under `[api_services]`), that service is used instead and `model` stays as sent. On macOS and Windows the refusal names the platform. Without a service the answer is a 503 with `service_unavailable`. All refusals have the shape of OpenAI's API; a service's own status passes when it is about the caller's request, else it is a 502. `tests/test_gate_api_services.py` puts every row that CA0's table has for the three routes to the gate, against stand-in services. `tests/test_api_sidecars.py` covers their start with the node. Open: the two services on macOS and Windows, and the run on an installed node.

---

## 11. The gate: what "fully compatible" means for the release

**RG-11 in RELEASE_0911_PLAN (C0.8).** On every node platform (DGX Spark, Linux AMD, Windows AMD, Windows RTX, Linux RTX, macOS), against a node of that platform serving its default model:

1. every case of the Claude conformance suite (§10) and of the OpenAI one (§10.5) passes, where a case passes also when the feature is ignored or mapped as its case says and named in `ragon-compat`;
2. the Claude Code smoke session (terminal, VS Code extension and JetBrains plugin) and both Agent SDK loops pass, from a Linux, a macOS and a Windows client in turn;
3. the upstream Codex CLI smoke passes;
4. the embeddings and audio routes answer their cases;
5. the egress case shows Claude Code started by `ragon claude` talking to the node only (C0.10);
6. Ragon's agent passes CA19's takeover tests (§9.2) on Linux, macOS and Windows clients;
7. the public conformance table is generated from that run (CL-48).

A case that fails on one platform fails the gate; there is no per-platform exception list. The docs and the tagline's claim follow the gate: if RG-11 is not green, 0.9.11 does not ship (the owner's rule that the date moves, Q3).

---

## 12. Out of scope (0.9.11)

Whole routes, answered `not_found_error` in the API's shape with a sentence naming the route:

- the Message Batches routes, the Files routes, the Skills routes, the Admin and usage-report routes of the Claude API;
- the OpenAI routes the node does not serve (fine-tuning, files, batches, assistants, images generation, moderation, realtime) **[?]** for the full list from CA0.

Features, accepted and ignored with `ragon-compat` naming them (C0.7), never run:

- citations, code execution, computer use, the tool search tool and the MCP connector (`mcp_servers`);
- the context-management beta's server-side clearing **[?]**;
- prompt-caching prices or cache lifetimes (the cache works, it is not billed or timed).

Not part of the claim:

- the Claude desktop, web and mobile apps (C0.5): they talk to the vendor's service only;
- per-key rate limits (C0.17: none by default) and their headers;
- serving these routes on the public web page (CL-34);
- any cloud model inside Ragon (C0.12) and any call from the node to the vendor; the one vendor download is the user-approved install of CL-35, made by the client machine, never by the node.

---

## 13. Platform table

| | DGX Spark | Linux AMD | Windows AMD | Windows RTX | Linux RTX | macOS |
|---|---|---|---|---|---|---|
| Messages, streaming, tools, count_tokens, models | yes | yes | yes | yes | yes | yes |
| OpenAI routes, embeddings, audio (§10.5) | yes | yes | yes (native sidecars, NODE_SIDECARS) | yes | yes | yes (NODE_SIDECARS) |
| Where the adapter runs | the gate container | the gate container | the gate as CA0 records **[?]** | the same as Windows AMD | the gate container | the gate as CA0 records **[?]** |
| Images | yes (ragon-serve `vision`) | yes, with 0.9.11's AMD image input (C0.16) | yes, the same | where its engine serves images (RTX_NODES) **[?]**, else the refusal of CL-20 | the same as Windows RTX | yes, with 0.9.11's Mac image input (C0.16) |
| Thinking and effort | yes | yes | yes | yes | yes | yes |
| Web search and fetch server tools | yes, through the node's sidecars | yes | yes (NODE_SIDECARS) | yes | yes | yes (NODE_SIDECARS) |
| Gate run (§11) | yes | yes | yes | yes, when its box is owned and enrolled | yes, when its box is owned and enrolled | yes |

Clients (Claude Code in the terminal and its IDE extensions, the Agent SDK, the official SDKs of both APIs, the upstream Codex CLI): Linux, macOS and Windows.

---

## 14. Open points (each with its default)

| Point | Default | Other option and its cost |
|---|---|---|
| P1 (Q125) Claude model names | ANSWERED: every Claude name accepted, the node's model serves, the answer says which (owner answer C-2 of 2026-12-08; CL-15) | |
| P2 (Q126 of 2026-12-08) image URLs | fetched by the node under ragon-fetch's rules, refused at `/airgapped on` (CL-21) | base64 only: clients that send URLs fail; no egress from the node for images |
| P3 (Q127) the Claude apps and the claim | ANSWERED: Claude Code (terminal and IDE), apps on the API and SDKs, and the takeover; the desktop app not chosen (owner answer C-1 of 2026-12-08; C0.5) | |
| P4 (Q128) parallel tool calls | allowed unless the request disables them, as Claude does (CL-24); the smoke session measures the node model's calls | one call per turn as on the OpenAI routes: slower sessions, but the engine's tested default |
| P5 (Q129) web search and fetch as server tools | served through the node's sidecars (CL-45), in the spirit of "do the best possible" (C0.7) | ignored with `ragon-compat`: Claude Code's web search returns nothing against a node |
| P6 (Q130) recorded vendor answers as fixtures | no: the suite is built from the public reference only, no vendor account or call | yes: one recording run against the vendor with an owner-provided key from a development machine, never from a node; closer shapes, but a vendor account and traffic |
| P7 (Q131) the order of `AGENTS.md` and `CLAUDE.md` when both exist | both read, `AGENTS.md` first (CL-52) | `CLAUDE.md` only when present, as Claude Code does: a repository's `AGENTS.md` is then unread |
| P8 (Q132) Claude Code's permission settings in Ragon | rules taken over as approval rules, never widening Ragon's sandbox or air-gap level; Claude Code's bypass mode not taken over (CL-55) | taken over as they are, bypass included: a repository's `.claude/settings.json` could switch Ragon to Full Access |
| P9 (Q136) the takeover in the default mode or in the compatibility mode only | the default mode, a repository's hooks and permission rules applied only after the user trusts the repository once (§9.2) | the compatibility mode only (`ragon --compat claude`, built): CA19 shrinks to about 1 agent-day of docs, and a user of the default mode gets `AGENTS.md` and the linked skills only |

Also stated, not asked: a benchmark hold answered `permission_error` 403 at once instead of 529 (CL-30), a `ping` every ten seconds (CL-7), a missing version header read as the oldest one (§7.1), the `model` field falling back to the sent name for a client that needs it (CL-15).

---

## 15. Rows

Sizes are agent-days **[E]**. Box classes: *Linux build host*, *DGX Spark lane box* (engine rows, by day), *every node platform* (the gate runs of §11), *clients* (a Linux, a macOS and a Windows machine).

| Row | What | Depends on | Size | Box | Model class |
|---|---|---|---|---|---|
| CA0 | [Case inventory and local client evidence](#101-ca0-case-inventory). Phase 0: the Claude reference read into the case table (§10) with each field's verb; the requests the current Claude Code, its IDE extension and the Agent SDK send, captured against a recording stub on loopback (no vendor traffic); the gate's form on macOS and Windows; the engines' tokenize, argument streaming, thinking budget and cached-prefix reporting; the embedding and text-to-speech models chosen; every **[?]** settled | – | 3 | Linux build host, a Mac and a Windows client | strongest |
| CA1 | The adapter core: validation, the mapping of §3.1 and CL-6, documents (CL-49), the answer, stop reasons, usage, model names (CL-15), the model list in both shapes, `ragon-compat` | CA0 | 5 | Linux build host | strongest |
| CA2 | Streaming (§3.2): the events, the deltas, errors in a stream, cancellation | CA1 | 3 | Linux build host | strongest |
| CA3 | Tools (§5.1 to §5.3): definitions, the grammar mapping, `tool_choice`, parallel calls, tool results, the client-tool types | CA1 | 3 | Linux build host | strongest |
| CA4 | Engine rows (§4.3) in ragon-serve and the native macOS and Windows engines: the tokenize route, argument streaming, the thinking switch and budget, the matched stop sequence, the cached-prefix count; the effort mapping's budgets measured | CA0 | 6 | DGX Spark lane box, the Mac and Windows boxes | strongest |
| CA5 | Thinking and effort in the adapter (§6.2, §6.3): blocks out and in, the group's signing key and its rotation, interleaved thinking | CA1, CA4 | 2 | Linux build host | strongest |
| CA6 | Images (§4.2): base64 and URL sources, in turns and tool results, the refusal on an engine without images | CA1 | 1.5 | Linux build host | mid |
| CA7 | `count_tokens` (§4.1), headers and versions (§7.1), the beta table (§7.2), errors, the gate's refusals as 529 and the benchmark hold as 403 (§7.3) | CA1, CA4 | 2.5 | Linux build host | mid |
| CA8 | Sign-in, the primary and the air gap (§8): both credential headers, keys, the sticky proxy of the new routes, the public page not serving them, local network only at `/airgapped on` (CL-50), per-key usage counted (CL-47) | CA1 | 3 | Linux build host, two DGX Spark nodes | strongest |
| CA9 | Server tools (§5.4): web search and web fetch through the node's sidecars, their blocks (streamed and not), limits and domains, `pause_turn`, the error form at `/airgapped on` | CA2, CA3 | 3 | DGX Spark primary | mid |
| CA10 | The Claude conformance suite (§10): the case table, the three clients, the stub-engine layer in the gate's tests, the real-engine runner | CA0 to CA9 | 4 | Linux build host | strongest |
| CA11 | Claude Code and the Agent SDK (§9, CL-43, CL-44): the scripted sessions in the terminal, the VS Code extension and the JetBrains plugin, the two SDK loops, the egress case | CA10, CA12 | 3.5 | a DGX Spark node and the three clients | mid |
| CA12 | `ragon claude` (CL-36, CL-35): the session settings, `--env`, `--settings`, the key, the ask-once install with the official installer, the traffic switch, the app's and `ragon web`'s button, the egress audit's case for it | CA8 | 4 | Linux build host, the three clients | mid |
| CA13 | The gate runs of §11 on every node platform, a gate for platforms that lack one first (CL-3) | CA10, CA11, CA14 to CA19, and a node of each platform enrolled: the Windows RTX and Linux RTX boxes are not owned yet (RTX_NODES), the Windows and macOS nodes come from their own specs | 4, plus about one box-day per platform | every node platform | mid |
| CA14 | Hard security review: sign-in on the new routes, the group signing key, URL fetching for images, the server tools' fetches, request size limits, the installer step, `--settings`, the takeover of permission settings and hooks | CA1 to CA9, CA12, CA19 | 2 | none | strongest |
| CA15 | Docs: "Use Claude Code and other Claude clients with a Ragon node", the OpenAI clients page, the §0.1 paragraph word for word, what is ignored and why, the release notes' lines | CA12, CA16 to CA19 | 1.5 | none | cheapest |
| CA16 | The OpenAI half (§10.5): the case table from OpenAI's reference with both SDKs (CL-57), `ragon-compat` on those routes, the upstream Codex CLI smoke (CL-58, CL-59) | CA0 | 7.5 | Linux build host, a DGX Spark node, the three clients | mid |
| CA17 | Embeddings and audio routes (CL-60): the embedding, speech-to-text and text-to-speech sidecars on every platform, their memory budget beside the main model, the gate's proxy, their cases | CA0 | 6.5 | DGX Spark lane box, the Mac and Windows boxes | mid |
| CA18 | The public conformance table (CL-48): generated from the gate run, published by the docs build | CA10, CA16 | 1.5 | Linux build host | cheapest |
| CA19 | The takeover in the default mode behind `[features].claude_takeover` (off by default, §9.2): `CLAUDE.md` beside `AGENTS.md`, commands, skills and plugins on disk, hooks, permission rules, the switch off; tests on a repository set up for Claude Code | – | 5 | Linux build host, a Mac and a Windows client | strongest |

About **71.5 agent-days [E]**, plus about six box-days for the gate runs and about four lane days for the engine and sidecar rows. The longest chain by the Depends-on column is CA0, CA1, CA3, CA9, CA10, CA11, CA13: about 25.5 agent-days. CA13 also waits for a node of every platform, so on the release's calendar RG-11 closes after the RTX boxes are owned and enrolled (RELEASE_0911_PLAN §2.5), not when the rows are done.

### 15.1 Acceptance

| Row | Accepted when |
|---|---|
| CA0 | the case table covers every route, field, event, header, beta name, stop reason and error type of the reference, each with its verb; every **[?]** of this spec is settled in writing with its source; the captured client requests are listed by field |
| CA1 | the stub-engine cases of §3.1 and §3.3 to §3.5 pass; an ignored field is named in `ragon-compat`; the gate's existing tests pass unchanged and CL-4's time bound holds |
| CA2 | the event-order, delta and `ping` cases pass with the raw client and both SDKs, zero response bytes while queued, `message_start` on engine acceptance, `ping` during prompt reading that lasts past the ping interval, and a normal HTTP error on admission refusal; a disconnect cancels the engine's request within one second; the primary's proxy passes events unbuffered |
| CA3 | a forced tool is always called with schema-valid input over a hundred seeded requests on the real engine; `none` makes no call; parallel calls follow `disable_parallel_tool_use`; each client-tool type's case passes |
| CA4 | each engine shows the five capabilities of §4.3 in its own tests (a tokenize count, argument deltas, the reasoning switch and a budget within CL-26's tolerance, the matched stop sequence, the cached count); the effort budgets are measured by §6.3's criterion and written to the registry; a quality night shows no change beyond the spread on DGX Spark |
| CA5 | adaptive thinking with each effort value and the older budget form answer as §6.2 and §6.3 say; thinking blocks round-trip, also after a session moves to another node of the group and across a key rotation; a changed block, a forged signature and a block signed with an expired key are dropped and named in `ragon-compat`; `disabled` produces no thinking block; CL-28's case passes |
| CA6 | base64 and URL image cases pass on an engine with images and are refused in the API's shape on one without; a URL image is refused at `/airgapped on` |
| CA7 | `count_tokens` equals the engine's prompt count for the same request on a hundred cases; both versions validate as §7.1 says; every beta name of the table gets its verb and its `ragon-compat` entry; every error type the node produces comes with its status and `request_id`; an engine start answers 529 with `retry-after` and a benchmark hold answers 403 at once |
| CA8 | both credential headers work with a key and a token; a bad one is 401 in Claude's shape; a Claude Code session stays on one node of a group; the public listener answers no `/v1/*` route; at `/airgapped on` an overlay connection is refused and a local one served; the usage counts match the engine's for a scripted session |
| CA9 | a search and a fetch run through the sidecars with their result blocks, streamed and not; `max_uses` and the domain lists hold; a loop at its limit ends with `pause_turn`; at `/airgapped on` both answer the error form of CL-45 |
| CA10 | the suite runs in the gate's test run on every commit and on a node by one command |
| CA11 | the Claude Code sessions end with the repository's tests green on each client OS, in the terminal, the VS Code extension and the JetBrains plugin; both SDK loops finish; the egress case shows the node only |
| CA12 | `ragon claude` starts Claude Code against a node on each client OS with no further setting, changes no file of Claude Code's (with `--settings`: shows the change, asks, writes only `env`), asks once before installing, and does not offer the install at `/airgapped on`; the button opens the same session |
| CA13 | RG-11 green on every node platform, the report per platform kept with the release |
| CA14 | findings fixed or ruled out in writing |
| CA15 | the docs build; the §0.1 paragraph appears word for word; no host name, address or person in the text |
| CA16 | every OpenAI case passes or is named in `ragon-compat` as its case says; the four client smokes end green |
| CA17 | each route answers its cases on every platform; the main model's sessions show no change in speed beyond the spread with the sidecars resident |
| CA18 | the table on the docs site equals the gate run's output for the release |
| CA19 | a repository set up for Claude Code works in `ragon` with no conversion: its instructions, commands, hooks and permission rules apply, hooks and rules only after the trust prompt has been answered; no rule widens the sandbox; `--compat off` reads `AGENTS.md` only |

---

## 16. Messages routes, native primaries, real sessions and default-on gate (#5247)

Owner ruling of 2026-12-28: the public sentence `"Fully compatible with Claude and Codex"` (`README.md:1`, `docs/index.md:10`, `website/src/definition.json:2`) stays, paired with the generated compatibility table (`docs/reference/claude-api.md`). This section specifies what stands between today's Linux-only, default-off adapter and serving real Claude Code sessions by default on DGX Spark, macOS and Windows.

### 16.1 What exists today

- **Linux gate adapter (default off):** `dreamference/vllm_server/model_gate_service.py:2103–2147` (`claude_api`), `dreamference/vllm_server/model_gate_claude_route.py:1–40`, `dreamference/vllm_server/model_gate_claude.py:1–35`, `model_gate_claude_stream.py`, `model_gate_claude_tools.py`, `model_gate_claude_thinking.py`, `model_gate_claude_access.py` and `model_gate_key_usage.py` serve `/v1/messages` and `/v1/messages/count_tokens` only when `NodeSettings.claude_api()` (`dreamference/node/node_settings.py:460–469`) reads `[features] claude_api = true` from `<HOME>/.config/dreamference/config.toml` (default `False`).
- **Launcher command (default off):** `ragon-rs/src/claude.rs:24–25,68–115,356–388` hides `ragon claude`, `ragon claude --env` and `ragon claude --settings` unless `[features] claude_api = true` is set in the user's `config.toml`.
- **Conformance and recorded sessions:** `tests/test_claude_conformance.py` and `tests/test_gate_vendor_sdks.py` test `tests/claude_api/cases.toml` against a stub engine; `tests/test_gate_claude_sessions.py` runs recorded client sessions on Linux; `tests/claude_sessions/sessions.toml:17–24` marks every real-model row (`[model]` for `linux`, `macos`, `windows`) `"not yet"`.
- **Three missing pieces:** (1) the product's pinned engine builds do not yet expose all five §4.3 abilities (tokenize route, streamed tool-argument deltas, thinking switch and budget, matched stop sequence, cached-prefix count; engine work tracked in #914); (2) no real Claude Code session against a real model has been recorded and verified on DGX Spark, macOS or Windows; (3) macOS and Windows nodes start their native engine without a local Messages gate or credential check in front of it, so they can answer Claude Code only when paired behind a Linux primary.

### 16.2 What is built

| Part | Built behaviour |
|---|---|
| **1. Gate-to-engine recorder and replay** | A loopback recorder between `model_gate_service.py` and the engine records real session traffic into deterministic replay tapes, preserving engine loopback auth while redacting API keys, home paths, usernames, hostnames and raw stream PII, and matching replayed tool calls by binding order. |
| **2. Engine pins (#914)** | Move the release engine pins (DGX Spark `ragon-serve`, macOS Metal, Windows HIP/CUDA) to builds exposing the five §4.3 abilities after #914's quality night passes. |
| **3. FrontDoor and paired-node routing** | The primary alone exposes the client Messages routes. A paired Mac or Windows node computes requests forwarded by that primary. Follow [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) §2.4 and the service draft `r13/spec-ragon-service:specs/DREAMFERENCE_RAGON_SERVICE.md` §5.1–§5.3, §5.6 and §5.10 for placement and trust. Use the session identity agreed in CL-33. |
| **4. Standalone macOS and Windows primaries** | A standalone machine is a primary under service draft §0.1. Run the Messages gate as a native process, with the local engine behind it. The standalone gate enforces CL-31 sign-in, CL-47 usage and CL-50 air-gap rules. |
| **5. Real-model proof and default-on switch** | Run and record real `ragon claude` coding sessions against DGX Spark, macOS (paired behind a Linux primary and as a standalone primary) and Windows (paired and standalone), inspect the recorded context/compaction and prefix-reuse metrics, check in sanitized receipts in `tests/claude_sessions/sessions.toml` and `tests/claude_api/public_table.py`, and flip `[features] claude_api` default from `false` to `true` in `dreamference/node/node_settings.py:460` and `ragon-rs/src/claude.rs:68`. |

### 16.3 What a user sees, defaults and owner questions

- **What a user sees:** On a fresh install on Linux, macOS or Windows (standalone primary or pointed at a cluster primary), `ragon claude` is available without editing `config.toml`, prints the §0.1 local-model notice on its first line, authenticates with the `claude-code-<machine>` or node `sk-ragon-` key, trusts the primary's CA, and completes multi-turn coding tasks with streamed tool calls and thinking. `ragon claude --env` prints POSIX or PowerShell exports (or a failing shell command if `~/.claude/settings.json` overrides the provider or token, `ragon-rs/src/claude.rs:356–385`). `docs/reference/claude-api.md` shows the proven platforms (`dgx-spark`, `macos`, `windows`) generated from the checked-in run receipts.
- **Defaults and owner questions (written with the defaults below):**

| # | Question for the owner | Default taken here |
|---|---|---|
| **Q-CL2** | What credential does a standalone macOS or Windows node without the accounts container require? | **One `sk-ragon-` node key minted at setup** (mode `0600` / user-only Windows ACL), read by `ragon claude` and printed by `ragon claude --env`; never an unauthenticated Messages route. |
| **Q-CL4** | What pass bar governs the real-session acceptance runs? | A real coding task reaches green repository tests and includes a tool call and result on every required platform and topology. Also run the concurrent and cancelled Linux cases below. |
| **Q-CL5** | What recovery should the session proof require after context overflow? | Preserve the served profile’s context limit. Record the usable context and verify recovery through the client’s normal compaction flow. |

### 16.4 Limits and failure modes

- **Limits:** Default served context window follows the primary's active profile (`65,536` tokens on the standard GB10 profile, reported via `CL-17` and passed to Claude Code per §9); two concurrent Claude Code sessions must make forward progress on a full tier node without starving or corrupting streamed tool-input JSON deltas; single-session entry nodes queue the second turn under [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) §2.4.3.
- **Failures:**
  - *Engine lacks a §4.3 capability or is still loading:* the gate returns HTTP `529` (`overloaded_error`, `retry-after`, `x-should-retry: true`) or `503` (`api_error`), never silently dropping `tools` or corrupting SSE block indices; row 2's preflight script fails on any pinned engine missing any of the five abilities.
  - *Missing, malformed or wrong key, or plain HTTP from another machine:* the host gate on Linux, macOS and Windows returns HTTP `401` (`authentication_error`) or refuses non-TLS remote credentials (`CL-31`).
  - *Direct call to a paired node's port instead of its primary:* refused before the request body is read (`r13/spec-ragon-service:specs/DREAMFERENCE_RAGON_SERVICE.md` `S5.19`, `S5.32`).
  - *Client disconnects mid-stream:* the gate cancels the upstream engine stream within 1 second (`CL-10`, `S5.28`), releases the session slot, and flushes estimated token usage (`CL-47`).
  - *`/airgapped on` or unreadable air-gap state:* non-LAN / overlay requests receive HTTP `403` (`permission_error`, `CL-50`), URL image fetches and web server tools return their air-gap refusals (`CL-21`, `CL-45`), and `ragon claude` refuses the vendor installer download (`CL-35`).
  - *Conflicting user `~/.claude/settings.json` provider:* `ragon claude --env` writes no partial exports, emits a failing shell/PowerShell statement (`ragon-rs/src/claude.rs:356–380`) and exits non-zero.

### 16.5 Numbered tests to write first

1. `tests/test_claude_recorder.py::test_recorder_redacts_secrets_paths_and_replays_tool_calls_in_order` — records a multi-turn streamed tool-call conversation between the gate and a loopback engine with loopback auth enabled; fails if any API key, home path or assembled private delta survives in the tape, or if replaying tool results through a fresh gate mismatches binding order or engine overflow error details.
2. `tests/test_claude_conformance.py::test_messages_from_a_gate_host_process` and `test_plain_gate_uses_platform_address_reuse` (accepted on `r13/5247-7-gate-hosts` at `708bcb4ca6`, paired with `runs/5247-7.sh` and `runs/5247-7.ps1`) — starts the gate as a plain native process over HTTP and HTTPS, rejects missing and invalid credentials with HTTP `401`, and passes the Messages cases on macOS and Windows; native macOS and Windows receipts are collected before landing.
3. `tests/test_claude_engine_abilities.py::test_pinned_engine_contract_exposes_five_claude_abilities` (paired with `runs/5247-2.sh`) — verifies tokenize count parity, fine-grained `input_json_delta` tool-argument streaming, thinking budget enforcement, `stop_sequence` reporting and `cache_read_input_tokens` reporting; fails against an engine pin without #914.
4. `tests/test_gate_claude_sessions.py::test_two_concurrent_sessions_and_aborted_stream_cancels_engine` (paired with `runs/5247-3.sh` and `runs/5247-4.sh`) — runs two simultaneous `ragon claude` sessions plus one mid-stream client disconnect and inspects the recorded prompt/compaction metrics; fails if streams interleave, if engine cancellation exceeds 1 s, or if context-overflow fails to trigger clean compaction.
5. `tests/test_model_gate_placement.py::test_messages_sticky_routing_to_paired_macos_and_windows_nodes` (paired with `runs/5247-5.sh` and `runs/5247-6.sh`) — routes multi-turn `/v1/messages` and `/v1/messages/count_tokens` requests carrying the CL-33 session identity through a primary to paired macOS and Windows nodes; fails if turns of one session hop nodes while the home node has room, if raw `metadata.user_id` reaches the node unhashed, or if a node answers a direct client request bypassing the primary.
6. `tests/test_standalone_primary_claude.py::test_macos_and_windows_standalone_gate_mints_key_and_serves_ragon_claude` (paired with `runs/5247-8.sh` and `runs/5247-9.ps1`) — starts a standalone macOS/Windows node configuration without a Linux primary; fails if `/v1/messages` answers without the minted `sk-ragon-` key, if `ragon claude --env` omits the key or CA path, or if the coding tasks fail.
7. `tests/test_gate_claude_sessions.py::test_real_session_makes_zero_non_node_connections` — traces `ragon claude` during the acceptance coding task; fails on any DNS query or socket connection to any address other than the node.
8. `tests/test_docs_claude_api.py::test_claude_api_defaults_on_after_platform_proof_and_honours_false_override`, with the launcher unit test, checks a clean config enables the released routes and command, explicit false disables both, and the compatibility table reflects the platform receipts. Require green receipts before flipping the default in source.
