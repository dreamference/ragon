# Privacy and security

See what Ragon sends over the network and how to limit network access during a session.

To block network access for the agent's sandboxed commands, set the default in your shell and start a new session:

```bash
ragon airgapped default on
ragon
```

Enter `/airgapped` inside the session to confirm the setting.

## What reaches the network, and when

Ragon sends model requests to your selected node. If the node is on another computer, prompts and any files or excerpts used in the request travel to that node. The terminal agent uses local node accounts. Ragon disables its own usage analytics.

| When you… | Where the request goes |
|---|---|
| Install, update or download a model | The release host and the package and model registries that download needs. Model files come from Hugging Face, except the files that make answers faster (the drafter and the sparse head): those come from GitHub, as files of a Ragon release. |
| Set up or use remote access (optional) | Your relay box, the server you rent: your node logs in to it with SSH, and devices that cannot connect directly send their traffic through it, encrypted end to end. Setup downloads NetBird, the software of the private network, from Docker Hub and GitHub. See [Away from home](../nodes/remote.md). |
| Ask for a public certificate for remote access (optional) | Let's Encrypt, which issues it, and the Cloudflare API, with the node's DNS names. The names then appear in public certificate logs. The certificate program, lego, is downloaded from GitHub. |
| Ask Ragon to search the web or find images | Your node's search service queries public search engines. Fetching a page or image contacts the site that hosts it. |
| Let the agent run a command that has network access, such as a package install or a `git fetch` | Whatever the command chooses to contact. You can keep sandboxed commands off the network with [air gap](#air-gapped-sessions) or with the [sandbox network setting](../terminal/permissions.md#the-network). |
| Turn on telemetry export as an administrator, on a Mac or Windows node (off by default) | The one collector that administrator sets and controls, over HTTPS: records of the node's operations, such as their names, timings and errors. |
| Connect Google services and ask Ragon to use them | Google receives read-only requests for the mail, files or events you asked Ragon to use. |
| Add a plugin from an online marketplace | The marketplace or repository host. An installed plugin can also make its own requests. |
| Use a paired messenger | The service that carries the chat. Telegram, Discord, KakaoTalk and WeChat can read your messages and Ragon's answers. Signal's Note to Self is end-to-end encrypted. See [Phone messengers](../apps/messengers/overview.md). |
| Turn on notifications on the phone page | The push service of that browser's maker (Google, Mozilla, Apple or Microsoft). Messages are encrypted and carry only the kind of event and internal ids. See [Remote sessions](../nodes/remote-sessions.md#using-the-phone-page). |
| Connect company sign-in | Your configured identity provider. See [Enterprise sign-in](../nodes/enterprise-sign-in.md). |

Treat mail as untrusted input for the agent: a message can carry instructions written to steer it. Check what Ragon proposes to do after it reads your mail.

Shell commands such as package installs can make their own network requests when permitted. [What others on your network can reach](#network-exposure) says which services of a node answer other devices.

## What others on your network can reach {#network-exposure}

Ragon assumes that you trust your local network.

- **The web UI** (`ragon web`) answers this machine only, or, on a node that shares it, also your network: after `ragon-admin node enable`, and on a DGX Spark or Linux node also at [`https://ragon.local`](../nodes/one-address.md) (port 443), which the installer opens and neither `--no-web` nor `node disable` closes. It opens only for the one account that this `ragon web` serves, with its username and password or, where the administrator has set it up, with [company sign-in](../nodes/enterprise-sign-in.md). Another account is refused.
- **Web search** answers this machine only until you advertise the node with `ragon-admin node enable`; from then on anyone on your network can search through a DGX Spark or Linux node, with no sign-in. On those nodes the installer does that by itself unless you pass `--no-advertise`. Image search, voice input and the Google service stay on the machine.
- **The model** answers your network on port 8000. By default it asks for no sign-in and no API key, also when the node has accounts. Another machine on your network can therefore send it prompts; that gives it no access to your files. On a DGX Spark or Linux node, requiring model credentials is a node setting: write `auth_enforce = true` under `[node]` in `~/.config/dreamference/config.toml`, then stop and start the model server. From then on a prompt without a Ragon sign-in or API key is refused, and if the part that checks sign-ins cannot start, the model server does not start either. A Mac or Windows node has no such check.
- **A Windows node:** the installer's firewall rules let other devices reach its model and web UI only on networks set to Private or Domain in Windows, not on Public ones.
- **A DGX Spark or Linux node that waits for its first primary** shares nothing, advertised or not: its web search answers only the node itself, and it serves no model and no web UI.
- **A node of a cluster is different:** its model answers only the node itself and the cluster's primary, and the web search of a DGX Spark or Linux node only the node itself. A node that joined with an earlier version stays open until [you take it in again](../nodes/connect.md#what-node-enable-opens-up).
- **Not everything on your local network is encrypted.** The web UI at an `http://` address is not, signing in included; nor is web search through the node, nor a prompt sent to an `http://` address. `https://` addresses are. Traffic over [remote access](../nodes/remote.md) is encrypted end to end.

## The agent's sandbox

Use `/permissions` to choose a mode. The [terminal permissions guide](../terminal/permissions.md) lists the choices for each platform and explains how to start with `ragon -s read-only`. **Read Only** limits writes. Network access has its own setting and can be on in Read Only mode. **Workspace** lets the agent write within its allowed workspace. **Full Access** runs commands outside the sandbox.

The sandbox can reach some services already available to your local account while air gap is off. For example, access to the Docker socket can give a command control of the host.

Repository hooks in `.git/hooks` run when you commit from the desktop app. Inspect them before you commit in a repository you do not trust.

## Air-gapped sessions

Air gap blocks the network for commands in the agent's sandbox and masks host control sockets in the Linux sandbox. Web search, page fetch and connected Google tools are unavailable. Ragon still connects to the model on your node.

Full Access is unavailable while air gap is on. The policy does not cover commands you explicitly let run outside the sandbox, MCP servers you configured or shell commands you type yourself in the terminal. Start a fresh air-gapped session to exclude plugins already loaded by an open session.

With the air gap on, the client still talks to its primary. If this computer has none yet, it looks for one on
your local network and asks before it uses it. To name it yourself, run `ragon login --primary <name or address>` first.

Run `ragon airgapped` from your shell to check the configured level, or enter `/airgapped` to check the current session. See [Terminal configuration](../terminal/configuration.md) to set a default.

## Sessions and accounts

Ragon keeps terminal settings and saved sessions in `~/.ragon` by default. When migrating from another installation on first run, Ragon can copy settings and sessions. The migration excludes the prior cloud sign-in file.

Local accounts live on your primary node. Signed-in devices and sessions belong to an account, so two people sharing a node never see each other's threads or files, with one exception: an administrator may watch, read-only, another account's [linked host](../nodes/remote-sessions.md) and see its threads and progress, and each watch is written to the audit log. Whoever has root access to the node machine itself can also read what is stored there. [Admin mode](../apps/admin.md) checks administrator permissions and logs administrative actions. Destructive actions from a signed-in browser require confirmation and can require re-entering the password.

## This website {#this-website}

The docs store your theme and language choices in your browser. The product site's [privacy page](/en/privacy/) describes its optional advertising cookies and their controls.

On a Linux node, see [the network audit command](admin.md#ragon-admin-audit-egress) for checking what an agent session contacts.
