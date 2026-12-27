# Sessions on the primary

Start a session on your primary, see all your sessions in one list and continue on another machine.

!!! warning "Coming"
    This is not finished: it has not yet been proven between separate computers. Use
    [a client connected to your node](connect.md) for daily work. The text below describes how it is
    meant to work.

With more than one node, your **primary** (the node you sign in to) runs every session, lets one client see every node's sessions, and lets you drive a session on one machine from another. Cloud tasks, which run in the background on your primary, are in [Away from home](remote.md#cloud-tasks-on-your-primary). A primary on macOS or Windows cannot run cloud tasks: they need a primary that runs Linux. Such a primary refuses a cloud task when you submit it.

Start a session on the primary with `ragon --remote`; sign in first with `ragon login` ([Accounts](accounts.md)).

## Where does my session run?

On the primary. The other nodes only compute the model, so a session cannot be placed on one: naming a node is refused with a message that names the primary. A session that already lives on a node from an earlier version stays there and can be resumed; it cannot be forked.

Show where your next session goes, and the state of the primary:

```bash
ragon node remote place
```

`ragon --remote` trusts the certificate your computer pinned for the primary when you signed in. If `ragon` uses the model of another node and that node's certificate is configured and readable, the connection trusts that certificate too. It uses your signed-in account, so there is nothing to paste. An address you type after `--remote` goes to Codex unchanged, without your account's token.

If the primary does not answer within 20 seconds, a bare `ragon --remote` stops with a message that names the node and suggests checking that the primary is up; it does not wait for it. While the node answers but its model server is still loading, it waits and shows the progress. A node you name by its address still takes you in with the sign-in it has cached; with nothing cached it answers "authentication server unreachable". While the primary cannot be reached, that node opens the sessions it already holds and refuses a new one with a message that names the primary.

## One list for all nodes

The primary shows your sessions from every node in one list, so `ragon agents --remote` (and any app that lists sessions) is complete wherever each session runs. Without `--remote`, `ragon agents` lists the sessions of the computer you are on. Opening a session sends you to the node that holds it; new sessions are placed as above. Approval prompts from several clients keep the usual rule: the first answer wins.

## Driving a session from another machine

Remote control links a machine to the primary so that another device can work in its sessions. On the machine that hosts the session run `ragon remote-control`. A machine on which `ragon` is not installed runs Codex's `codex remote-control` through `ragon relay-forward`, which carries it to the primary (`--port` and `--to https://<primary>:8000` change the defaults). Everything goes through your nodes; nothing goes to a vendor.

Only the **account that owns the host** can drive it: the terminal client, the [web UI](../apps/web.md) and the phone page all drive a linked host the same way, and a paired host becomes your first placement choice while it is linked.

### Control a paired computer from the desktop app

The desktop switch `[features] remote_sessions` defaults to off. To enable it, add `remote_sessions = true` under `[features]` in the agent configuration on both computers. Sign in with the same account on the same trusted primary.

On the computer with the chat, open **Settings › Connections › Control this computer**, turn on **Allow remote control** and get a pairing code. Enter that code under **Control other devices** on the other computer. Show your paired devices, select the computer and choose its chat. The chat shows the computer running the turn and displays terminal output and diffs as they arrive. When the turn waits for an approval or an answer, the chat says so; give it on the computer that runs the turn. Use **Return to local chats** to close the connection and return to your original chat. To end hosting while the app stays open, turn **Allow remote control** off on the host, or revoke one device under **Paired devices**. The pairing belongs to the one device that entered the code.

An **administrator** may *watch* another account's linked host, read-only, to help:

```bash
ragon --remote <primary address> --watch <host id>
```

The administrator can see the account's threads and progress in a read-only watch. In 0.9.13 that includes Coordinator, the account's home session. Each watch writes an audit line on the primary.

### What the `remote_sessions` switch covers

`[features] remote_sessions` is off by default. It turns on:

- in the terminal: ordinary `ragon` chats share one background server, so one terminal can resume a chat that is open in another. A chat joins only when its terminal has exactly the environment the server was started from, including window and session names such as `WINDOWID`. Otherwise it runs on its own, as without the switch, and says so;
- for that background server: `ragon app-server daemon update` updates it. It asks your primary, runs `ragon update` if the primary allows updates, and restarts the server from the updated `ragon`. While a chat is at work, the server is not restarted, and the update takes effect when it is next started. On Windows, run it from a terminal without administrator rights;
- in the desktop app: controlling a paired computer, connections over SSH and the list of [cloud tasks](remote.md#cloud-tasks-on-your-primary); on macOS and Windows also `ragon app` fetching the app's installer when it is not installed;
- on the primary: the registry of computers that run commands for a session, the settings an operator gives an account for its remote sessions, uncommitted changes in a cloud task, and [voice in shared remote sessions](remote.md#running-sessions-from-another-computer);
- on the phone page: opening a chat of a [linked computer](#using-the-phone-page) from its notification, and notifications while the page is closed;
- on a computer that runs such commands: `ragon exec-server` with `--remote-transport direct`, which refuses to start while the switch is off.

The switch is `remote_sessions = true` under `[features]` in the agent configuration, `~/.ragon/config.toml`, of the computer it is for. On the Linux primary that hosts shared sessions, the model gate reads this switch when the server starts. After changing it there, run `ragon-admin server stop` and then `ragon-admin server start`.

An open desktop app follows a change of the switch within a few seconds. When you turn it off, other computers lose their access to this one, connections from this app to other computers and over SSH end, and **Keep computer awake** stops. A turn that is already running goes on where it runs. When you turn it on again, access you had allowed comes back, unless the app was started with the switch off: then restart it.

Attaching to a session on a node is **not** part of it: `ragon --remote`, `--watch` and the web UI work the same with the switch off.

## Using the phone page

Open the primary's [web page](../apps/web.md#open-it-from-a-phone-or-another-computer) in your phone's browser
and sign in. Use the primary's address on the local network or on your
[private overlay](remote.md). You can open a session and respond to its approval prompts from
the phone. For work that keeps running after you close the browser, use
[cloud tasks on your primary](remote.md#cloud-tasks-on-your-primary).

With `remote_sessions` on, **Notify me when a session needs me** asks this phone's browser to show a
notification when a turn ends or an approval is waiting, on the primary or on a computer linked to
your account, also while the page is closed. Tapping it opens that chat on that computer. It is off
until you turn it on in each browser, and turning it off, signing out or removing the computer's
access stops it. Things to know:

- The message goes through the push service of the browser's maker (Google, Mozilla, Apple or
  Microsoft). It is encrypted, and names only the kind of event and internal ids, never chat text,
  a project or a computer.
- Nothing is sent while the primary's air gap is on.
- After `ragon web` restarts, open the page once so that notifications go on.
- The browser needs an `https` address for the page, and Safari on an iPhone offers no
  notifications for it.

!!! warning "Public web sign-in"
    Anyone who obtains a public-facing administrator's password can sign in to the node as that
    administrator. That account can reach the admin pages and use Full Access, which can run
    commands and access files and connected apps under the node account.

    See [The page on the internet](public-page.md).
