# Web UI

Open Ask and Work in a browser to use Ragon on your computer or another device.

![The signed-in web page with its menu open on the Ask and Work entry points](../assets/desktop/web.png){ width="1280" height="800" loading="lazy" }

## Open Ragon {#ragon-web-ask-and-work-in-a-browser}

On a [standalone Mac node](../nodes/mac.md#mac-node-limitations), use `ragon` in a terminal because the node has no accounts service for browser sign-in. If the Mac belongs to a cluster, open the primary's web UI.

On the computer running Ragon, open the browser from a terminal:

```bash
ragon web start
ragon web open
```

The page opens only for the one account that this `ragon web` serves, with its username and password or, where the administrator has set it up, with [company sign-in](../nodes/enterprise-sign-in.md); another account is refused. If you have no account yet, run `ragon login` on the node first. Choose **Ask** for a question or **Work** for a project. The default local port is 3100. Use `ragon web status` to see where the service is running and `ragon web stop` to stop it.

If your node already serves the page to other devices, use `ragon web open` by itself to keep its existing network settings.

## Open it from a phone or another computer

Follow [Connect from another computer](../nodes/connect.md) to share the web UI on a trusted local network. In the other device's browser, open the node's network address on port 3100, or `https://ragon.local` on a DGX Spark or Linux node where the installer opened it, and sign in with the same account. If the service uses a custom port, `ragon web status` shows it. To connect from elsewhere, use [Away from home](../nodes/remote.md). Dictation in another device's browser needs HTTPS and microphone permission.

Phone messengers have their own setup. For answers inside Signal or another chat app, see [Phone messengers](messengers/overview.md).

## Several nodes: the page is on the primary

With several nodes, the primary serves the web UI and stores the project folders created from it. When a member can find the primary, opening the member's web address redirects you to the primary. A member that joined the cluster with a certificate serves its web UI to nobody else: a page opens on the primary, and a program that still calls the member gets an error that names the primary. [Accounts](../nodes/accounts.md) explains what the primary does.

## Sign-in and settings

- Open `/account` to manage your sessions, API keys, messenger bindings and password. Choose **Log out** in the profile menu (or **Sign out** on `/account`) when you finish on a shared browser.
- An account with the administrator role can open [Admin](admin.md) from the top bar and may be asked for its password again before a sensitive action.
- In **Settings › Appearance**, choose **System**, **Light** or **Dark**. The browser remembers its own choice.
- If an image search or microphone control is unavailable, see [Ask](ask.md).
