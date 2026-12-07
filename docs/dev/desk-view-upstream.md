# Desk work: upstream's view behaviour (DW3, DK-4)

Pinned tag: `rust-v0.158.0` of the codex submodule (read only). Question: does upstream choose a
different ("plain", non-code) view for a folder that is not a code project, and how does it decide
what a code project is?

## Finding

The open-source tree at the pinned tag has no plain view and no per-folder view switch. The only
"work" mode it names is a backend analytics filter, not a window. The one folder test upstream has
is the project-root marker list, which defaults to `.git` alone. Ragon's rule therefore uses the same
single marker: a folder is a code project when it is inside a git repository or has `.git` at its
top; any other folder (including one with `package.json`, `Cargo.toml`, `*.sln` and so on) is not.
The per-folder header switch stays, as Ragon's own control.

## Evidence

| Behaviour | Upstream (codex submodule) | Ragon | Same? |
|---|---|---|---|
| A window view chosen by folder type | none found: `rg` for plain/work view in app-server, app-server-protocol and docs finds nothing; the only `work` is an analytics query `codex-rs/backend-client/src/client/analytics.rs:78-81` | `desktop/ui/src/desk.ts` `folderViewMode` | Ragon adds the view; no upstream conflict |
| What marks a project root | default `[".git"]`: `codex-rs/config/src/project_root_markers.rs:5`, documented `codex-rs/config/src/config_toml.rs:515` | `PROJECT_FILES` in `desktop/ui/src/desk.ts` (was 38 entries, now `.git` only) | Same after this change (was different) |
| Git ancestor test | `get_git_repo_root` walks ancestors: `codex-rs/git-utils/src/info.rs:30-37` | `probeDeskFolder` runs `git rev-parse --git-dir` in the folder, so ancestors count | Same |
| Folder trust prompt keys on the git root, else the folder itself | `codex-rs/tui/src/onboarding/directory_trust.rs:72-81` | not part of the view | n/a |
| Per-folder override | none | header switch, `folderViews` pref (`desktop/ui/src/prefs.ts:25`) | Ragon only, kept (DK-4 says it exists) |

## Resolved difference

Ragon treated 38 top-level files as project markers; upstream treats only `.git`. Changed
`PROJECT_FILES` to `[".git"]` and the vitest case in `desktop/ui/src/desk.test.ts` to check that
`package.json` and `.sln` folders open in the plain view while git roots and nested git folders open
in the code view. The launcher's `PATH` rule (P1.3) is not built yet; it must mirror `PROJECT_FILES`.
