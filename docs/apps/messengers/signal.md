# Signal in Note to Self

Ask Ragon in Signal's end-to-end encrypted Note to Self chat.

## Link Signal on a Linux node

On the node, run:

```bash
ragon signal setup
```

Setup shows what it will install and asks for administrator permission. When the QR code appears, open **Signal › Settings › Linked devices** on your phone and link the device. If Signal offers to transfer your message history, choose **Don’t transfer**. Then send `/help` or a short question in [Note to Self](https://support.signal.org/hc/en-us/articles/360043272451-Note-to-Self).

This guide covers the Linux setup. Use `ragon signal setup --dry-run` to preview it.

[![Signal](/assets/brands/signal/Signal-Lockup-Ultramarine.svg#only-light){ width="140" loading="lazy" }![Signal](/assets/brands/signal/Signal-Lockup-White.svg#only-dark){ width="140" loading="lazy" }](https://signal.org/){ rel="noopener" }

For Signal. Signal, the Signal logo, and all related names, designs, and slogans are registered trademarks of Signal Technology Foundation.

## Move an existing bridge to your Ragon account

When `ragon signal migrate` prompts you, send an ordinary question in Note to Self. The old device is retired after Signal accepts part of Ragon's answer through the new account binding. If the command times out, wait for the answer and run it again.

## What linking shares

Your thread continues after a pause by default. See [conversation settings](overview.md#keep-or-start-a-conversation) to start fresh or enable a timeout.

Signal links the bridge as a device on your own account. The linked device receives the account's incoming messages. Ragon answers Note to Self and any [group you allow](#signal-groups), and discards other messages. Keep the keys on the node protected and remove the linked device in Signal when you stop using it.

Ragon's replies appear in Note to Self. Keep the chat open if you want to follow a reply from your own linked device. At `/airgapped on`, the bridge pauses.

## Signal groups {#signal-groups}

Signal groups work through the same linked account, and the risk is yours to accept before the
first group is allowed. `ragon signal group allow GROUP-ID` prints the three points below and asks
you to type `yes`:

- The bridge sees every message of every Signal group you are in, not only the allowed ones and not only the tagged ones. Signal gives a linked device the whole account; there is no per-group or mention-only filter on the account's side. The bridge drops a message of a group that is not allowed, or that does not tag you, without storing or forwarding it, but it has read it.
- The bot speaks as you. Its answers appear in the group under your own name and number, marked only by the "Ragon:" prefix; other members cannot tell a reply you typed from one the model wrote except by that prefix.
- A mention of you is the tag. In an allowed group, a member who mentions you for a human reason also reaches the bot. Members you have not named are answered only if you turn on `messenger_groups`: they get answers and web search, with no files, commands or approvals. While it is off, the bridge drops their tags.

In an allowed group, the bridge answers a tag from you or a member you named with
`ragon signal group member add GROUP-ID USER-ID`. A mention of your account or a quote of
a bridge answer counts as a tag. Each part of the reply goes into the group with the
"Ragon:" prefix. Group turns are
plain Ask turns; every approval in a group is declined. `ragon signal group disallow GROUP-ID`
stops the bridge answering in a group from its next message, and `ragon signal group list` shows
what is allowed.

To let the other members of your allowed groups ask questions too, set this in
`~/.config/dreamference/config.toml` on the primary:

```toml
[features]
messenger_groups = true
```

It is off by default and takes effect within a minute, in every group you have allowed. Such a
question gets a conversation of its own, which cannot see your files, your other conversations or
what named members asked. Each person gets up to 10 answers an hour, and each group up to 60.

Groups need the linked mode; a bridge with a number of its own is in none of your
groups.

## Check or remove the bridge

- `ragon signal status` checks the connection.
- `ragon signal stop` pauses the bridge and `ragon signal start` starts it again.
- `ragon signal remove` removes the bridge from the node. Also remove **Ragon** in **Signal › Settings › Linked devices**.
