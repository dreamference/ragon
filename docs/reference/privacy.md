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
| Install, update or download a model | The release host or package and model registries needed for that download. |
| Ask Ragon to search the web or find images | Your node's search service queries public search engines. Fetching a page or image contacts the site that hosts it. |
| Let the agent run a command that has network access, such as a package install or a `git fetch` | Whatever the command chooses to contact. You can keep sandboxed commands off the network with [air gap](#air-gapped-sessions) or with the [sandbox network setting](../terminal/permissions.md#the-network). |
| Turn on telemetry export as an administrator, on a Mac or Windows node (off by default) | The one collector that administrator sets and controls, over HTTPS: records of the node's operations, such as their names, timings and errors. |
| Connect Google services and ask Ragon to use them | Google receives read-only requests for the mail, files or events you asked Ragon to use. |
| Add a plugin from an online marketplace | The marketplace or repository host. An installed plugin can also make its own requests. |
| Use a paired messenger | The service that carries the chat. Telegram, Discord, KakaoTalk and WeChat can read your messages and Ragon's answers. Signal's Note to Self is end-to-end encrypted. See [Phone messengers](../apps/messengers/overview.md). |
| Turn on notifications on the phone page | The push service of that browser's maker (Google, Mozilla, Apple or Microsoft). Messages are encrypted and carry only the kind of event and internal ids. See [Remote sessions](../nodes/remote-sessions.md#using-the-phone-page). |
| Connect company sign-in | Your configured identity provider. See [Enterprise sign-in](../nodes/enterprise-sign-in.md). |

Treat mail as untrusted input for the agent: a message can carry instructions written to steer it. Check what Ragon proposes to do after it reads your mail.

Shell commands such as package installs can make their own network requests when permitted. On an advertised node, services can be reachable from other devices; `ragon web` asks them to sign in with a Ragon account. The Linux model gateway can listen on the local network and requiring model credentials is a node setting. See [Accounts](../nodes/accounts.md) for node access and [Connect from another computer](../nodes/connect.md) for client connections.

## The agent's sandbox

Use `/permissions` to choose what the agent can do. **Read Only** limits writes. Network access has its own setting and can be on in Read Only mode. **Workspace** lets the agent write within its allowed workspace. **Full Access** runs commands outside the sandbox.

The sandbox can reach some services already available to your local account while air gap is off. For example, access to the Docker socket can give a command control of the host.

Repository hooks in `.git/hooks` run when you commit from the desktop app. Inspect them before you commit in a repository you do not trust.

## Air-gapped sessions

Air gap blocks the network for commands in the agent's sandbox and masks host control sockets in the Linux sandbox. Web search, page fetch and connected Google tools are unavailable. Ragon still connects to the model on your node.

Full Access is unavailable while air gap is on. The policy does not cover commands you explicitly let run outside the sandbox, MCP servers you configured or shell commands you type yourself in the terminal. Start a fresh air-gapped session to exclude plugins already loaded by an open session.

With the air gap on, name your node (`ragon node use <name or address>`): if no node is named, the
client still looks for one on your local network and sends your prompt to a node it finds.

Run `ragon airgapped` from your shell to check the configured level, or enter `/airgapped` to check the current session. See [Terminal configuration](../terminal/configuration.md) to set a default.

## Sessions and accounts

Ragon keeps terminal settings and saved sessions in `~/.ragon` by default. When migrating from another installation on first run, Ragon can copy settings and sessions. The migration excludes the prior cloud sign-in file.

Local accounts live on your primary node. Signed-in devices and sessions belong to an account. [Admin mode](../apps/admin.md) checks administrator permissions and logs administrative actions. Destructive actions from a signed-in browser require confirmation and can require re-entering the password.

## This website {#this-website}

The docs store your theme and language choices in your browser. The product site's [privacy page](/en/privacy/) describes its optional advertising cookies and their controls.

On a Linux node, see [the network audit command](admin.md#ragon-admin-audit-egress) for checking what an agent session contacts.
