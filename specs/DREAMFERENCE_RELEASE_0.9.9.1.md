# Ragon 0.9.9.1 "Bakunawa" — release notes

Version 0.9.9.1, a patch release of 0.9.9 with two fixes: the agent after the first account (the commits of `fix/first-account-localhost` and its tests) and the desktop app's project without a folder. The description between the two rules is the GitHub release text; `scripts/release_notes.py` prints it. A patch release keeps its release's codename. There is no new engine image: the 0.9.9 pin stays. Everything in `specs/DREAMFERENCE_RELEASE_0.9.9.md` that is not named here is unchanged.

---

## Ragon 0.9.9.1 "Bakunawa"

**Ragon 0.9.9.1 lets you use Ragon after you create your first account.** On 0.9.9, once the first account existed on the machine that runs the node, the next start of `ragon` on that machine did not start the agent. Nothing was lost; the account was made and the node ran, but you could not work.

### What changed

- **The agent starts after the first account.** On the node's own machine the agent now reads your account over the node's local address, so signing in and starting work both succeed.
- **No more 404 lines at start.** Ragon no longer asks the hosted Apps service, which a node does not have, so the "404 on /backend-api/ps/mcp" error lines are gone.
- **A project without a folder says so.** In the app, a Work project that has no folder now shows "Add a folder before work can start" with an Add folder button, instead of a thread with no message box. Ask projects are unchanged.

### If you are locked out now

Before upgrading, start Ragon once with the node's secure address (the node's name is in `ragon node list`):

`DREAMFERENCE_VLLM_HOST=https://<node name>:8000 ragon`

The first start pins the node's certificate; after that your account works as before. Then run `ragon update`. Nothing is lost by upgrading, and your account and password stay as they are.

### Known limits

The limits of 0.9.9 apply unchanged.

---

**Checklist:** not part of the release text.

- [ ] The release date in `CHANGELOG.md` matches the dispatch day.
- [ ] The fresh-machine check fails on v0.9.9 and passes on the candidate.
- [ ] The dry run of the chain is green.
