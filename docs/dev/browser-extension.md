# The Firefox extension (BX1, requirement BR-1)

`browser-extension/firefox/` is the extension for browsers that cannot be attached with the
consented-attach route. `ragon-rs/browser/src/ext_bridge.rs` is its server half. `ext_tools.rs`
puts the browser tools behind it; `ext_broker.rs` and `ext_pair.rs` connect `ragon browser pair` to
`ragon browser serve` (see "The tools over the extension" below).

## Switch

`[features] browser_firefox = true` in Ragon's `config.toml` turns on `ragon browser pair` and the
Firefox route of `ragon browser serve`. It is off by default. A managed `browser_firefox = false`
wins, a managed `true` alone turns nothing on, `browser_use = false` and the air gap still apply.
The extension is unsigned and unpublished. In regular Firefox, load the package as a temporary
add-on from `about:debugging` under **This Firefox**. Firefox removes it when you quit. Load it
again and pair with a new code after each restart.

## Shape

- The pairing command binds `127.0.0.1:<ephemeral port>` and prints
  `rgx1.<port>.<64 hex>`, which the user pastes into the extension popup. The code is held in memory only.
- The extension opens `ws://127.0.0.1:<port>/ragon-ext`. The endpoint's host is fixed in the
  code; nothing in a pairing code or a frame can change it.
- Handshake (mutual, the secret is never sent): server `challenge{v,nonce}`, extension
  `hello{v,cnonce,mac=HMAC(secret,"ext|nonce|cnonce")}`, server
  `welcome{mac=HMAC(secret,"srv|nonce|cnonce")}`. The key is the secret's text as UTF-8, SHA-256.
  A server that cannot prove the secret is dropped by the extension before any command runs.
- Server checks before the upgrade: exact path, `Host` is `127.0.0.1:<port>`, `Origin` is
  `moz-extension://...` (a web page's loopback socket fails here), version 13, no repeated header.
  Wrong proofs never end a pairing: any local program can send them, so after five a wrong one is
  told the pairing is locked, and the right one still pairs. One link at a time.
- Commands (server to extension): `{id, thread, cmd, args}` with `cmd` one of `open_scope`,
  `close_scope`, `tabs`, `open_tab`, `close_tab`, `navigate`, `snapshot`, `click`, `type`. The
  schema is closed on both ends: unknown fields, commands, bad URL schemes (only http, https and
  `about:blank`), element references that are not `e<digits>`, and frames over 1 MiB are refused.
- Answers: `{id, ok, result|error}`; events: `{type:"event", event, thread, ...}`
  (`popup_adopted`, `popup_closed`, `navigation_refused`, `window_closed`). Snapshots and tab lists
  carry `untrusted: true`; the server closes the link if page text arrives without it.

## What the extension guarantees (the review's checklist)

1. It acts only in a window it created for a thread, and only on tabs it created or adopted for
   that thread; another thread's tab, or the user's own tab, is refused before any API call.
2. The page script is injected on demand into agent tabs only (no `content_scripts` in the
   manifest) and answers messages from its own extension only.
3. It never reads or types into secret fields (password, one-time code, card number, expiry and
   CVC, judged by type, `autocomplete` token and name, id or label words; a card field with no
   `cc-*` token and no such word is not recognised), never reads the value
   of any text field, and never clicks a file input.
4. A pop-up from an agent tab is adopted once per command, the rest are closed; an agent tab that
   reaches an internal page (redirect) is blanked and reported.
5. Losing the link, a protocol breach or a bad frame closes the link and every agent window.
   Firefox ends an idle background page after 30 seconds, whatever its socket does, so a paired
   extension calls `runtime.getPlatformInfo()` every ten seconds. If Firefox ends the page all the
   same, the extension closes the link and its windows first.
6. Permissions: `scripting` and http/https hosts (the host access also lets it read the address
   and title of its own tabs; an internal page shows no address and fails closed); no tabs,
   storage, cookies, history,
   downloads, web requests or native messaging. `scripts/build_firefox_extension.py` fails the
   build if the manifest or the code widens this (tests/test_firefox_extension.py).
7. Approvals, the policy file and `sites.toml` stay in the server; the extension never decides.

## Choices the spec left open (the safer side was taken)

- `file:` is refused (the spec allows it on the attach route); the extension holds no file access.
- No persistent pairing: a browser restart needs a new code.
- No `storage` and no `tabs` permission: neither is needed (review finding 2 and 3). A tab on an
  internal page has no readable address, so the extension refuses to script it.

## Build and test

`node --test browser-extension/firefox/test/*.test.mjs`, `cargo test -p ragon-browser --lib
ext_bridge` (on the build host), `python scripts/build_firefox_extension.py --out dist` (lint,
then a deterministic zip and its hash; no store submission). `pytest
tests/test_firefox_extension_idle.py` pairs the extension in a real headless Firefox and waits
longer than Firefox's limit; it needs `firefox` and `geckodriver` and skips without them
(`RAGON_REQUIRE_FIREFOX=1` makes that a failure). The full Linux integration test uses the freshly
built launcher for both `ragon browser pair` and `ragon browser serve`. Run the following in the
patched Cargo export, with Firefox and geckodriver on `PATH`:

```bash
RAGON_BIN=/absolute/path/to/built/ragon \
RAGON_TEST_SOURCE=/absolute/path/to/checkout \
RAGON_TEST_PYTHON=/absolute/path/to/test/venv/bin/python \
cargo test -p ragon-browser --test browser_serve browser_serve_drives_headless_firefox -- --ignored
```

## The tools over the extension (BX1b)

`ext_tools.rs` is the tool surface (the sixteen names of `tools.rs`) behind a small transport trait,
`ExtTransport`, implemented by `ExtensionLink` and by the broker client. The attach route's
handlers are untouched; the extension route is a second dispatcher that `serve` tries first, and
it answers `None` for a conversation that is not on it.

- **Choice.** A conversation picks its browser on its first browser call and keeps it. A live
  `ragon browser pair` (a socket that answers) puts a new conversation on the extension; none
  leaves everything as it was. Pairing later does not move a running conversation; the end of the
  pairing does not move one to another browser (it gets a fixed error and must start anew). A
  socket directory or file that is not private to the user is an error, never a fallback. While
  the pairing still waits for its code, a call answers "paste the pairing code first" and picks
  nothing, so the next call chooses again. The server remembers up to 64 conversation choices
  for its lifetime. New conversations use the native browser once that table fills, and existing
  conversations keep their choice.
- **At most 64 conversations at a time** use one pairing. One whose server has closed makes room
  for the next; the 65th open one is told the limit and the others go on.
- **Checks kept in the server:** `validate_navigation_url` and the origin gate before every open,
  and again for the page a tab shows after every open, click and type (a redirect to a refused
  origin blanks the tab and returns no page text); only http, https and `about:blank`; refs only
  from the active tab's last snapshot and the conversation's own state; secret elements are never
  typed into or clicked and a form holding one types nothing; `submit` on `browser_type` is
  refused; carry-over asks when the page being acted on is not the origin read; an answer or tab
  list that is not marked untrusted ends the route; all page text sits in `<page ... untrusted>`;
  `/airgapped on` refuses the route; an extension error text is framed as untrusted.
- **Choice the spec left open (safer side):** the extension protocol has no request hold and no
  form data, and an element's kind is the page's own claim, so the server cannot tell a submit
  from any other click. Every click is asked about, with a prompt that holds the origin and a kind
  from a closed list (anything else reads "element"), never page text. This is stricter than the
  attach route; a later row can narrow it.
- **Tools the nine commands cannot carry** (`browser_back`, `browser_select`, `browser_press`,
  `browser_screenshot`, `browser_console`) answer with a fixed refusal, and so does
  `browser_handoff` (it needs no extension command, only the elicitation the attach route uses;
  not wired here). Six of the sixteen tools are therefore not available on this route.
- One call per conversation at a time; a second is refused. Under `/airgapped on` a new
  conversation is left to the clean browser, and one already on the extension gets an error.
- Known limits, stated: typing fires the page's `input` and `change` events (a page may act on
  them, an auto-saving form may save); a click may start a download or submit what the browser
  autofilled (the attach route refuses both; the extension cannot see them); a tab list names
  titles the gate has not seen (inside the frame); events for other conversations are dropped.
- `browser_read` is the snapshot text capped at 32,000 characters (the attach route's 8,000 tokens
  at four characters each) with the `[continued]` marker.

## Pairing (BX1c)

`ragon browser pair` (Linux; macOS and Windows answer that it is not available): checks the feature switch (user and managed) and
`/airgapped on`, binds the loopback socket and a private broker socket
(`<home>/browser/ext/link.sock`, directory 0700, socket 0600, same owner on both ends, no
symlinks, a second pairing is refused while one answers; a connection is served only when its
process is the same `ragon` executable and user, checked with the socket's peer credentials;
macOS gives only the user, so the route stays closed there), prints the first-run message and the
pairing code to standard output only, waits five minutes for the extension, then relays validated
commands from the server until its window is closed. The relay re-validates every command with the
closed schema (`Command::from_wire`). The first-run message, the Settings text and the one-line
route notice are the constants `FIRST_RUN`, `SETTINGS_TEXT` and `ROUTE_NOTICE` in `ext_pair.rs`.

## Tests

`cargo test --release -p ragon-browser --lib ext_` on the build host. The dispatcher tests drive
the real MCP loop (scope, turn, approvals) against a scripted link; one test runs pairing, the
handshake, tool calls and the end of the link over a real loopback socket with the extension
played by a thread.

## Not done yet

- The rest of the suite in a real Firefox; only staying paired and closing the windows are tested there.
- Store listing: a developer account, screenshots, signing and review (owner steps).
- Settings > Browser > Agent permissions in the desktop app showing `SETTINGS_TEXT` (the row that
  builds that page, BU27/BU28; there is no such page in this tree yet).
- Extension commands for back, select, key press, screenshot, console and hand-off, so that the
  six refused tools work; each widens the extension's reviewed surface.
- Narrowing the per-click prompt (needs form data from the page script, reviewed).
- The link inside the `serve` process itself (pair then only shows the code), which removes the
  socket and its peer check from the trust path.
- Pairing on macOS (the peer's executable must be authenticated: audit token, code signature) and
  on Windows.
