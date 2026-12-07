# KakaoTalk

**Not in a release yet.** KakaoTalk is built and tested against a stand-in of Kakao's servers, not yet against a real Kakao account.

KakaoTalk is a less private messenger: Kakao's servers carry every message you and the bot exchange: **Kakao reads the messages**. Use it only for questions you would not mind Kakao reading.

Ragon talks to KakaoTalk through a chatbot you create in Kakao's chatbot admin center and link to a Kakao Channel. Kakao calls your node with each message (a *skill* request) and Ragon answers. Kakao allows five seconds for a reply, so Ragon answers at once and delivers the real answer to a one-time callback address Kakao supplies with the request, within five minutes; a turn that runs longer waits until you tap **Answer**. Approvals come as two buttons, **Approve** and **Decline**. Images you send are fetched and read; images the agent makes are sent back through a short-lived link.

Kakao has to reach your node from the internet, and a home node has no inbound port. There are two ways in:

- **Your own relay box.** The box ends the connection with Kakao's servers and passes it on to your node inside your own tunnel, so it sees ciphertext only.
- **The shared relay run by the Ragon project**, for a user with no relay box. It is off unless you turn it on, and it works differently, as the next section says.

## What the shared relay reads

The shared relay run by the Ragon project reads your KakaoTalk messages and the answers while it passes them on. It stores none of them. Use your own relay box to keep them from it.

In plain words: the shared relay ends the connection with Kakao for the project's names, so every KakaoTalk message to your node, and every answer back, is plain text inside the relay's process for a moment. It also sees the name called, the time, the sizes and the address of Kakao's servers. It writes none of that to disk and its logs hold counts only, but whoever runs the relay, or anyone who takes over its host, can read those messages while they pass, and a change to the relay's code could keep them. It then sends them on to your node over your node's own outbound tunnel. That is the project's choice for users with no relay box, and the cost is stated here, not softened.

- `ragon chat kakao relay on` shows that sentence, asks you to type `yes`, and refuses to go on without it. Nothing connects before that.
- `ragon chat kakao relay status` repeats it.
- `ragon chat kakao relay off` ends the relay and frees your name.

## Turning it on

1. Create a Kakao Channel and a chatbot in Kakao's chatbot admin center and link them; deploy the bot (Kakao says up to 30 minutes).
2. Choose the way in: your own relay box, or `ragon chat kakao relay on`. With the shared relay, setup prints your skill URL; paste it into the chatbot admin center as a skill and keep it private, since the secret in it is what lets a request in.
3. Pair your account: add the channel as a friend in KakaoTalk and send `/pair <code>` with a one-time pairing code from the node. The command that prints the code and the matching setup, users and off commands are not built yet, so a paired account can only be made in tests today. Then run `ragon chat start`.

Only paired accounts are answered. Anyone else gets one fixed line, at most once a day, and nothing else happens.

## Limits

- Images only, up to 20 MB; other files are refused with a line saying so.
- No push: Ragon cannot message you first, so Night Shift's morning report and the other notices wait for your next message and arrive when you tap **Answer**.
- While the air gap is on (`/airgapped on`), KakaoTalk pauses and answers one line.

While KakaoTalk is on, [`ragon-admin audit egress`](../../reference/admin.md) lists it as a declared exception.
