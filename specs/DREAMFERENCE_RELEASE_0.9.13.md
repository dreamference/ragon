# Ragon 0.9.13 — release notes

Draft for the 0.9.13 release.

---

## Ragon 0.9.13

### Before and after you update

- The three bundled external agent runners were removed. External clients can still connect by entering the model server address manually.
- Phone bridges (Signal, Telegram and Matrix) now run only on the primary node. When you update, start or provision a secondary node, a bridge that still runs there is stopped. A message then names the primary and the setup command to run on it. The message is also kept on the secondary in `~/.local/share/dreamference/bridges-moved.txt`.
- An environment's setup command for node jobs may no longer leave files in the worktree, build leftovers such as `build/` or `__pycache__` included. Such a setup is refused with an explanation. Build into the folder that `$RAGON_ENV` names instead.

### Known issues

- If Ragon or the computer stops in the middle of saving over an existing file, for example an exported chat, that file can be missing under its name for a short moment; on Windows that moment is longer.

---
