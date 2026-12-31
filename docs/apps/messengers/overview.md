# Phone messengers

Send a question to Ragon from a phone messenger and get the answer in the same chat.

Pick a messenger below and follow its setup on the node. If you already use Signal and have a Linux node, [Signal in Note to Self](signal.md) is a direct starting point.

| Messenger | Where messages go |
| --- | --- |
| **Signal** | [Use Signal](signal.md) with your own linked account and end-to-end encryption in Note to Self. |
| **Matrix** | [Use Matrix](matrix.md) on your own homeserver, reached over a private network. |
| **Telegram** | [Use Telegram](telegram.md) with a bot you create. Telegram can read messages sent through the bot. |
| **Discord** | [Use Discord](discord.md) with your own bot. Discord can read messages sent through the bot. |
| **KakaoTalk** | [Use KakaoTalk](kakaotalk.md) through a channel and a public callback address for the node. Kakao can read the messages. |
| **WeChat** | [Use WeChat](wechat.md) through Tencent's ClawBot connection. Tencent can read the messages. |

Each messenger is off until you set it up. For a group workflow, check the individual messenger's availability. Signal can answer in [groups you allow](signal.md#signal-groups). The [unofficial WeChat add-on](../../messengers-wechat-addon.md) describes a separate third-party route and its risks.

## Use your phone chat

Send a short question first to confirm setup. Each bridge has its own support for attachments, commands and approvals. Check the page for your messenger before sending a file or expecting an approval button.

Phone messenger chats use the bridge's account binding. On a shared node, pair through your own Ragon sign-in where supported. See [Accounts](../../nodes/accounts.md).

## Keep or start a conversation

By default, a message after a pause continues your current thread. Send `/new` to
start a fresh thread or `/use N` to return to a recent one from `/threads`.

The shared setting is `new_thread_after_hours` in the `[chat]` table of the
node's user configuration at `~/.config/dreamference/config.toml`. Its default
is `0` (off). A saved value keeps working. Set a positive number of hours to
start a new thread automatically after that much inactivity.

## Browser approvals from a private chat

Phone browser approvals are off by default. To enable them, set this in the node's Ragon
home `config.toml` (normally `~/.ragon/config.toml`):

```toml
[features]
remote_browser_approvals = true
```

With the feature on, an eligible private chat can use the node's clean browser and answer
its approval prompts from the phone. The node's browser policy still applies. Restart the
shared app-server after enabling the switch to give chats that were already open access to
the browser. An unanswered browser approval expires after five minutes.

## WeCom and the shared KakaoTalk relay

These integrations require `messenger_groups` in the node's user configuration at
`~/.config/dreamference/config.toml`. It defaults to off.

```toml
[features]
messenger_groups = true
```

- For WeCom, run `ragon chat wecom setup` and then `ragon chat start`. Tencent can read the bot's
  messages. To add a group and name its members, follow [Groups on each messenger](groups.md).
- To use the shared KakaoTalk relay, run `ragon chat kakao relay on` before
  `ragon chat kakao setup`. The shared relay reads messages and replies while forwarding them.
  A configured private hooks listener takes precedence.

After changing the switch, restart the bridge. Use `ragon chat wecom off` or
`ragon chat kakao relay off` to remove the corresponding setup.

At `/airgapped on`, Signal, Telegram, Discord, KakaoTalk, WeChat and WeCom pause. A Telegram or Discord message still waiting for that messenger's rate limit is then withheld, and the chat gets one line about it; a waiting Matrix message is sent, because Matrix stays on the node. A private Matrix homeserver on the node can keep working. You can also use the [Web UI](../web.md) from your phone.

## Message log for the Admin

The node can keep the private messages of the KakaoTalk, WeChat and WeCom bridges, received and
sent, for 30 days, so that an admin can read them. It is off by default, and nothing is kept until
you turn it on. Tell the people who write to the node before you do. To turn it on, set this in the
node's user configuration at `~/.config/dreamference/config.toml`:

```toml
[features]
message_log = true
```

- An admin of the primary node reads the log in the Admin UI, on the Fleet audit log page. Other users cannot.
- The Admin UI shows the log of the primary node only. Another node with the switch on keeps its own
  file, which no page shows. Group messages are never in it.
- Each entry holds the time, the direction, the chat, the sender and the message text. Chat and sender
  are the messenger's own user ID. On WeCom that is the member's `userid`, which an organisation can
  set to the employee's account name, so the log can name people.
- The log is a private file on the node, readable by the node's own user. Messages older than 30
  days are removed while a bridge runs, also after the switch is turned off.
- The bridge notices a change of the switch within a minute; no restart is needed.
