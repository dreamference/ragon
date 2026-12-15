# WeChat with an unofficial client (add-on)

**This uses an unofficial client. It is against WeChat's terms. Your WeChat account can be restricted or banned.**

This page is for people who want a WeChat route that Ragon does not provide. Ragon's own WeChat routes are on the [phone messengers](apps/messengers/overview.md) page; use one of those first. Nothing here is part of Ragon.

## What this is, and is not

- Ragon ships no installer, no setup command and no code for it. Nothing of Ragon's is injected into WeChat, and nothing in Ragon's programs talks to WeChat on this route.
- You install a third-party tool yourself, for example [wechaty](https://github.com/wechaty/wechaty) (a framework that needs a "puppet" for the way it reaches WeChat) or [wxauto](https://github.com/cluic/wxauto) (it drives the Windows desktop client). Their projects, licences and risks are theirs.
- The tool receives your WeChat messages and sends them to the node's chat completions API. Ragon sees ordinary requests and does not know WeChat is involved.
- [`ragon-admin audit egress`](reference/admin.md) does not list it, because nothing of Ragon's makes those calls.

## What can go wrong

- WeChat's Security Center announced in April 2025 that it acts against tools that obtain or use WeChat data by code injection, screen recording or dumping. Accounts using such tools have been reported restricted.
- Web login is closed for most accounts. Tools that hook the desktop client break on each desktop update. Services built on the iPad protocol depend on a vendor that can vanish.
- The working tools need a Windows machine running the WeChat desktop client.

## Connecting a tool to Ragon

1. Mint a named API key on a node with accounts. The mint prints the model gate's base URL and the certificate authority for the node. [Accounts and API keys](nodes/accounts.md#api-keys)
2. In the tool, enter that base URL (for example, `https://<node>.local:8000/v1`) and the key. Configure it to trust the node's certificate authority.
3. The tool sends `POST https://<node>.local:8000/v1/chat/completions` to the authenticated model gate with `Authorization: Bearer <key>`. Use the host and port printed for your node.

Everything you send through the tool is read by WeChat and by the tool's author or vendor as well as by Ragon. Use it only for questions you would not mind them reading.
