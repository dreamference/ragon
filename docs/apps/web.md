# Web UI

**`ragon web`** is Ragon in a browser: Ask and Work, the same page as the
[desktop app](desktop/use.md), served by `ragon` itself on port 3100.

## `ragon web`: Ask and Work in a browser

```bash
ragon web start               # run it as a user service (loopback only)
ragon web open                # open the page in this machine's browser
ragon web status              # whether it runs and where
ragon web stop
```

The page opens on **Ask**, questions with no project, each in a scratch folder of its own; **Work**,
your projects and their chats, is one click away. Work behaves as in the desktop app: Full Access
can be chosen unless `/airgapped` is on, and `!command` in the composer runs in your own shell on
the machine running `ragon web`, with no sandbox (refused at `/airgapped on`).

The page follows the browser's light or dark theme. **Settings › Appearance** can keep it on
**Light** or **Dark** instead; a browser remembers that choice for itself, so a phone and a computer
can differ.

### Signing in

Every browser signs in with the username and password of the Ragon account that this `ragon web`
serves; another account is refused. This is the only way into the page, on this machine too.
`ragon web open` only opens the page: it carries no link or code that signs you in. The desktop app's
window signs in the same way.

- **Where.** The form is offered wherever the page is reached: on the machine itself, on the home
  network, through remote access on the overlay, and on a public address. A node reachable on a
  public address needs a strong password.
- **No account yet.** Create the first account on the machine itself with `ragon login`, then sign
  in on the page.
- **No empty passwords.** An account that has none (from an older version) is asked to choose one
  at its next sign-in, in the page or in the terminal.
- **What a signed-in browser may do.** Everything the account may: Ask and Work, and Admin if it is
  an `admin` account. The role is checked on every request, so a demoted account loses Admin at
  once.
- **Staying signed in.** The browser stays signed in for 30 days, renewed while you use it; one
  unused for 30 days asks again. It is listed under the account's devices on the **Account** page,
  where you can remove it; **Sign out** in the account menu ends it at once. Dangerous Admin
  actions still ask for the password again.
- **Wrong passwords.** Each wrong try makes the next one wait longer. After ten, password sign-in
  for that account from that address is locked for 15 minutes; browsers already signed in keep
  working. A slower limit per account also stops guesses spread over many addresses.

Pairing was removed in 0.9.11. A browser or phone paired with an earlier version is signed out at
the update and shows once: "Pairing was replaced by sign-in. Use your Ragon username and password."

When signed in with an `admin` account, the top bar shows **Ask / Work / Admin**: Admin opens the fleet dashboard, durable jobs, node and account controls, sidecars and the air-gap switch, TLS key and certificate inventory, and scrubbed support bundles. See [Admin mode](admin.md).

### Several nodes: the page is on the primary

With more than one node, only the **primary** (the node that keeps the accounts, see
[Accounts](../nodes/accounts.md)) serves the web UI, and project folders made through it live there.
Opening any other node's address, or an old bookmark of it, sends your browser on to the same page on
the primary; that node serves nothing else (it keeps only the automations API the primary uses to
hand it work). `ragon web open` on such a node opens the primary's page,
and `ragon web status` there says where it is. If the primary cannot be found on the network, the
other node says so in one line. Work started from the primary's page can still run on another node.
A single node, and the desktop app on any machine, are unchanged.

### A phone or another computer

On a node (`ragon-admin node enable`, which also starts `ragon web` on the local network), open the
node's address in the other device's browser and sign in with your username and password, as
above. Only the account that this `ragon web` serves gets in; another account is refused. If the device is on another network, such as your Tailscale network, use the node's address
on that network.

The phone messengers (Signal, Telegram, `ragon chat`) keep their own binding; they are not the web
page. `ragon web devices` and `ragon web revoke <device>` list and remove those bridges and sync
agents.

From another device the page is text only: the microphone and the clipboard buttons need a secure
connection, which plain HTTP on the local network is not (selecting and copying text still works).

## Image search and voice

Two local services add pictures and dictation to Ask, in the browser and in the app:

```bash
ragon-admin searxng start     # web search, which image search uses too
ragon-admin images start      # image search: the agent gets an `image_search` tool
ragon-admin voice start       # speech-to-text for the microphone button (Whisper, on the CPU)
```

- **Images.** Ask for pictures ("show me a petrel in flight") and the agent searches the web, has
  the served model pick the best matches, and keeps them on this machine. They appear in the answer,
  served by `ragon web` and the app from that local copy. Off at `/airgapped on`.
- **Voice.** The microphone button in the composer records; press it again and the text appears in the
  composer, for you to read before sending. Transcription runs on this machine, so it works at
  `/airgapped on`. The button is shown in the app and in a browser on this machine; from another
  device the page is text only (see above).

On a node, `ragon-admin server start` starts both when they are missing, as it starts the Google service; if one fails it prints a warning naming the command to retry, and the model starts anyway. `ragon-admin images status` and `ragon-admin voice status` show whether each runs.
