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

Signal links the bridge as a device on your own account. The linked device receives the account's incoming messages. For the Note to Self setup, Ragon answers that chat and discards other messages. Keep the keys on the node protected and remove the linked device in Signal when you stop using it.

Ragon's replies appear in Note to Self. Keep the chat open if you want to follow a reply from your own linked device. At `/airgapped on`, the bridge pauses.

## Check or remove the bridge

- `ragon signal status` checks the connection.
- `ragon signal stop` pauses the bridge and `ragon signal start` starts it again.
- `ragon signal remove` removes the bridge from the node. Also remove **Ragon** in **Signal › Settings › Linked devices**.
