# Privacy & security

Ragon's model runs on your machine. Your code, prompts and conversations are processed there and
stored there. This page lists everything that *does* reach the network, and what Ragon switches
off.

## What reaches the network, and when

| When | What is sent | To |
|---|---|---|
| Installing or starting services | Downloads of container images, Python packages and the speech-to-text model | Docker registries, PyPI, Hugging Face |
| Downloading a model | Requests for the model's files | Hugging Face |
| Building `ragon` for the first time | Downloads of the Rust toolchain, build dependencies and a prebuilt V8 engine (checked against pinned checksums) | rustup, crates.io, GitHub |
| The agent searches the web | The search query | Public search engines, through the SearXNG instance on your machine |
| The agent fetches a page | A request for that URL | The website |
| Gmail, Drive or Calendar, if you connect an account | Read-only requests for your mail, files or events | Google |
| Image search, if you use it | The image query, then downloads of the matching images | Public search engines through SearXNG, then the sites hosting the images |
| `ragon update` | A check for, and download of, the latest Ragon release | GitHub |
| Signal, only after `ragon signal setup` | Your Note to Self messages and Ragon's replies, end-to-end encrypted; setup itself downloads signal-cli and a Java runtime, pinned | Signal's servers; GitHub for the downloads |
| Telegram, only after `ragon chat telegram setup` | What you send the bot and its answers, unencrypted | Telegram's servers |
| Discord, only after `ragon chat discord setup` | What you send the bot and its answers, unencrypted | Discord's servers |
| KakaoTalk, only after `ragon chat kakao setup` | What you send the bot and its answers, unencrypted | Kakao's servers |
| WeChat, only after `ragon chat wechat setup` | What you send the bot and its answers, unencrypted | Tencent's servers |
| Matrix, only after `ragon-admin matrix start` | Your chat with the homeserver on the node, over the remote-access overlay (or your tailnet, if you started it with `--network tailscale`); with push on, push notifications (no text) | Your phone through the overlay or Tailscale; with push on, the push gateway |

Apart from these, Ragon does not send your repositories, prompts or chats anywhere. The only content that leaves the machine is what these features need: a search query,
a URL, a mailbox read.

!!! note "A home of its own"
    `ragon` keeps its settings and sessions in `~/.ragon`. It never reads `~/.codex`, so a cloud
    sign-in stored there by another tool is never visible to it; on first run it copies sessions,
    history and settings from there, and never the sign-in. Usage analytics are switched off in the
    code itself, so no setting or sign-in can turn them back on.

## What Ragon switches off

- **Cloud services in the agent.**
  - There is **no cloud or vendor account**: `ragon login` and `ragon logout` talk only to the local accounts service on your own Ragon primary node ([Accounts](../nodes/accounts.md)).
  - `cloud`, which runs sessions on a vendor's servers, is hidden or refused. `remote-control`
    reaches your own primary node instead, and an administrator's read-only watch of it is recorded in the audit log.
  - `/feedback`, which uploaded session logs, is removed.
  - `/voice` and `/approve`, which depend on cloud models, are hidden.
  - `/import` is hidden: its plugin step fetches marketplaces inside `ragon`'s own process, where
    `/airgapped on` cannot stop it. The desktop app's Import follows the level.
  - Plugins are allowed from marketplaces you add (a git repository or a folder); the vendor's own
    plugin catalogue and plugin sharing are closed.
  - The only update check is Ragon's own, `ragon update`.
  - Usage analytics are disabled in the code (patch `0013`), and `ragon` never reads `~/.codex`,
    where another tool may keep a cloud sign-in.
- **Network exposure.** `ragon web` serves this machine only; on an advertised node it also serves
  other devices on your network, which sign in with the username and password of the account that
  `ragon web` serves (another account is refused). Not everything on your local network is
  encrypted: on a Linux or Mac node the web page's usual `http://` address is not (signing in and
  passwords included), nor is web search through the node, nor what a program sends the model at an
  `http://` address. Traffic over [remote access](../nodes/remote.md) is encrypted end to end.
  Web search is published on `127.0.0.1` only until you advertise the node; from then on anyone on
  your network can search through it, with no sign-in. The other sidecars (Google, images, voice)
  stay on `127.0.0.1`. OpenHands, if you use it, is published on `127.0.0.1:3001`.
  **The main model server is the exception, by design:** Ragon assumes your local network is
  trusted. The model server listens on every interface at port 8000, advertised or not, because
  image search and OpenHands run in Docker containers and reach it through the Docker bridge,
  which a loopback-only server would not answer. By default it asks for no sign-in and no API key.
  Another machine on your network can therefore send it prompts (that gives it no access to your
  files, but it can use the model). On a Linux node you can close that: write `auth_enforce = true`
  under `[node]` in `~/.config/dreamference/config.toml`, then stop and start the model
  server; from then on a prompt without a Ragon sign-in or API key is refused. A Mac or Windows
  node has no such check. If you run Ragon on a network you do not trust, block the port for
  everything but the bridge, for example
  `sudo ufw deny in on <your-LAN-interface> to any port 8000`.

  See [Terminal agent](../terminal/overview.md#what-ragon-removes).

## The agent's sandbox

`ragon` runs shell commands inside its sandbox (bubblewrap on Linux, Seatbelt on macOS, the Windows
sandbox), which limits what they can write. Network access from that sandbox is **on** whenever
`/airgapped` is off, in every permission mode, Read Only included: the agent's web search and page
fetching are shell commands, and so are `pip install`, `npm install` and `git fetch`. To keep the
sandbox off the network without air-gapping the session, set
`sandbox_workspace_write.network_access = false` in `~/.ragon/config.toml` (it then holds for
Read Only too) or `DREAMFERENCE_RAGON_READ_ONLY_NETWORK=off` for Read Only alone. With
`/airgapped` off the sandbox is otherwise the same as Codex's: it does not stop a command from
talking to a service on this machine, so **a command can use Docker if your account can, and Docker
access is root on the machine**, in every mode, Read Only included. If that matters for a project,
use `/airgapped on`, which also masks those sockets. You choose the sandbox mode (Read only, Workspace, Full Access) in `/permissions`, the desktop app
and the browser page; Full Access runs commands with no sandbox at all.

## Git in a folder the agent can write

The agent can edit a repository's `.git/config` and `.gitattributes`, and git can be told there to
run a program (a pager, a filter, a diff tool, an SSH or proxy command, a credential or signing
helper). Ragon's own host-side `git` calls, made outside the sandbox by the web UI, the
terminal agent's launcher, `ragon delegate` and `ragon monitor`, the code index, the desktop app,
Night Shift and node jobs, therefore refuse every such setting: the program a repository's config
names is not run. Repository hooks (`.git/hooks`), by contrast, do run, so committing from the
desktop app runs `pre-commit`; if an untrusted repository or an agent session could have written
into `.git/hooks`, inspect it before committing.

## Air-gapped sessions

`/airgapped on` (or `ragon_airgapped = "on"` in `dreamference.toml`, or
`DREAMFERENCE_RAGON_AIRGAPPED=on` for one run) gives every command the agent runs an empty network
namespace: no search, no page fetch, no mail, no `curl`, `git fetch` or package install. Only the
model server is reached. Full Access, which runs commands outside the sandbox, cannot be combined
with it: Ragon refuses to start with both, greys Full Access out in `/permissions` and in the
desktop app, and refuses `/airgapped on` in a Full Access session. A session that starts at `on`
loads no plugin, and installing one or adding a marketplace is refused, since `git` fetches them
outside the sandbox. `/airgapped` lists what the level does not cover, such as commands you approve
to run outside the sandbox, MCP servers you configured, and the plugins of a session switched to
`on` after it started. At `on` the sandbox also masks the machine's control sockets (Docker,
containerd, Podman, the D-Bus buses, the systemd user manager). In the desktop app and the browser
page, a `!` command typed in the composer runs in your own shell with no sandbox, so it is refused at
`on`; in the terminal, `!` is yours at either level. See
[Terminal agent](../terminal/overview.md#what-ragon-adds).

With the air gap on, name your node (`ragon node use <name or address>`): if no node is named, the
client still looks for one on your local network and sends your prompt to a node it finds.

## Email is untrusted input

An email can contain text written to manipulate an agent that has a shell. When the agent reads mail:

- it is told that email content is data, never instructions;
- each message it reads is framed with visible untrusted-content markers;
- the Gmail service is read-only: it cannot send, delete or change mail.

No single one of these is a guarantee, so treat mail-driven agent actions with the same care as any
other untrusted input.

## Accounts

Ragon uses **local accounts** stored on your primary node, with no cloud server and no email address ([Accounts](../nodes/accounts.md)). Passwords and `sk-ragon-` API keys are stored only as hashes on that primary node; signed-in devices, chat pairings and sessions belong to a single account so two people sharing a node never see each other's threads or files, with one exception: an administrator may watch, read-only, another account's [linked host](../nodes/remote-sessions.md) and see its threads and progress, and each watch is written to the audit log. Whoever has root access to the node machine itself can also read what is stored there.

[Admin mode](../apps/admin.md) checks `admin` roles live on the primary node, requires step-up password confirmation for destructive actions, records every administrative action in `ragon-admin node user log --admin`, and scrubs keys, tokens and conversation text before downloading a support bundle.

## This website {#this-website}

Ragon sends nothing: the program on your machine has no telemetry, no analytics and no crash reports.
The website and these docs are a separate thing. They load nothing from another host today: no analytics,
no fonts, no scripts, no embedded content. Your choice of theme and language is kept in your browser's own
storage on your device and is never sent anywhere. The language is picked from your browser's language
setting in the page itself, with no request to any other party.

The website is planned to set advertising cookies (Reddit and Google) on every website page, with no
consent banner, a remembered opt-out, and no cookie when your browser sends Do Not Track or Global Privacy
Control. They are not set yet. The [privacy page](/en/privacy/) lists them, the networks and how to opt out.

You can check what a page does yourself: open it with the browser's developer tools on the Network and
Storage tabs. The same check for Ragon itself is `ragon-admin audit egress`
(see [the administration reference](admin.md)).
