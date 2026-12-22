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

## What linking shares

Signal links the bridge as a device on your own account. The linked device receives the account's incoming messages. Ragon answers your Note to Self and the groups you allow, and discards other messages. Keep the keys on the node protected and remove the linked device in Signal when you stop using it.

Ragon's replies appear in Note to Self. Keep the chat open if you want to follow a reply from your own linked device. At `/airgapped on`, the bridge pauses.

## Groups

A group is read only after you allow it on the node with `ragon signal group allow GROUP-ID`, which shows these three points and asks you to type `yes`:

- The bridge sees every message of every Signal group you are in, not only the allowed ones and not only the tagged ones. Signal gives a linked device the whole account; there is no per-group or mention-only filter on the account's side. The bridge drops a message of a group that is not allowed, or that does not tag you, without storing or forwarding it, but it has read it.
- The bot speaks as you. Its answers appear in the group under your own name and number, marked only by the "Ragon:" prefix; other members cannot tell a reply you typed from one the model wrote except by that prefix.
- A mention of you is the tag. Members who mention you for a human reason also reach the bot in an allowed group; the answers-only profile still applies to everyone but you and the members you named.

In an allowed group, you and the members you name with `ragon signal group member add GROUP-ID USER-ID` get an answer when the message tags you; a tag from anyone else gets no answer. `ragon signal group disallow GROUP-ID` stops the answers, and `ragon signal group list` shows what is allowed. Groups need your own account linked, not a separate number.

## Check or remove the bridge

- `ragon signal status` checks the connection.
- `ragon signal stop` pauses the bridge and `ragon signal start` starts it again.
- `ragon signal remove` removes the bridge from the node. Also remove **Ragon** in **Signal › Settings › Linked devices**.
