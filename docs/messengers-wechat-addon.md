# WeChat with an unofficial client

**This uses an unofficial client. It is against WeChat's terms. Your WeChat account can be restricted or banned.**

A third-party client can pass WeChat messages to your Ragon node's API. For a setup supplied by Ragon, follow [WeChat](apps/messengers/wechat.md).

## Connect a third-party client

1. Choose and configure a client with its own instructions, such as [wechaty](https://github.com/wechaty/wechaty) or [wxauto](https://github.com/cluic/wxauto).
2. On a Ragon node with accounts, create a named [API key](nodes/accounts.md#api-keys). Copy the base URL of the model gate, printed with the key, and configure the client to trust the node's certificate authority.
3. Configure the client to send requests to `POST https://ragon.local/v1/chat/completions` using `Authorization: Bearer <key>`. Use the address printed for your node.

The third-party client and WeChat handle the messages and replies. Share only information you are willing to give those services.
