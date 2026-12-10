# Desk work: upstream's view behaviour (DW3, DK-4)

Pinned tag: `rust-v0.158.0` of the codex submodule (read only). Question: does upstream choose a
different ("plain", non-code) view for a folder that is not a code project, and how does it decide
what a code project is?

## Finding

The open-source tree at the pinned tag has no plain view and no per-folder view switch, and no
folder-driven view change of any kind. The only "work" mode it names is a backend analytics filter,
not a window. The one folder test upstream has is the project-root marker list
(`codex-rs/config/src/config_toml.rs:515`), and it locates configuration, not a view. Upstream gives
no basis for choosing a view from the folder's contents, so DK-4 is met by view parity: every folder
(Git, package-only, documents, empty) opens in the normal Work view, and nothing switches
automatically. The per-folder header switch stays, as Ragon's own control, and a folder the user
switched to Files opens in Files again after a restart.

## Evidence

| Behaviour | Upstream (codex submodule) | Ragon | Same? |
|---|---|---|---|
| A window view chosen by folder type | none found: `rg` for plain/work view in app-server, app-server-protocol and docs finds nothing; the only `work` is an analytics query `codex-rs/backend-client/src/client/analytics.rs:78-81` | `folderViewMode` in `desktop/ui/src/desk.ts` returns the normal view unless the user saved a choice | Same: no automatic switch |
| What the project-root markers do | default `[".git"]` in `codex-rs/config/src/project_root_markers.rs:5`, documented `codex-rs/config/src/config_toml.rs:515`; used to find configuration | not used for the view | n/a |
| Folder trust prompt keys on the git root, else the folder itself | `codex-rs/tui/src/onboarding/directory_trust.rs:72-81` | not part of the view | n/a |
| Per-folder override | none | header switch, `folderViews` pref (`desktop/ui/src/prefs.ts:25`) | Ragon only, kept (DK-4 says it exists) |

## Resolved difference

An earlier version opened non-Git folders in the Files view by guessing at a project marker list.
Upstream has no such switch, so the guess is removed (`PROJECT_FILES`, `isDeskFolder` and
`probeDeskFolder` are gone); the vitest case in `desktop/ui/src/desk.test.ts` checks that Git,
package-only and document folders share the same default and that an explicit Files choice survives
reopening. The launcher's `PATH` rule (P1.3) does not depend on a view test.
