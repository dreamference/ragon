# WeChat (ClawBot)

**Not in a release yet.** This route is built and tested against a stand-in of Tencent's iLink service, not yet against a real WeChat account.

WeChat is a less private messenger: **Tencent reads the messages** you and the bot exchange. Use it only for questions you would not mind Tencent reading. This page covers the route Tencent publishes (ClawBot, through iLink). Using an unofficial client instead is against WeChat's terms and is on the [add-on page](../../messengers-wechat-addon.md), after the warning at its top.

ClawBot needs a personal WeChat account on an iPhone with the ClawBot plugin under Me → Settings → Plugins. Tencent is rolling it out in stages: if you do not see it, this route is not available to your account yet. Tencent can also change or end the programme, or stop clients it does not recognise, at any time.

1. On the node, run `ragon chat wechat setup`. It asks you to type `yes` to the warning above, then prints a QR code. Scan it in WeChat and enter the PIN if asked. You are paired at once.
2. Run `ragon chat start`, then write to the bot in WeChat.

Approvals are text: the bot shows what it wants to do with a four-character code, and you reply `YES`, `NO`, `是` or `否` (or the code). A question with options is answered by the option's number. Images and files up to 20 MB go both ways; video, voice and stickers are not taken. Progress is one "working…" line, not a live edit.

WeChat only lets the bot **reply** to a message you sent: there is no push. Night Shift's morning report and the other notices never go to WeChat.

`ragon chat wechat users` lists who is paired, `ragon chat wechat remove <id>` removes one, and `ragon chat wechat off` deletes the stored token and the pairings. Also remove the bot in WeChat's plugin page, because unbinding there is Tencent's. At `/airgapped on` WeChat pauses and answers one line. While it is on, [`ragon-admin audit egress`](../../reference/admin.md) lists it as a declared exception.
