# WeChat with an unofficial client (add-on)

**This uses an unofficial client. It is against WeChat's terms. Your WeChat account can be restricted or banned.**

This page is for people who want a WeChat route that Ragon does not provide. Ragon's own WeChat routes are on the [phone messengers](apps/messengers/overview.md) page; use one of those first. Nothing here is part of Ragon.

## What this is, and is not

- Ragon ships no installer, no setup command and no code for it. Nothing of Ragon's is injected into WeChat, and nothing in Ragon's programs talks to WeChat on this route.
- You install a third-party tool yourself, for example [wechaty](https://github.com/wechaty/wechaty) (a framework that needs a "puppet" for the way it reaches WeChat) or [wxauto](https://github.com/cluic/wxauto) (it drives the Windows desktop client). Their projects, licences and risks are theirs.
- The tool receives your WeChat messages and calls Ragon the way any program calls an OpenAI-compatible server (the model gate's base URL). Ragon sees ordinary requests and does not know WeChat is involved.
- [`ragon-admin audit egress`](reference/admin.md) does not list it, because nothing of Ragon's makes those calls.

## What can go wrong

- WeChat's Security Center announced in April 2025 that it acts against tools that obtain or use WeChat data by code injection, screen recording or dumping. Accounts using such tools have been reported restricted.
- Web login is closed for most accounts. Tools that hook the desktop client break on each desktop update. Services built on the iPad protocol depend on a vendor that can vanish.
- The working tools need a Windows machine running the WeChat desktop client.

## Connecting a tool to Ragon

1. Mint an API key as described in [Accounts](nodes/accounts.md#api-keys). The mint prints the OpenAI-compatible base URL of your node's model gate (it ends in `/v1`) next to the key.
2. In the third-party tool, set the server address to that printed base URL and the key to the one you minted. How it does that is in its own documentation.

The web interface of `ragon web` is not that endpoint: it does not answer OpenAI-style requests, so do not point the tool at it.

Everything you send through the tool is read by WeChat and by the tool's author or vendor as well as by Ragon. Use it only for questions you would not mind them reading.
