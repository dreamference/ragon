# Ragon 0.9.9.2 — release notes

Version 0.9.9.2, a patch release on `release/0.9.9.2`: `v0.9.9.1` plus the fixes for accounts on a shared node, picked from main (the pick list is in the branch log, `git log v0.9.9.1..v0.9.9.2`). The description between the two rules is the GitHub release text; `scripts/release_notes.py` prints it.

---

## Ragon 0.9.9.2

**Ragon 0.9.9.2 ties every phone and chat pairing to a Ragon account, and keeps each person's data apart.** Two people on one node no longer see each other's threads or files. Bridges that already work keep working through the upgrade.

### What you get

- **Your threads and phone files are yours alone.** The web page and the phone bridges open a node's threads only for the account they belong to. Before, a second account's sign-in, or the node's own service key, could open the first account's threads and files.
- **A Signal bridge belongs to an account.** `ragon signal setup` asks who you are, like the other sign-ins. A bridge that already runs moves onto your account with `ragon signal migrate`, keeping its linked device and the thread it is in. Your Signal keys stay in the bridge's own folder.
- **Someone else's Signal bridge on your node gets their own account and their own space.** `ragon-admin node user home NAME --port N` gives that account its own system user, folder and web page on the node. `ragon-admin node user move-threads` moves the threads their bridge started into that space, and checks that nothing was lost.
- **Ask from one chat about what you sent in another.** A conversation started from Telegram can find and read what you sent through Signal, and your Ask threads from the web and the app (`ragon threads list`, `ragon threads show`). This is read-only and covers only your own account; it stays off while a Signal bridge still reaches your space on its old pairing, because that bridge may be someone else's.
- **A chat that is no longer paired says so once a day.** It answers with one "pair again" line at most once a day, and stays silent otherwise.
- **Pairing a chat to your account works again.** The node's service account, which bridges need to bind a phone or chat to an account, was never created; now it is. `ragon chat status` and `ragon chat telegram users` show the current pairing steps.

### Before and after you update

1. Install 0.9.9.2 (`ragon update`, or the installer).
2. **Telegram, Discord and Matrix:** nothing new needs pairing. On a node with accounts, 0.9.9 already asked chats paired before accounts to pair again, and pairing could fail because the node's service account was missing. With 0.9.9.2, `ragon chat pair telegram` (or `discord`, `matrix`) works; until you run it, such a chat answers with one "pair again" line a day. Night reports and notices now also go only to chats paired to your account, so pair once to keep getting them. Chats already paired to an account, and every chat on a node without accounts, keep working as they are.
3. **A Signal bridge keeps answering after the update** on its old pairing. Move it onto your account with `ragon signal migrate` when it suits you. You do not need to link it again.
4. **A node shared by two people:** give the second person an account and their own space first, then move their bridge. See `specs/DREAMFERENCE_AUTH.md` §14.6.
5. **A node nobody has signed in to on the node itself.** On a node with accounts, the node's web page now opens only for the account its Ragon home is signed in as. If nobody ever signed in there, the web page, the app and paired chats are turned away by that node until you sign in once on it: run `ragon login` on the node, or sign in from a browser on the node itself. Before, any account could open such a node.

### Known issues

- **A second person's own web page listens on the node only.** That person reaches Ragon from the phone; signing in to their own web page from another machine comes later.
- **After `ragon update`, a second person's web page keeps running the old version until it restarts.** Restart it with `sudo systemctl restart ragon-web-acct-<id>`.

---

