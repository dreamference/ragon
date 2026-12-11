# BU1: the consented attach, per-target control and autofill (P0.10 to P0.12)

Probes for specs/DREAMFERENCE_RAGON_BROWSER_USE.md, section 5.2 and checkpoint 12.3. Every probe used a throwaway profile directory under `/tmp` (a GB10 box, Ubuntu 24.04 arm64, Xvfb display) or a throwaway directory on the Mac gate box. No real profile, no owner's browser. Probe sources: `scratch/browser-probes/attach/` (`connect.mjs`, `p11.mjs`, `p11b.mjs`, `p12.mjs`, `site.py`).

## Result in one table

| Question | Answer |
| --- | --- |
| Does the per-connection consent prompt need a person? | **Yes.** Every new DevTools WebSocket connection shows a modal "Allow remote debugging?" with the buttons "Turn off in settings", "Cancel" (default focus) and "Allow". The connection stays pending until a person clicks. Observed pending for more than `60 s` with no click. |
| Can the user's browser therefore be the default? | Only when a person is at the screen to click Allow on each connection, and the agent window and the prompt are on the same display. An unattended run (Night Shift, SWE-bench, a phone messenger turn with nobody at the machine) cannot attach: use the clean browser there. |
| Which browsers offer it | Google Chrome `158.0.8127.107` (deb, arm64 Linux) and `158.0.8127.108` (macOS arm64); Brave `1.100.62` (Chromium 158, arm64 deb). All three listen on loopback only. |
| Transport | A plain DevTools WebSocket (`ws://127.0.0.1:<port>/devtools/browser/<id>`), port `9222`. The HTTP discovery endpoints answer nothing (`curl http://127.0.0.1:9222/json/version` returns an empty body). The WebSocket path must come from the endpoint file. |
| Endpoint file | `DevToolsActivePort` in the browser's user-data directory: line 1 the port, line 2 the WebSocket path. Written when the toggle is switched on and while the browser runs. |
| How it is turned on | The user ticks "Allow remote debugging for this browser instance" at `chrome://inspect/#remote-debugging`. That writes `devtools.remote_debugging.user-enabled = true` into the profile root file `Local State` (verified by ticking the box in the UI on a fresh profile). A launch with no such preference and no debugging switch writes no endpoint file and listens on nothing. |
| Is a banner shown? | Yes: "Chrome is being controlled by automated test software" while a connection is open. |
| Cancel | The WebSocket closes at once (`close 1006`); the next connect prompts again. |
| Snap, flatpak | Not probed: both need root on the box (`sudo -n true` fails; `flatpak` is not installed; `snap` has no `chromium` installed and Ubuntu's `chromium-browser` deb is a snap stub). A script for the owner is at `/tmp/bu1-snap-probe.sh` on the coordinator box. Reasoning, unverified: a snap keeps its profile under `~/snap/chromium/common/` or `~/snap/chromium/current/`, readable by the user, and the loopback listener is not blocked by the client's side of the confinement; the endpoint file location differs from a deb's. |
| Mac | Chrome `158.0.8127.108` launched from `/tmp` with a seeded preference writes `DevToolsActivePort` (port `9222`) and a connection stalls without a reply for `25 s`, which matches the Linux behaviour while the prompt waits. The Mac prompt is unverified (that it appears, and that it needs a person's click, rests on the stall alone): it could not be photographed or clicked: `screencapture` reports "could not create image from display" and System Events times out (no screen-recording or accessibility grant for an ssh session). |
| Older versions | Not probed: no arm64 build older than version 158 was at hand. The feature is documented upstream from version 144. |

## Commands and output

The browser, started with no debugging switch and a seeded preference:

```
echo '{"devtools":{"remote_debugging":{"user-enabled":true}}}' > "$P/Local State"
chrome --user-data-dir=$P --no-first-run about:blank
cat $P/DevToolsActivePort
9222
/devtools/browser/80348a7e-c597-434c-9849-74a79833737c
```

A client that connects without a click gets nothing back:

```
node connect.mjs $P 60
60.0s timeout, still no reply
```

After a click on Allow (the harness used `xdotool`), the same client:

```
5.0s open
5.0s msg {"id":1,"result":{"protocolVersion":"1.3","product":"Chrome/158.0.8127.107", ...
```

After a click on Cancel: `5.0s error` then `5.0s close 1006`. Brave `1.100.62` shows the same dialog, worded "Brave session", and also stalled for `25 s` without a click.

## P0.11: per-target interception and downloads

Two agent targets A and B, both created with `Target.createTarget` (`newWindow: true`, default browser context, so the user's cookies apply) and attached with `flatten: true`.

| Control | Scope | Result |
| --- | --- | --- |
| `Fetch.enable` sent on A's session, request stage | Per target | A's request to `/api` was paused and fulfilled with `api-fake`; B's page title read `api-real`. Verdict: works per target, no browser-wide change. |
| `Fetch.enable` with `requestStage: Response` on A | Per target | A's attachment response was paused; its headers showed `Content-Disposition: attachment`; `Fetch.getResponseBody` returned the `100` bytes; `Fetch.failRequest` (`BlockedByClient`) stopped the browser's own download. The agent wrote the file itself. B, with no Fetch enabled, downloaded normally to the browser's default folder (`probe.bin`). Verdict: per-target download refusal and per-target download-to-a-folder both work. |
| `Page.setDownloadBehavior` on A's session | **Context-wide, not per target** | With `behavior: deny` on A, a download in B was cancelled as well; with `allow` and a path, both went to that path. In the default context this is a change to the user's browser. |
| `Browser.setDownloadBehavior` | Browser-wide | Not for use on an attached browser. |

Rule that follows for section 5.2 and 7: on an attached browser, downloads in agent targets are handled only through the Fetch response stage (refuse with `failRequest`, or save the body and refuse the browser's own download); `Page.setDownloadBehavior` and `Browser.setDownloadBehavior` are on the method denylist. Download events (`Page.downloadWillBegin`, `Page.downloadProgress`) arrive for every target of the context once any session enables `Page`, so they are filtered by `frameId` to the agent's targets. Not probed: downloads that start without a response (a `blob:` or `data:` link), which reach the browser's download manager with no Fetch pause; those need the same context-wide fallback or a refusal.

## P0.12: autofill

| Question | Result |
| --- | --- |
| Is the suggestion list visible over DevTools? | No. While a field with saved addresses was focused, `Target.getTargets` listed only `page` targets and the omnibox popup (`browser_ui`); the list is a native popup, not a target. `Accessibility.getFullAXTree` held `19` nodes and none with a listbox or popup role. The screenshot showed the native popup. |
| Do CDP key events accept a suggestion? | **Unverified (open):** not established: the popup that opened held only the developer-tools entries of a test address, and `ArrowDown` then `Enter` through `Input.dispatchKeyEvent` filled nothing. A real saved address or password was not available in a throwaway profile. |
| Can autofilled values be read? | Addresses: yes. After `Autofill.setAddresses` and `Autofill.trigger`, the event `Autofill.addressFormFilled` carries every filled field with `value`, `id`, `name`, `autofillType`, `fillingStrategy`, and the page's own `input.value` returned the same text. Passwords and cards: not probed (nothing saved; the throwaway profile's password store reported a login-database error on the Mac and no credential was available on Linux). |

Rule that follows: the state of the suggestion list cannot be read, so the fallback of section 6.1 applies: `browser_press` refuses the arrow and Enter keys on every field of a form that has a secret field. The `Autofill` domain events are usable to mask autofilled values in snapshots.

## Status

Row BU1 is partial. On `2026-12-07` the owner accepted the partial probe findings as the baseline for BU12 to BU13, BU21, BU23, BU25, BU28 to BU30 and BU34 to BU35: the per-connection modal consent prompt that needs a human click (P0.10), the `Local State` and `DevToolsActivePort` loopback WebSocket endpoint (P0.10), per-target `Fetch` interception (P0.11), `frameId`-filtered download events and the context-wide `Page.setDownloadBehavior` hazard (P0.11), and the unreadable autofill suggestion popup, which falls back to the arrow and Enter rule of section 6.1 (P0.12).

Still unverified: the snap and flatpak confinement, the macOS modal visual capture, and versions 144 to 157. The owner action to probe snap and flatpak needs root on a GB10 box and is not yet run; the probe sources are kept outside the repository.

## Decision for the checkpoint

The consented attach exists in the vendor's browser and in Brave, but each connection needs a person's click, and snap, flatpak and Windows are unverified. Recommended per section 12.3: browser use ships **off by default** behind `[features] browser_use = true`; the attach is offered only in an interactive session with a person at the screen; unattended runs use the clean browser.
