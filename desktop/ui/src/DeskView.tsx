// The plain Work view's components (specs/DREAMFERENCE_RAGON_DESK_WORK.md §6.1, §6.2): the header
// switch ("Show as code / Show as files"), the "New task in a folder…" dialog with `~/Documents/Ragon/`
// offered as default and created on first use, and the three-column plain workspace (Files, Preview
// with "What Ragon made" and "What Ragon looked at", and Steps with "Show details").

import type { Claim } from "./destination";
import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";

import { ArtifactView } from "./ArtifactView";
import { artifactKind } from "./artifacts";
import * as bridge from "./bridge";
import {
  DEFAULT_DESK_FOLDER_LABEL,
  DESK_MARK_WORDS,
  DeskFolderSession,
  deskFileList,
  ensureDeskFolder,
  inTaskFolder,
  type DeskFileEntry,
  type DeskSnapshot,
  type FolderViewMode,
} from "./desk";
import type { PlainApprovalView } from "./desk-approvals";
import { runDeskUndo, undoState, type DeskUndoApi, type DeskUndoState } from "./desk-undo";
import { FileView } from "./FileView";
import { Icon } from "./icons";
import { ScopeLines } from "./ScopeLines";
import type { FsReadDirectoryEntry } from "./protocol/v2/FsReadDirectoryEntry";
import type { RpcClient } from "./rpc";
import type { TurnView } from "./store";
import { baseName } from "./tabs";
import type { Listen } from "./turns";

const STEP_STATUS_WORDS = {
  pending: "to do",
  inProgress: "in progress",
  completed: "done",
  failed: "failed",
} as const;

/** The per-folder switch in the Work header (§6.1): "Show as code" in the plain view, "Show as files" in the code view. */
export function DeskHeaderSwitch(props: { mode: FolderViewMode; onToggle: () => void }) {
  const label = props.mode === "files" ? "Show as code" : "Show as files";
  return (
    <button
      type="button"
      className={`icon bar-action desk-view-switch${props.mode === "files" ? " active" : ""}`}
      onClick={props.onToggle}
      aria-label={label}
      title={props.mode === "files" ? "Show code tools, diffs and tabs for this folder" : "Show the plain files, preview and steps view for this folder"}
    >
      <Icon name={props.mode === "files" ? "code" : "file"} size={16} />
    </button>
  );
}

/**
 * Dialog opened by "New task in a folder…" (§6.1, Q9): offers `~/Documents/Ragon/` as the default
 * (created on first use) and opens the system folder picker when the user wants another folder.
 */
export function TaskFolderDialog(props: {
  client: RpcClient;
  /** A button was pressed: for the default folder, which is the next chat's place from then on though it is found or made later, or for another one. */
  onAsk: (useDefault: boolean) => Claim;
  /** The folder, and the claim it was asked with: a place chosen since goes before it. */
  onPick: (folder: string, claim: Claim) => void;
  onClose: () => void;
  notice: (error: unknown) => void;
}) {
  const [busy, setBusy] = useState(false);

  const pick = async (useDefault: boolean) => {
    setBusy(true);
    const claim = props.onAsk(useDefault);
    try {
      const folder = useDefault
        ? await ensureDeskFolder(props.client, await bridge.homeFolder())
        : await bridge.chooseFolder();
      if (folder) props.onPick(folder, claim);
    } catch (error) {
      claim.fail(`The folder ${DEFAULT_DESK_FOLDER_LABEL} could not be made.`);
      props.notice(error);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="dialog-backdrop" onClick={() => { if (!busy) props.onClose(); }}>
      <section className="dialog task-folder-dialog" role="dialog" aria-label="New task in a folder" onClick={(event) => event.stopPropagation()}>
        <header>
          <h2>New task in a folder</h2>
          <button type="button" className="icon" aria-label="Close" disabled={busy} onClick={props.onClose}><Icon name="x" size={16} /></button>
        </header>
        <div className="dialog-buttons">
          <button type="button" disabled={busy} onClick={() => void pick(false)}>
            <Icon name="folder" size={14} /> Choose folder…
          </button>
          <button type="button" className="primary" disabled={busy} onClick={() => void pick(true)}>
            Use {DEFAULT_DESK_FOLDER_LABEL}
          </button>
        </div>
      </section>
    </div>
  );
}

/** The Undo buttons (§6.2), as markup only: what they may do, what is running, what was said. */
export function DeskUndoButtons(props: {
  state: DeskUndoState;
  busy: boolean;
  message: { ok: boolean; text: string } | null;
  onChange: () => void;
  onTask: () => void;
  onBack: () => void;
}) {
  return (
    <div className="desk-undo" role="group" aria-label="Undo">
      <button type="button" className="desk-undo-change" disabled={props.busy || !props.state.canChange} onClick={props.onChange}
        title="Put the folder back as it was before Ragon's last change">
        <Icon name="refresh" size={12} /> Undo this change
      </button>
      <button type="button" className="desk-undo-task" disabled={props.busy || !props.state.canTask} onClick={props.onTask}
        title="Put the folder back as it was when the task started">
        Undo the whole task
      </button>
      {props.state.canBack ? (
        <button type="button" className="desk-undo-back" disabled={props.busy} onClick={props.onBack} title="Bring back the change that was just undone">
          Bring it back
        </button>
      ) : null}
      {props.message ? <p className={props.message.ok ? "desk-undo-said" : "desk-undo-said warn"} role={props.message.ok ? "status" : "alert"}>{props.message.text}</p> : null}
    </div>
  );
}

const NO_UNDO: DeskUndoState = { canChange: false, canTask: false, canBack: false };

/**
 * Undo in the plain view (§6.2, §7.3): "Undo this change" and "Undo the whole task" run `ragon desk undo`
 * in the task folder, by the app's window, then the files and the preview are read again. Only the app
 * has them (the web page and the editor have no way to run it), so elsewhere nothing is shown.
 */
export function DeskUndo(props: { root: string; revision?: string; api: DeskUndoApi; refresh: () => void; onUndone: () => void }) {
  const { root, api } = props;
  const [state, setState] = useState<DeskUndoState>(NO_UNDO);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);

  const load = useCallback(() => {
    return api.list(root).then((records) => setState(undoState(records)), () => setState(NO_UNDO));
  }, [api, root]);

  useEffect(() => {
    void load();
  }, [load, props.revision]);

  if (!state.canChange && !message) return null;

  const run = async (kind: "change" | "task" | "back") => {
    setBusy(true);
    setMessage(null);
    const outcome = await runDeskUndo(kind, root, api, async () => {
      props.refresh();
      props.onUndone();
    });
    setMessage({ ok: outcome.ok, text: outcome.message });
    await load();
    setBusy(false);
  };

  return <DeskUndoButtons state={state} busy={busy} message={message} onChange={() => void run("change")} onTask={() => void run("task")} onBack={() => void run("back")} />;
}

/** Codex's own approval in plain words (§6.3): a sentence, "Show details", and the native answers. */
export function DeskApprovalCard(props: { view: PlainApprovalView; onAnswer: (decision: PlainApprovalView["choices"][number]["decision"]) => void }) {
  const { view } = props;
  const [open, setOpen] = useState(false);
  return (
    <div className="approval desk-approval" role="group" aria-label={view.title}>
      <strong>{view.title}</strong>
      <p className="desk-approval-sentence">{view.sentence}</p>
      <ScopeLines lines={view.scope ?? []} />
      {view.undoNote ? <p className="desk-approval-undo">{view.undoNote}</p> : null}
      {view.details.length > 0 ? (
        <>
          <button type="button" className="link-button desk-approval-details-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? "Hide details" : "Show details"}
          </button>
          {open ? (
            <dl className="desk-approval-details">
              {view.details.map((detail) => (
                <div key={detail.label}>
                  <dt>{detail.label}</dt>
                  <dd><pre>{detail.value}</pre></dd>
                </div>
              ))}
            </dl>
          ) : null}
        </>
      ) : null}
      <div className="buttons">
        {view.choices.map((choice) => (
          <button key={choice.label} type="button" className={choice.primary ? "primary" : undefined} title={choice.title} onClick={() => props.onAnswer(choice.decision)}>{choice.label}</button>
        ))}
      </div>
    </div>
  );
}

export interface DeskWorkspaceProps {
  root: string;
  turns: readonly TurnView[];
  initialEntries?: readonly FsReadDirectoryEntry[];
  turnDiff: string | null;
  client: RpcClient;
  listen: Listen;
  editor: string | null;
  detailsOpen: boolean;
  onToggleDetails: () => void;
  onMention: (path: string) => void;
  onOpenTerminal?: (() => void) | null;
  /** Undo's caller; the app's window by default (`bridge.deskUndo`), a stand-in in tests. */
  undoApi?: DeskUndoApi;
  undoAvailable?: boolean;
  notice: (error: unknown) => void;
}

/**
 * The plain Work workspace beside the conversation (§6.2): Files (left), Preview (centre, with
 * "What Ragon made" and "What Ragon looked at"), and Steps (right, with ticks and "Show details").
 */
export function DeskWorkspace(props: DeskWorkspaceProps) {
  const { root, turns, client, listen } = props;
  const session = useMemo(() => new DeskFolderSession(root, client, listen), [root, client, listen]);
  const [snap, setSnap] = useState<DeskSnapshot>(() => session.snapshot());
  const [openDirs, setOpenDirs] = useState<Set<string>>(() => new Set());

  useEffect(() => {
    const unsubscribe = session.subscribe(() => setSnap(session.snapshot()));
    void session.start();
    return () => {
      unsubscribe();
      session.stop();
    };
  }, [session]);

  useEffect(() => {
    session.setInitialEntries(props.initialEntries);
    session.setTurns(turns);
  }, [session, props.initialEntries, turns]);

  const selectFile = (path: string) => session.selectFile(path);

  const toggleSubfolder = (dir: string) => {
    const next = new Set(openDirs);
    if (next.has(dir)) next.delete(dir);
    else {
      next.add(dir);
      void session.openSubfolder(dir);
    }
    setOpenDirs(next);
  };

  return <DeskWorkspaceContent {...props} snapshot={snap} openDirs={openDirs} selectFile={selectFile}
    previewRevision={[...turns].reverse().find((turn) => turn.status === "completed")?.id}
    toggleSubfolder={toggleSubfolder} refresh={() => void session.refresh()} />;
}

export function DeskWorkspaceContent(props: Omit<DeskWorkspaceProps, "turns" | "initialEntries"> & {
  snapshot: DeskSnapshot;
  previewRevision?: string;
  openDirs: ReadonlySet<string>;
  selectFile: (path: string) => void;
  toggleSubfolder: (path: string) => void;
  refresh: () => void;
}) {
  const { root, client, listen, snapshot: snap, openDirs, selectFile, toggleSubfolder } = props;
  const [undone, setUndone] = useState(0);
  const allowLocalReference = useCallback((path: string) => inTaskFolder(root, path), [root]);
  const renderTree = (entries: DeskFileEntry[], depth: number): ReactNode => {
    if (entries.length === 0) {
      return <p className="empty small desk-empty">{depth === 0 ? "No documents in this folder yet." : "Empty"}</p>;
    }
    return entries.map((entry) => {
      if (entry.isDirectory) {
        const expanded = openDirs.has(entry.path);
        const subEntries = snap.listings[entry.path] ? deskFileList(entry.path, snap.listings[entry.path], snap.marks) : [];
        return (
          <div key={entry.path} role="treeitem" aria-expanded={expanded} aria-label={entry.name}>
            <button
              type="button"
              className="tree-row folder"
              style={{ paddingInlineStart: 8 + depth * 14 }}
              onClick={() => toggleSubfolder(entry.path)}
              title={entry.path}
            >
              <Icon name={expanded ? "chevronDown" : "chevronRight"} size={12} />
              <Icon name="folder" size={14} />
              <span>{entry.name}</span>
            </button>
            {expanded ? <div role="group">{renderTree(subEntries, depth + 1)}</div> : null}
          </div>
        );
      }
      const selected = snap.selectedFile === entry.path;
      const removed = entry.mark === "removed";
      return (
        <div key={entry.path} role="treeitem" aria-label={entry.name} aria-selected={selected}>
          <button
            type="button"
            className={`tree-row file desk-file-row${selected ? " selected" : ""}`}
            style={{ paddingInlineStart: 18 + depth * 14 }}
            disabled={removed}
            onClick={() => !removed && selectFile(entry.path)}
            title={entry.path}
            data-path={entry.path}
          >
            <Icon name="file" size={14} />
            <span className="desk-file-name">{entry.name}</span>
            {entry.mark ? <span className={`desk-mark mark-${entry.mark}`}>{DESK_MARK_WORDS[entry.mark]}</span> : null}
          </button>
        </div>
      );
    });
  };

  const shownFile = snap.selectedFile;
  const shownMark = shownFile ? snap.marks.get(shownFile) ?? null : null;
  const madeByRagon = Boolean(shownFile && (shownFile === snap.producedFile || shownMark === "new" || shownMark === "changed"));
  const doneSteps = snap.steps.filter((step) => step.status === "completed").length;

  return (
    <aside className="desk-pane" aria-label="Files, preview and steps">
      <div className="desk-columns">
        <nav className="file-tree desk-files" aria-label="Files">
          <header className="tree-head">
            <strong>Files</strong>
            <span className="tree-root" title={root}>{baseName(root)}</span>
            <span className="spacer" />
            <button
              type="button"
              className="icon"
              title="Read the folder again"
              aria-label="Refresh the files"
              onClick={props.refresh}
            >
              <Icon name="refresh" size={14} />
            </button>
          </header>
          <div className="tree-body" role="tree" aria-label={root}>
            {renderTree(snap.files, 0)}
          </div>
        </nav>

        <section className="desk-preview" aria-label="Preview">
          <header className="desk-head">
            <strong>{madeByRagon ? "What Ragon made" : "Preview"}</strong>
            {shownFile ? <span className="desk-preview-name" title={shownFile}>{baseName(shownFile)}</span> : null}
            <span className="spacer" />
            {shownFile && bridge.git.available() ? (
              <button type="button" className="link-button" onClick={() => void bridge.revealFile(shownFile).catch(props.notice)}>
                Show in folder
              </button>
            ) : null}
          </header>
          <div className="desk-preview-body">
            {shownFile ? (
              artifactKind(shownFile) ? (
                <ArtifactView
                  key={shownFile + (props.previewRevision ?? "") + undone}
                  path={shownFile}
                  line={null}
                  root={root}
                  client={client}
                  listen={listen}
                  editor={props.editor}
                  notice={props.notice}
                  onMention={props.onMention}
                  onOpenFile={selectFile}
                  allowLocalReference={allowLocalReference}
                />
              ) : (
                <FileView
                  key={shownFile}
                  path={shownFile}
                  line={null}
                  root={root}
                  client={client}
                  listen={listen}
                  editor={props.editor}
                  notice={props.notice}
                  onMention={props.onMention}
                />
              )
            ) : (
              <p className="empty small">Files Ragon makes or changes show here.</p>
            )}

            {snap.checkPages.length > 0 ? (
              <section className="desk-looked-at" aria-label="What Ragon looked at">
                <header className="desk-subhead">
                  <strong>What Ragon looked at</strong>
                  <span className="file-meta">{snap.checkPages.length} {snap.checkPages.length === 1 ? "page" : "pages"}</span>
                </header>
                <div className="desk-check-pages">
                  {snap.checkPages.map((page, index) => (
                    <figure key={page} className="desk-check-page" data-path={page}>
                      <ArtifactView
                        path={page}
                        line={null}
                        root={root}
                        client={client}
                        listen={listen}
                        editor={props.editor}
                        notice={props.notice}
                        onMention={props.onMention}
                        onOpenFile={selectFile}
                      />
                      <figcaption>Page {index + 1}</figcaption>
                    </figure>
                  ))}
                </div>
              </section>
            ) : null}
          </div>
        </section>

        <section className="desk-steps" aria-label="Steps">
          <header className="desk-head">
            <strong>Steps</strong>
            {snap.steps.length > 0 ? <span className="checklist-count">{doneSteps} of {snap.steps.length} done</span> : null}
            <span className="spacer" />
            <button
              type="button"
              className="link-button desk-details-toggle"
              aria-expanded={props.detailsOpen}
              onClick={props.onToggleDetails}
            >
              {props.detailsOpen ? "Hide details" : "Show details"}
            </button>
          </header>
          {props.undoAvailable === true ? <DeskUndo root={root} revision={`${props.previewRevision ?? ""}:${snap.steps.length}:${undone}`}
            api={props.undoApi ?? bridge.deskUndo}
            refresh={props.refresh} onUndone={() => setUndone((count) => count + 1)} /> : null}
          <div className="desk-steps-body">
            {snap.steps.length === 0 ? (
              <p className="empty small desk-empty">Steps appear here as Ragon works.</p>
            ) : (
              <ol className="checklist-steps desk-step-list">
                {snap.steps.map((step) => (
                  <li
                    key={step.id}
                    className={`checklist-step status-${step.status}`}
                    aria-label={`${step.text}: ${STEP_STATUS_WORDS[step.status]}`}
                  >
                    <span className="checklist-mark" aria-hidden="true">
                      {step.status === "completed" ? <Icon name="check" size={12} strokeWidth={3} /> : step.status === "failed" ? "!" : null}
                    </span>
                    <div className="desk-step-content">
                      <span className="checklist-text">{step.text}</span>
                      {props.detailsOpen && step.detail ? (
                        <div className="desk-step-detail">
                          {step.detail.command ? (
                            <div className="desk-detail-cmd">
                              <code>{step.detail.command}</code>
                              {step.detail.exitCode !== null && step.detail.exitCode !== undefined && step.detail.exitCode !== 0 ? (
                                <span className="exit"> exit {step.detail.exitCode}</span>
                              ) : null}
                            </div>
                          ) : null}
                          {step.detail.output ? <pre className="desk-detail-output">{step.detail.output}</pre> : null}
                          {step.detail.diff ? <pre className="desk-detail-diff">{step.detail.diff}</pre> : null}
                        </div>
                      ) : null}
                    </div>
                  </li>
                ))}
              </ol>
            )}
            {props.detailsOpen && props.turnDiff ? (
              <div className="desk-turn-diff">
                <span className="tool-part-title">Diff</span>
                <pre className="desk-detail-diff">{props.turnDiff}</pre>
              </div>
            ) : null}
            {props.detailsOpen && props.onOpenTerminal ? (
              <div className="desk-terminal-action">
                <button type="button" className="link-button" onClick={props.onOpenTerminal}>
                  <Icon name="terminal" size={14} /> Open terminal
                </button>
              </div>
            ) : null}
          </div>
        </section>
      </div>
    </aside>
  );
}
