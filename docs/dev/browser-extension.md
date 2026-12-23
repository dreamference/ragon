# The Firefox extension (BX1, requirement BR-1)

`browser-extension/firefox/` is the extension for browsers that cannot be attached with the
consented-attach route. `ragon-rs/browser/src/ext_bridge.rs` is its server half.

**Nothing uses them yet.** The package is not published in any store, no Ragon command starts the
bridge, and `ragon browser serve` never offers this route. Pairing (`ragon browser pair`) and the
tools over the extension come later, behind `[features] browser_firefox`, off by default.

## Shape

- The pairing command (a later row) binds `127.0.0.1:<ephemeral port>` and prints
  `rgx1.<port>.<64 hex>`, which the user pastes into the extension popup. The code is held in memory only.
- The extension opens `ws://127.0.0.1:<port>/ragon-ext`. The endpoint's host is fixed in the
  code; nothing in a pairing code or a frame can change it.
- Handshake (mutual, the secret is never sent): server `challenge{v,nonce}`, extension
  `hello{v,cnonce,mac=HMAC(secret,"ext|nonce|cnonce")}`, server
  `welcome{mac=HMAC(secret,"srv|nonce|cnonce")}`. The key is the secret's text as UTF-8, SHA-256.
  A server that cannot prove the secret is dropped by the extension before any command runs.
- Server checks before the upgrade: exact path, `Host` is `127.0.0.1:<port>`, `Origin` is
  `moz-extension://...` (a web page's loopback socket fails here), version 13, no repeated header.
  Five failed handshakes lock the pairing; one link at a time.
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
   CVC, judged by type, `autocomplete` token and name, id or label words), never reads the value
   of any text field, and never clicks a file input.
4. A pop-up from an agent tab is adopted once per command, the rest are closed; an agent tab that
   reaches an internal page (redirect) is blanked and reported.
5. Losing the link, a protocol breach or a bad frame closes the link and every agent window.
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
then a deterministic zip and its hash; no store submission).

## Later rows

- Pairing, the private socket between `ragon browser pair` and `ragon browser serve`, and the
  browser tools over the extension, behind `[features] browser_firefox`.
- The same suite in a real Firefox (a Linux build host with Firefox and geckodriver).
- The store listing: a developer account, screenshots, signing and review.
