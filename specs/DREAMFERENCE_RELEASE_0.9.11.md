# Ragon 0.9.11 — release notes

Release notes for version 0.9.11. The 19 translations go in `docs/releases/0.9.11/` once this English text is
final; the release job makes `en.md` from this file.

---

## Ragon 0.9.11

**Ragon 0.9.11 lets you reach Ragon from more places and share it with more people:** company sign-in, two more
messengers, and Ask in Admin to explain what a node is doing.

### What you get

- **Ask in Admin.** Ask a question about your node in any language. Ask explains and links to the page where you make the change. It was tested in English.
- **Company sign-in.** People can sign in to the desktop app and the terminal with your company's own OpenID Connect provider. The web page still needs a Ragon username and password. It is off until an administrator sets it up.
- **One web page for all your nodes.** The web page is served by the primary node, and a secondary node sends your browser there. Every browser signs in with a Ragon username and password.
- **More ways to reach Ragon from your phone:** KakaoTalk and WeChat, and Signal groups that you allow one by one. These services are not all private; setup tells you what each provider can read.

### Before and after you update

1. **Updating:** update a client or a node with `ragon update`, or re-run the release installer (`install.sh`, `install.ps1`).
2. **Mac node:** to move from 0.9.10.1, run `install.sh --role node` again.
3. **Web page:** have your Ragon username and password ready. If there is no account yet, create it on the node with `ragon login`.
4. **Safer defaults:** sandbox and hook settings are hardened.

### Known issues

- **Use a node only on a home network where you trust every device.** On a Linux or Mac node, the web page's usual address starts with `http://`, so signing in and changing your password are not encrypted there. On a device that trusts the node's certificate, open the page with `https://` instead. A fix is planned for 0.9.12.
- **With several nodes, open the primary node's page yourself.** When a secondary node forwards your browser to the primary, another device on your network could answer in the primary's place and show a false sign-in page. Bookmark the primary's own `https://` address and use that. A fix is planned for 0.9.12.
- **A model server on another machine can receive its key unencrypted.** If Ragon reaches it over `http://`, image search and Night Shift send the key in readable form. Keep the model server on the same computer, or use this only on a home network you trust. A fix is planned for 0.9.12.
- **The desktop app's preview tab can cause network traffic with `/airgapped on`.** A web page open in the tab can still cause DNS and multicast traffic through WebRTC. 0.9.10.1 does the same. Keep the preview tab closed while `/airgapped` is on. A fix is planned for 0.9.12.
- **With the air gap on, name your node.** Use `ragon node use <name or address>`. If no node is named, the client still looks for one on your local network and sends your prompt to a node it finds. It does not search outside your local network. The same search is in 0.9.10.1.
- **Signing out may not hold while a sign-in refresh is still on its way.** The refresh can bring the session back, so on a shared computer, reload the page after you sign out and check that you are signed out. The node also does not check that the two parts of a sign-in belong to the same account. Both were already so in 0.9.10.1. New in 0.9.11: a copy of a browser's older refresh token can keep working for as long as that browser's session lives. A fix is planned for 0.9.12.
- **The web page does not open with company sign-in yet.** After the company sign-in it asks for a Ragon username and password. Someone who has only a company account can use the desktop app or the terminal. A fix is planned for 0.9.12.
- **Admin in the desktop app does not open for an account that signs in with company sign-in.** Open Admin in the web page instead, with the Ragon username and password set for that account. A fix is planned for 0.9.12.
- **The desktop app shows no Admin button on a node without accounts.** A fix is planned for 0.9.12.
- **Signal needs a node with accounts.** On a node without accounts, Signal cannot be set up; turn accounts on first. A fix is planned for 0.9.12.
- **A Mac node needs an Apple M5 chip or later.** It does not start on M1, M2 or M4, and M3 has not been measured. M4 and older Macs work as clients. M4 and M3 Macs return as nodes in 0.9.12. Support for M2 is planned for 0.9.12.
- **On a Mac node, a long prompt can get a wrong first word.** We saw it on one prompt of about 32,000 tokens, with the Neural Engine helping to read the prompt; how often it happens is not measured yet. 0.9.10.1 has the same engine. A fix is planned for 0.9.12.
- **On a Mac node, a short answer can contain a stray `</think>` and then repeat itself.** We saw it in a test with one short question; the answer itself was right each time. 0.9.10.1 does the same.
- **Windows and Mac nodes still do less than a DGX Spark node.** They have no web search, voice, image search or forge, and do not accept images. A Mac node also takes no pairing, model copy or Night Shift tasks.
- **A Mac node does not take cloud tasks.** A task that `ragon cloud` places on a Mac node ends as failed. Run cloud tasks on a Linux node.
- **Scheduled automations run on Linux only in this release.** On Mac and Windows the desktop app saves an automation, but it does not run. A fix is planned for 0.9.12.
- **When the connection to the node goes silent during an answer, the client can keep waiting without an end.** In our tests on macOS and Windows it was still waiting when we stopped it after 10 minutes. Stop it and resume the session. If the connection was lost right at the start, there may be no session to resume; ask again then. 0.9.10.1 does the same.
- **On Windows, commands and file changes take longer.** Ragon now starts PowerShell before and after each command, after each file change and at the end of an answer. On one test PC with a slow PowerShell start, each start took about 1.8 seconds. A fix is planned for 0.9.12.
- **On Windows, uninstalling after an update leaves the install folder behind.** If Ragon was updated with `ragon update`, `ragon uninstall` leaves an empty `.install.lock` file in that folder; delete the folder by hand. 0.9.10.1 does the same.
- **`ragon desk undo` does not work on Windows yet.** No snapshot is kept before Ragon changes a file there, so make your own copy of important files first.
- **Ask only advises in 0.9.11.** It explains and links to the page where you make a change, and it can be wrong. In the safety and quality check in the browser it passed 44 of 45 required questions; the other one failed because of the test setup, and no unsafe action was seen.

---

Release checklist: the steps in `docs/dev/release-runbook.md`.
