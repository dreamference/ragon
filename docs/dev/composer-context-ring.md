# Composer context ring (rival study R5)

Row R5 of the UI rival study: a ring beside the model chip showing how much of the served model's
window (`max_model_len`) the next prompt would fill, with a tooltip of what counts.

## What Codex does (pinned tag rust-v0.158.0, read-only in `codex/`)

- `codex-rs/tui/src/bottom_pane/footer.rs`, `context_window_line`: shows "N% context left"
  (percent clamped to 0-100); with only a token count it shows "<n> used"; with neither, "100%
  context left".
- `codex-rs/tui/src/bottom_pane/chat_composer.rs`: `set_context_window(percent, used_tokens)` feeds
  it from the thread's token usage, and a `context_window_pending` state replaces the line while
  the figure is not known yet.

So Codex puts a context indicator in the composer's own footer, driven by the thread's last token
usage and the model's context window. We follow that: same source (`thread/tokenUsage/updated`:
`last.totalTokens` and `modelContextWindow`), shown in the composer as a ring (our model chip is
in the composer, where Codex's footer line is).

## What ours counts

`desktop/ui/src/contextRing.ts`: history (last request's total tokens), the draft (3 characters per
token, an over-estimate), attached images (1500 each), and an effort reserve for thinking (minimal
0, low 512, medium 2048, high 8192, xhigh/max 16384; unknown or unset counts as medium). The ring
is hidden when the server gave no window (never a guess). It turns warning-coloured from 80% and
danger-coloured when the count reaches the window. The draft is recounted 400 ms after the last
keystroke.

Choices where the spec is silent: the over-estimating draft ratio and the fixed image cost err on
the safe side; no ring rather than a guessed limit.

## Web page and popover follow-up

- `ragon web` serves this same UI build, and its usage feed is the app-server's
  `thread/tokenUsage/updated` relayed unchanged, so the web composer shows the same ring; no
  separate web code exists.
- The server has no token-count route, so the draft, image and effort figures stay estimates; the
  tooltip now says so (`ESTIMATE_NOTE`).
- The sidebar-foot status popover's Context line carries a "Next prompt" estimate (history plus the
  effort reserve; no draft, which lives in the composer): `nextPromptDetail`.

## Not done here (later box rows)

- Exact draft and image token counts need a token-count route on the model server (none exists; engine
  row, small) plus a test against a running server.
- A real `ragon web` session check of the ring in a browser (needs a box; small).
