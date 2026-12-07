# Desk Work: documents, spreadsheets, slides and PDFs

Developer notes for Desk Work. Spec: `specs/DREAMFERENCE_RAGON_DESK_WORK.md`. Its §12 lists what the first version leaves out, and its §14 the owner questions with the default taken for each. Its §17 ("As built") is still empty, so this page is the record of what the code does. It is excluded from the published site (`exclude_docs: dev/`).

**Where the code is (2026-12-07).**

- On `origin/main`: the `ragon-desk` crate (`ragon-rs/desk/`: the `ragon desk` dispatch, `check` and `undo`, and the snapshot store); the bundle sources (`ragon-rs/desk-env/`); the 60-task corpus (`tests/desk/`) and its tests; `scripts/desk_eval.py` with `tests/test_desk_eval.py`; the plain Work view in `desktop/ui/src/DeskView.tsx` and its helpers in `desktop/ui/src/desk.ts`; the office-file save verbs in `ragon-rs/apps/src/mcp.rs`.
- On `origin/rows/rel11-desk-p22` (P2.2): the built-in `doc`, `spreadsheet`, `slides` and `pdf` skills and the `from-ragon` link.
- On `origin/rows/rel11-desk-p23` (P2.3): the look-reminder hook, `ragon desk look-hook`.
- Not found on any branch: the guard (P4.1, `ragon desk guard`), `ragon desk setup` and `ragon desk add`, and the release bundle (P1.1 to P1.4). The toolchain sources exist; the packaging does not.

## 1. Architecture at a glance

- **Dispatch**: `ragon-rs/desk/src/lib.rs` `run` takes `check` (`run_check`) and `undo` (`run_undo`). Anything else prints usage and exits with a usage error.
- **Verification** runs in the bundle (`ragon-rs/desk-env/bin/`): `desk_check.py` writes the report and runs the bounded workers; `desk_check_formats.py` holds the per-type checks (`TEXT_LIMIT` bounds the extracted text); `desk_pdf.py` handles PDFs; `desk_windows.py` is the Windows job wrapper; `desk_limits.py` holds the resource limits.
- **Stand-ins**: the commands the agent calls for office work are wrappers in `desk-env/bin/`: `python`, `python3`, `pip`, `uv`, `npm`, `npx`, `node`, `soffice`, `pdfinfo`, `pdftotext`, `pdftoppm`, `pdftocairo`. `desk-tool` and its Windows source `desk-tool-win.c` are the bundle's tool entry; `desk_tool.py` and `desk_packages.py` sit beside them. The bundle README states that extras and requirement files are refused, that no installer is called, and that no registry request or lifecycle script runs.
- **Save verbs** (the way files come in from Google): `drive_save` and `gmail_save_attachment` are tools in `ragon-rs/apps/src/mcp.rs`; `save()` fetches the bytes and writes them into the working folder.
- **Undo**: `ragon-rs/desk/src/undo/` keeps snapshots of a folder (§4.1).
- **Image budget (P0.2)**: a rendered page is an image the model must read. The SGLang Responses sampling block in `dreamference/hardware/model_matrix_registry.py` says that the endpoint estimates the completion budget before image tokens are expanded, and it leaves the cap out so the scheduler derives the budget from the expanded prompt. The spec's P0.2 row (§2.3) names the fix; read the registry block before changing it.

**Invariant:** nothing in the desk toolchain reaches the network. The only network path is the two save verbs, and they refuse under `/airgapped on` (§6.1).

## 2. Command stand-ins and resource limits (P1.5)

- `python3` is the bundle's launcher. `--memory-cap SIZE` (for example `--memory-cap 512M`) sets a cap for one invocation. On Linux nodes the default and the maximum are **4 GiB**; elsewhere Python is uncapped unless a size is configured or passed (`ragon-rs/desk-env/README.md`).
- Conversions (`soffice`, the PDF tools, the native and fallback converters) share one `.conversion.lock` in the bundle root. Setup creates the file; conversions open it read-only, so the bundle can be mounted read-only. A missing lock file is a setup error.
- Each conversion gets **1 GiB and 60 seconds** once it holds the lock. `desk_limits.py` exports `CONVERSION_SECONDS`, `GIB`, `conversion_lock`, `run_conversion`, `scope_for` and `handle_termination`. Linux uses a user scope (`MemoryMax=1G`, `RuntimeMaxSec=60s`) when one is available and falls back to an address-space limit (`RLIMIT_AS`). macOS skips `RLIMIT_AS` and enforces the lock and the 60-second supervisor. Windows uses a Job Object (`desk_windows.py`: `JOB_MEMORY | KILL_ON_JOB_CLOSE`).
- Killing the caller's process group tears the conversion down and releases the lock after cleanup.
- `soffice` gets a fresh profile for each invocation.
- `npm` and `npx` run only a bundled package's declared, same-name executable from the Node pack. `node` sets `NODE_PATH` to the bundled modules.

**Gotcha:** the caps are per conversion, not per session. A long `desk check` on a large deck is many conversions, each with its own 60 seconds.

## 3. Verification: `ragon desk check` (P2.1)

`ragon desk check <file>` reopens the file, extracts its text, runs the per-type checks, renders the pages, and writes a report. `desk_check.py` orchestrates; `desk_check_formats.py` does the format checks.

- **Types**: `docx`, `xlsx`, `pptx`, `pdf` (`FILE_TYPES`). Any other type, and any source that is not a file, is a usage error.
- **Exit codes**: `2` is the usage error (`desk_check.py` has two `return 2` sites: a bad type or a missing source, and an argument-count check). A worker that exits non-zero is raised as `CheckError` ("Desk worker exited with status N") and reported. The other exit codes were not read for this page; read the function's returns before depending on one. The report, not only the process status, carries the verdict.
- **Text-only fallback**: without LibreOffice the check reports `TEXT_ONLY` ("Looked at as text only: LibreOffice is not installed"). Spec §5.3 defines that run; it never implies a render happened.
- **Rendering**: each page is written as `page-N.png`. The look hook (§5.2) keys on that listing.

The check cannot judge layout or accuracy of content. Section 6 holds what measures those.

## 4. Undo, the plain view and the guard

### 4.1 Snapshot store and `ragon desk undo` (P4.2, on `main`)

- `SnapshotStore` (`ragon-rs/desk/src/undo/mod.rs`) keeps a private bare git object store outside the folder, at `$CODEX_HOME/desk/undo/<folder id>/`. `folder_id` hashes the canonical folder path; `resolve_ragon_home` picks the home.
- **Bounds**: a folder's store is capped at **2 GiB** (`MAX_STORE_BYTES`; the oldest snapshots go first). Snapshots older than **30 days** are dropped (`MAX_AGE_SECS`). A file over **200 MiB** (`MAX_FILE_BYTES`) is omitted and reported (`oversized_notices`). Unchanged files share Git objects; changed files are stored once by content hash. Per-folder metadata is `snapshots.json` (`METADATA_FILE`); at most 4096 tasks are tracked (`MAX_TRACKED_TASKS`).
- **Task scope**: the folder and the task come from `RAGON_DESK_FOLDER` and `RAGON_DESK_TASK`; the default task is `default`.
- **The user's `.git`**, if the folder has one, is never read or modified.
- `UndoTarget`, `UndoOutcome` and `UndoError` describe a restore. `open_with_limits` takes explicit `Limits` for tests. `undo/tests.rs` asserts the 2 GiB value.
- **Seam**: `mod.rs` documents an optional hook for a trusted writer that runs after the guard's pre-write snapshot. No caller registers it on `main`.

**Gap:** the guard that would call the snapshot before each agent write (P4.1) is not in the code. `ragon desk` has no `guard` subcommand; `ragon-rs/src/guard.rs` is the separate SWE-bench test guard. A search of `ragon-rs/src`, `ragon-rs/tools`, `ragon-rs/apps` and `codex-patches` on `main` and on the desk branches found no guard that snapshots before a write. Until one lands, undo does not cover agent writes.

### 4.2 The plain Work view (P3.1, desktop, on `origin/main`)

The plain Work view is two files in `desktop/ui/src/`: `DeskView.tsx` holds the components, and `desk.ts` holds the helpers they use. `desk.test.ts` tests `desk.ts`. No `DeskView.test.tsx` exists yet, so the components have no unit test.

`DeskView.tsx`:

- `DeskHeaderSwitch` is the per-folder switch in the Work header: "Show as code" in the plain view, "Show as files" in the code view.
- `TaskFolderDialog` is the "New task in a folder" dialog. It offers `~/Documents/Ragon/` as the default folder, which is created on first use.
- `DeskWorkspace` is the plain workspace beside the conversation, in three columns:
  - **Files**: the file list, with New, Changed and Removed marks.
  - **Preview** (read-only): "What Ragon made" for files it wrote, and "What Ragon looked at" for files it checked.
  - **Steps**: the steps with ticks, and "Show details" to open each one.

`desk.ts` exports the helpers behind those components:

- Folder and view: `isDeskFolder` (decides from the entry names whether a folder is a non-code desk folder; `PROJECT_FILES` lists the names it checks), `FolderViewMode`, `folderViewKey`, `folderViewMode`, `withFolderView`, `DEFAULT_DESK_FOLDER_LABEL` (`~/Documents/Ragon/`), `ensureDeskFolder`, `probeDeskFolder`, and `DeskFolderSession` (tracks visited folders and turn events while a plain workspace is open).
- Files: `DESK_FILE_EXTENSIONS` and `isDeskFile` (the types the list shows), `inTaskFolder`, `DeskFileMark` (`new`, `changed`, `removed`) with `DESK_MARK_WORDS`, `DeskFileEntry`, `writtenDeskFiles` and `checkedDeskFile` (which files a command wrote or checked), `deskFileList` (the list the Files column shows), and `DeskSnapshot` (the folder state the workspace renders).
- Steps: `DeskStep` and `DeskStepDetail`, `describeDeskCommand` (one command item in plain words), and `turnDeskSteps` (the step cards for a turn).

**Gap (P3.2):** the interactive undo and approval buttons are not built. Nothing in `DeskView.tsx` or `desk.ts` offers them; they are held on `P4.1g`.

## 5. Skills and the look hook

### 5.1 Built-in skills (P2.2, on `rows/rel11-desk-p22`)

The branch (14 files) adds:

- `ragon-rs/skills/builtin/{doc,spreadsheet,slides,pdf}/SKILL.md` and `agents/openai.yaml` for each of the four skills;
- `ragon-rs/skills/src/builtin.rs`, `catalog.rs`, `lib.rs` and `report.rs`, with `ragon-rs/src/skills.rs`, for the built-in set, the `from-ragon` link and the overlap mark that `ragon skill list` shows;
- `docs/dev/skills.md`, updated for the mark.

Upstream skills are preferred where they are checked (spec §3.2); the built-ins are the fallback. A skill is data the model reads, so its text may claim only checks the toolchain runs.

### 5.2 The look hook (P2.3, on `rows/rel11-desk-p23`)

`ragon desk look-hook` (`ragon-rs/desk/src/look.rs`) serves two launcher hook events from one command:

- On `PostToolUse` of the shell: a `ragon desk check` run whose output lists `page-N.png` is recorded for the turn. A text-only run lists none and records nothing (spec §5.3).
- The reminder is printed once per turn, asking the model to `view_image` each rendered page before it answers.

`ragon-rs/src/compat_hooks.rs` wires it into default sessions on that branch (commit `9002d4a88`, "wire look-hook in default sessions and harden path/state handling").

## 6. Connectors, evaluation and the corpus

### 6.1 Save verbs and the air-gap rule (P5.1)

- The agent-facing tools `drive_save` and `gmail_save_attachment` are defined in `ragon-rs/apps/src/mcp.rs` and dispatched to `save()`. Downloads are capped at 50 MiB (the cap in `ragon-rs/apps/src/http.rs`). `drive_save` takes a `format` that must be `docx`, `xlsx`, `pptx` or `pdf`.
- The air-gap rule (spec §8.2) is in the module: at `/airgapped on` no app server runs, and a call that still arrives is refused. `ragon-rs/apps/src/lib.rs` shows the same state to the user ("Unavailable at /airgapped on").
- The Python sidecar has its own Drive reader, `GoogleWorkspaceReader.drive_save` (`dreamference/chat/google_workspace_reader.py`), which exports Google files in the formats of spec §8.1; `gmail_search_service.py` dispatches `drive_save` to it and holds the Gmail attachment reader behind `gmail_save_attachment`. The refusal under `/airgapped on` was found in the Rust tool layer only; none was found in the Python sidecar, so treat that side as open.

### 6.2 The 60-task corpus (P6.1, on `main`)

`tests/desk/` holds 60 tasks, one directory each, grouped by type (`doc/`, and the spreadsheet, slide and PDF groups). Each task has:

- `request.md`: what the user asks for;
- `inputs/`: the files the agent receives;
- `reference/`: a reference output for comparison;
- `check.py`: the checker, built on `tests/desk/_checklib.py`.

`_gen_all.py` runs the `_gen_*.py` generators that build the inputs; `_break.py` builds broken variants for checker tests. Regenerate the inputs with the generators rather than editing them by hand.

### 6.3 Evaluation harness (P6.2, `scripts/desk_eval.py`)

`scripts/desk_eval.py` is the evaluator; `tests/test_desk_eval.py` tests it. Its types are `DeskTask`, `TokenUsage`, `AgentRunResult`, the per-stage results `OpensResult`, `CorrectResult`, `LooksRightResult` and `TaskEvalResult`, and `CalibrationResult`, with `Stage1Options` and `EvalOptions` for a run. `discover_tasks` finds the corpus; `prepare_workdir` copies a task's inputs into a fresh work directory; `sanitize_job_id` keeps job ids safe as path parts.

- **Stages**: open (the file opens), correct (the checker passes), looks right (the rendered pages, judged against the request).
- **Calibration**: spec P6.2 calibrates the judge against the owner's own grades. `CalibrationResult` is the record of that agreement; a judge number without it is unproven.

**Gotcha:** a passing `check.py` does not show that the agent did the job. The checkers and the evaluator answer different questions, so a gate needs both.

## 7. Invariants and gotchas

- Caps are per conversion: 1 GiB and 60 seconds once the lock is held. `python3` defaults to 4 GiB on Linux nodes.
- `.conversion.lock` must exist before a read-only bundle runs.
- Undo stores never touch the user's `.git` and never hold a file over 200 MiB.
- Store bounds: 2 GiB per folder and 30 days.
- `check` reports the text-only fallback as text-only.
- The save verbs are the only network path in desk work, and they refuse under `/airgapped on`.
- Skill text states only checks the toolchain runs.
- The guard is not built: agent writes are not snapshotted yet.

## 8. Tests

- Rust: the `ragon-desk` crate is a member of the `ragon-rs` workspace. Its undo tests are in `ragon-rs/desk/src/undo/tests.rs`. Run them as the other launcher crates are run (AGENTS.md: launcher tests run in the build's export directory, never in `codex/`).
- Python: `.venv/bin/python -m pytest tests/test_desk_eval.py -q` for the harness.
- Desktop: `npm test` in `desktop/ui` covers `desk.test.ts`, which tests the helpers in `desk.ts`. No `DeskView.test.tsx` exists yet, so `DeskView.tsx` has no unit test.
- The 60-task evaluation is a measurement run through `scripts/desk_eval.py` (it uses `ragon exec`); it is not part of the unit suite.
