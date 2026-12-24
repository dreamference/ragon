# Ragon 0.9.11.1 — release notes

Release notes for version 0.9.11.1: version 0.9.11 with one fix, the edit that moved a file onto itself and deleted it (ragon-tracker#1999). The engines are those of 0.9.11, unchanged. The text between the two rules is the description on GitHub.

---

## Ragon 0.9.11.1

**Ragon 0.9.11.1 fixes a fault that could delete a file during an edit.** Everything else is as in 0.9.11.

### Fixed

- **An edit no longer deletes the file.** When the model wrote an edit that moved a file to its own path, Ragon deleted the file and still reported success. Now this is a normal edit, and the file stays.
- **An edit stops before it loses text.** If one step of an edit would replace or delete what another step wrote or still needs, Ragon refuses the edit and changes nothing.

### Before and after you update

1. **Update every computer where you use Ragon:** run `ragon update`, or run the installer again (`install.sh`, `install.ps1`).
2. **If a file was deleted in a session, start a new session after the update.** The update does not bring back deleted files.

### Known issues

- The known issues of 0.9.11 also apply to this version, except the deleted file. See the [notes of 0.9.11](https://github.com/dreamference/ragon/releases/tag/v0.9.11).

---
