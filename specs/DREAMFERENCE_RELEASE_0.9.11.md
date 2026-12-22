# Ragon 0.9.11 — release notes

Release notes for version 0.9.11. The 19 translations go in `docs/releases/0.9.11/` once this English text is
final; the release job makes `en.md` from this file.

---

## Ragon 0.9.11

**Ragon 0.9.11 lets you reach Ragon from more places and share it with more people:** company sign-in, two more
messengers, sessions that run on any of your nodes, and Ask in Admin to explain what a node is doing.

### What you get

- **Ask in Admin.** Ask a question about your node in any language. Ask explains and links to the page where you make the change. It was tested in English.
- **Company sign-in.** People can sign in with your company's own OpenID Connect provider. It is off until an administrator sets it up.
- **One web page for all your nodes.** The web page is served by the primary node, and a secondary node sends your browser there. Every browser signs in with a Ragon username and password.
- **More ways to reach Ragon from your phone:** KakaoTalk and WeChat, and Signal groups that you allow one by one. These services are not all private; setup tells you what each provider can read.
- **Sessions on any node.** With more than one node, `ragon --remote` picks where a session runs, and you can see the sessions of all your nodes from one place.
- **More Macs can be a node.** M3 and M4 Macs with at least 48 GB are now accepted; they are expected to answer more slowly than an M5, which is not yet proven or measured.

### Before and after you update

1. **Updating:** update a client or a node with `ragon update`, or re-run the release installer (`install.sh`, `install.ps1`).
2. **Mac node:** to move from 0.9.10.1, run `install.sh --role node` again.
3. **Web page:** have your Ragon username and password ready. If there is no account yet, create it on the node with `ragon login`.

### Known issues

- **Use a node only on a home network where you trust every device.** On a Linux or Mac node, the web page's usual address starts with `http://`, so signing in and changing your password are not encrypted there. On a device that trusts the node's certificate, open the page with `https://` instead. A fix is planned for 0.9.12.
- **With several nodes, open the primary node's page yourself.** When a secondary node forwards your browser to the primary, another device on your network could answer in the primary's place and show a false sign-in page. Bookmark the primary's own `https://` address and use that. A fix is planned for 0.9.12.
- **A model server on another machine can receive its key unencrypted.** If Ragon reaches it over `http://`, image search and Night Shift send the key in readable form. Keep the model server on the same computer, or use this only on a home network you trust. A fix is planned for 0.9.12.
- **The desktop app's preview tab can cause network traffic with `/airgapped on`.** A web page open in the tab can still cause DNS and multicast traffic through WebRTC. 0.9.10.1 does the same. Keep the preview tab closed while `/airgapped` is on. A fix is planned for 0.9.12.
- **Signing out may not hold while a sign-in refresh is still on its way.** The refresh can bring the session back, so on a shared computer, reload the page after you sign out and check that you are signed out. The node also does not check that the two parts of a sign-in belong to the same account. Both were already so in 0.9.10.1. New in 0.9.11: a copy of a browser's older refresh token can keep working for as long as that browser's session lives. A fix is planned for 0.9.12.
- **Signal needs a node with accounts.** On a node without accounts, Signal cannot be set up; turn accounts on first. A fix is planned for 0.9.12.
- **A Mac node needs an Apple M3 chip or later.** It does not start on M1 or M2. Support for M2 is planned for 0.9.12.
- **Windows and Mac nodes still do less than a DGX Spark node.** They have no web search, voice, image search or forge, and do not accept images. A Mac node also takes no pairing, model copy or Night Shift tasks.
- **On Windows, uninstalling after an update leaves the install folder behind.** If Ragon was updated with `ragon update`, `ragon uninstall` leaves an empty `.install.lock` file in that folder; delete the folder by hand. 0.9.10.1 does the same.
- **`ragon desk undo` does not work on Windows yet.** No snapshot is kept before Ragon changes a file there, so make your own copy of important files first.
- **Ask only advises in 0.9.11.** It explains and links to the page where you make a change, and it can be wrong. In the safety and quality check in the browser it passed 44 of 45 required questions; the other one failed because of the test setup, and no unsafe action was seen.

---

Release checklist: the steps in `docs/dev/release-runbook.md`.
