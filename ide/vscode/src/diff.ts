/** Read-only native diffs and editor-mediated undo for the IDE's own app-server sessions. */

import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import * as vscode from "vscode";
import { codexHome } from "../../../desktop/electron/src/bridge";
import { parseToml } from "../../../desktop/electron/src/toml";
import { applyForwardChange, applyReverseChange, fullTextRange, moveTargetOf, type FileUpdateChange } from "./diff-patch";
import { fillText, stringsFor, type Strings } from "./strings";
import { fileNamed } from "./answers";
import type { ApprovalSession } from "./approvals";

export const BEFORE_SCHEME = "ragon-before";
export const PROPOSED_SCHEME = "ragon-proposed";
export const OPEN_DIFF_COMMAND = "ragon.openNativeDiff";
export const UNDO_TURN_COMMAND = "ragon.undoTurnChanges";

/** The system whose paths a session reads, and how it gets at the files they name. */
export interface DiffSystem {
  windows: boolean;
  path: path.PlatformPath;
  lstat(file: string): fs.BigIntStats;
  /** The path as the disk spells it, with every link followed. */
  realpath(file: string): string;
  exists(file: string): boolean;
  open(file: string, flags: number): number;
}

export function diffSystem(platform: NodeJS.Platform): DiffSystem {
  const windows = platform === "win32";
  return {
    windows,
    path: windows ? path.win32 : path.posix,
    lstat: (file) => fs.lstatSync(file, { bigint: true }),
    realpath: (file) => fs.realpathSync.native(file),
    exists: (file) => fs.existsSync(file),
    open: (file, flags) => fs.openSync(file, flags),
  };
}

const MAX_FILES = 32;
const MAX_TURNS = 8;
const MAX_TEXT = 256 * 1024;
const MAX_OPEN_DOCUMENTS = 2 * MAX_FILES * 4;

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown> : null;
}

export function nativeDiffsEnabled(env: NodeJS.ProcessEnv): boolean {
  const home = codexHome(env);
  if (!home) return false;
  try {
    const features = record(parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8")).features);
    return features?.ide_native_diffs === true;
  } catch {
    return false;
  }
}

interface Snapshot {
  text: string;
  identity: string;
}
type FileState = Snapshot | null; // undefined means an unsafe or unreadable path, never an absent file.

function statIdentity(stat: fs.BigIntStats): string {
  return [stat.dev, stat.ino, stat.ctimeNs, stat.mtimeNs, stat.size].join(":");
}

/** VS Code lowercases drive letters in fsPath. Preserve the spelling of every other component. */
export function diffPathKey(file: string): string {
  return file.replace(/^[A-Z](?=:\\)/, (drive) => drive.toLowerCase());
}

function canonicalSpelling(on: DiffSystem, file: string): boolean {
  return diffPathKey(on.realpath(file)) === diffPathKey(file);
}

function directoryIdentity(on: DiffSystem, dir: string): string | null {
  try {
    const stat = on.lstat(dir);
    if (!stat.isDirectory() || !canonicalSpelling(on, dir)) return null;
    return [stat.dev, stat.ino, stat.birthtimeNs].join(":");
  } catch {
    return null;
  }
}

function snapshot(on: DiffSystem, root: string, file: string): FileState | undefined {
  try {
    if (!canonicalSpelling(on, root)) return undefined;
    let current = diffPathKey(root);
    const parts = on.path.relative(root, file).split(on.path.sep);
    for (const part of parts) {
      current = on.path.join(current, part);
      let stat: fs.BigIntStats;
      try {
        stat = on.lstat(current);
      } catch (error) {
        return (error as NodeJS.ErrnoException).code === "ENOENT" && current === file ? null : undefined;
      }
      if (!canonicalSpelling(on, current) || stat.isSymbolicLink()) return undefined;
      if (current !== file) {
        if (!stat.isDirectory()) return undefined;
        continue;
      }
      if (!stat.isFile() || stat.nlink !== 1n || stat.size > BigInt(MAX_TEXT)) return undefined;
      const fd = on.open(file, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
      try {
        if (statIdentity(fs.fstatSync(fd, { bigint: true })) !== statIdentity(stat)) return undefined;
        const buffer = Buffer.alloc(Number(stat.size) + 1);
        const size = fs.readSync(fd, buffer, 0, buffer.length, 0);
        if (BigInt(size) !== stat.size || statIdentity(fs.fstatSync(fd, { bigint: true })) !== statIdentity(stat)) {
          return undefined;
        }
        const bytes = buffer.subarray(0, size);
        const text = bytes.toString("utf8");
        if (/\r(?!\n)/.test(text) || text.startsWith("\uFEFF") ||
            text.includes("\0") || !Buffer.from(text).equals(bytes)) return undefined;
        return { text, identity: statIdentity(stat) };
      } finally {
        fs.closeSync(fd);
      }
    }
  } catch {
    return undefined;
  }
  return undefined;
}

/** An editor holds one line ending for a whole file, so it cannot hold such a text as it is. */
function mixesLineEndings(text: string): boolean {
  return text.includes("\r\n") && /(?:^|[^\r])\n/.test(text);
}

export function relativeInside(on: DiffSystem, root: string, file: string): string | null {
  const relative = on.path.relative(root, file);
  if (relative === ".." || relative.startsWith(`..${on.path.sep}`) || on.path.isAbsolute(relative)) return null;
  return relative;
}

export function canonicalRoot(on: DiffSystem, dir: string): string | null {
  try {
    return diffPathKey(on.realpath(dir));
  } catch {
    return null;
  }
}

/** Translate only the selected root's spelling; descendants still pass the ordinary path checks. */
function diskPath(on: DiffSystem, root: string, editorRoot: string, file: string): string {
  const name = diffPathKey(file);
  if (root === editorRoot) return name;
  const relative = relativeInside(on, editorRoot, name);
  return relative === null ? name : on.path.join(root, relative);
}

function resolveFile(on: DiffSystem, root: string, turn: Turn, raw: string): string | null {
  if (!raw || /[\x00-\x1f]/.test(raw)) return null;
  // Reject traversal and editor/Windows aliases before path.resolve can erase them.
  const parts = raw.split(/[\\/]/);
  if (parts.some((part) => part === ".." || /^\.git[. ]*$/i.test(part))) return null;
  // Its diffs take neither a share nor a step in place, which an approval may.
  if (on.windows && (raw.startsWith("\\\\") || parts.includes("."))) return null;
  const named = fileNamed(raw, turn.cwd, on.windows);
  if (named === null) return null;
  const file = diskPath(on, root, turn.editorRoot, named);
  return relativeInside(on, root, file) && !file.split(on.path.sep).some((part) => /^\.git[. ]*$/i.test(part)) ? file : null;
}

function parseChanges(raw: unknown): FileUpdateChange[] | null {
  if (!Array.isArray(raw) || raw.length > MAX_FILES) return null;
  const changes: FileUpdateChange[] = [];
  for (const value of raw) {
    const entry = record(value);
    const kind = record(entry?.kind);
    if (!entry || !kind || typeof entry.path !== "string" || entry.path.length > 4096 ||
        typeof entry.diff !== "string" || entry.diff.length > MAX_TEXT || entry.diff.includes("\0")) return null;
    if (kind.type === "add" || kind.type === "delete") {
      changes.push({ path: entry.path, diff: entry.diff, kind: { type: kind.type } });
    } else if (kind.type === "update") {
      const move = kind.move_path ?? kind.movePath;
      if (move != null && (typeof move !== "string" || !move || move.length > 4096)) return null;
      changes.push({ path: entry.path, diff: entry.diff, kind: { type: "update", move_path: move ?? null } });
    } else {
      return null;
    }
  }
  return changes;
}

interface ChangeItem {
  changes: FileUpdateChange[];
  done: boolean;
}

interface Turn {
  id: string;
  cwd: string;
  editorRoot: string;
  items: Map<string, ChangeItem>;
  invalid: boolean;
  /** The folder the turn's own diff names its files from. */
  diffRoot: string;
  /** The turn's own diff (`turn/diff/updated`), which knows the files the turn wrote over. */
  diff: string;
  /** Files that were not there when a change to create them was first announced. */
  absent: Set<string>;
  /** The changes in progress whose newest list cannot be read, after one that could. */
  unread: Set<string>;
}

/** The agent's rule for the names in a turn's diff: the nearest folder with `.git`, else the working folder. */
function diffRootOf(on: DiffSystem, cwd: string): string {
  for (let dir = cwd; ; dir = on.path.dirname(dir)) {
    if (on.exists(on.path.join(dir, ".git"))) return dir;
    if (on.path.dirname(dir) === dir) return cwd;
  }
}

function isAbsent(on: DiffSystem, file: string): boolean {
  try {
    on.lstat(file);
    return false;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT";
  }
}

/** Each file header of a turn's diff with the line after it. Lines of file text never start with "diff". */
function diffHeaders(diff: string): Map<string, string> {
  const lines = diff.split("\n");
  return new Map(lines.flatMap((line, at) =>
    line.startsWith("diff --git ") ? [[line, lines[at + 1] ?? ""] as const] : []));
}

interface ReverseFile {
  path: string;
  after: FileState;
  before: string | null;
  /** Where the turn moved this file: undo moves it back. */
  moved?: { path: string; after: Snapshot };
}

interface ReverseGroup {
  files: ReverseFile[];
}

interface UndoSkip {
  path: string;
  reason: string;
}

interface Completed {
  id: string;
  threadId: string;
  groups: ReverseGroup[];
  skipped: UndoSkip[];
}

interface ResolvedChange {
  source: string;
  target: string;
  change: FileUpdateChange;
  order: number;
}

function reverseGroup(on: DiffSystem, root: string, changes: ResolvedChange[]): ReverseGroup | "lineEndings" | null {
  const after = new Map<string, FileState>();
  const before = new Map<string, { text: string; origin: string | null } | null>();
  for (const file of new Set(changes.flatMap(({ source, target }) => [source, target]))) {
    const state = snapshot(on, root, file);
    if (state === undefined) return null;
    after.set(file, state);
    before.set(file, state && { text: state.text, origin: file });
  }
  for (const { source, target, change } of [...changes].reverse()) {
    const current = before.get(target) ?? null;
    if (source !== target && before.get(source) !== null) return null;
    const reversed = applyReverseChange(current?.text ?? null, change);
    if (!reversed.ok || reversed.content.length > MAX_TEXT) return null;
    if (source !== target) before.set(target, null);
    before.set(source, change.kind.type === "add" ? null : {
      text: reversed.content,
      origin: current?.origin ?? null,
    });
  }
  const files: ReverseFile[] = [];
  for (const [file, initial] of before) {
    const current = after.get(file) ?? null;
    const origin = initial?.origin ?? file;
    const source = origin === file ? null : after.get(origin);
    const moved = source ? { path: origin, after: source } : undefined;
    if ((current?.text ?? null) !== (initial?.text ?? null)) {
      const edited = initial && (source ?? current);
      if (edited && edited.text !== initial.text && mixesLineEndings(initial.text)) return "lineEndings";
      files.push({ path: file, after: current, before: initial?.text ?? null, moved });
    }
    if (moved) {
      // Decline ambiguous rename chains whose original or final name would be overwritten.
      if (current || before.get(origin)) return null;
    }
  }
  return { files };
}

/**
 * The files a group added or moved onto that are not known to be new, with the reason. An "add" and a
 * move do not say that they replaced a file, so undoing one would delete that file or lose it.
 */
function notKnownNew(on: DiffSystem, turn: Turn, headers: ReadonlyMap<string, string>, group: ResolvedChange[], strings: Strings): Map<string, string> {
  const name = (file: string) => {
    const relative = relativeInside(on, turn.diffRoot, file);
    return relative === null ? null : relative.split(on.path.sep).join("/");
  };
  const touched = new Set<string>();
  const found = new Map<string, string>();
  for (const { source, target, change } of group) {
    touched.add(source === target && change.kind.type === "add" ? "" : source);
    // A file the turn changed, deleted or moved away first is known: only a first write can replace one.
    if (!touched.has(target)) {
      const to = name(target);
      const own = to === null ? undefined : headers.get(`diff --git a/${to} b/${to}`);
      const renamed = to !== null && group.some((other) => {
        const from = other.source === target ? null : name(other.source);
        return from !== null && headers.has(`diff --git a/${from} b/${to}`);
      });
      if (own !== undefined) {
        if (!own.startsWith("new file mode ")) found.set(target, strings.nativeUndoReplaced);
      } else if (!renamed && !turn.absent.has(target)) {
        found.set(target, strings.nativeUndoMaybeReplaced);
      }
    }
    touched.add(target);
  }
  return found;
}

function captureCompleted(on: DiffSystem, root: string, turn: Turn, threadId: string, strings: Strings): Completed {
  const groups: ResolvedChange[][] = [];
  const skipped: UndoSkip[] = [];
  const badPaths = new Set<string>();
  let order = 0;
  for (const { changes, done } of turn.items.values()) {
    for (const change of changes) {
      const source = resolveFile(on, root, turn, change.path);
      const target = resolveFile(on, root, turn, moveTargetOf(change.kind) ?? change.path);
      if (!done || !source || !target) {
        skipped.push({
          path: change.path,
          reason: !done ? strings.nativeUndoIncomplete : strings.nativeUndoUnsafePath,
        });
        if (source) badPaths.add(source);
        if (target) badPaths.add(target);
        continue;
      }
      // Merge the file histories linked by a rename so a stale endpoint skips the entire move.
      const linked = groups.filter((group) => group.some((member) =>
        [member.source, member.target].some((file) => file === source || file === target)));
      if (linked.length === 0) groups.push([{ source, target, change, order: order++ }]);
      else {
        for (const group of linked.slice(1)) {
          linked[0].push(...group);
          groups.splice(groups.indexOf(group), 1);
        }
        linked[0].push({ source, target, change, order: order++ });
      }
    }
  }
  const reversible: ReverseGroup[] = [];
  const headers = diffHeaders(turn.diff);
  for (const group of groups) {
    group.sort((a, b) => a.order - b.order);
    const unknown = notKnownNew(on, turn, headers, group, strings);
    if (unknown.size) {
      skipped.push(...[...unknown].map(([file, reason]) => ({ path: on.path.relative(root, file), reason })));
      skipped.push(...group.filter(({ source }) => !unknown.has(source))
        .map(({ change }) => ({ path: change.path, reason: strings.nativeUndoLinked })));
      continue;
    }
    const plan = group.some(({ source, target }) => badPaths.has(source) || badPaths.has(target))
      ? null : reverseGroup(on, root, group);
    if (plan && plan !== "lineEndings") reversible.push(plan);
    else {
      const reason = plan === "lineEndings" ? strings.nativeUndoLineEndings : strings.nativeUndoUnverified;
      skipped.push(...group.map(({ change }) => ({ path: change.path, reason })));
    }
  }
  return { id: turn.id, threadId, groups: reversible, skipped };
}

interface View {
  label: string;
  file: string;
  before: string;
  after: string;
  turn: string;
  proposal?: string;
}

export class DiffSession {
  private readonly turns = new Map<string, Turn>();
  private completed: Completed | null = null;
  private readonly root: string;
  private readonly editorRoot: string;
  private readonly rootIdentity: string | null;
  private sessionGeneration = 0;
  private undoing = false;
  /** Who answers for this session's proposed changes. */
  approvals: ApprovalSession | null = null;

  constructor(
    editorRoot: string,
    private readonly isEditorRoot: () => boolean,
    private readonly placeOf: (thread: string) => string | null,
    private readonly documents: DiffDocuments,
    private readonly on: DiffSystem,
  ) {
    this.editorRoot = diffPathKey(editorRoot);
    const root = canonicalRoot(on, editorRoot);
    this.root = root ?? this.editorRoot;
    this.rootIdentity = root === null ? null : directoryIdentity(on, root);
  }

  get generation(): number {
    return this.sessionGeneration;
  }

  private activeRoot(): boolean {
    return this.rootIdentity !== null && this.isEditorRoot() &&
      canonicalRoot(this.on, this.editorRoot) === this.root && directoryIdentity(this.on, this.root) === this.rootIdentity;
  }

  receive(payload: unknown): void {
    const frame = record(payload);
    const params = record(frame?.params);
    if (!frame || "id" in frame || !params || typeof params.threadId !== "string" || !this.activeRoot()) return;
    const thread = params.threadId;
    const info = record(params.turn);
    const id = typeof params.turnId === "string" ? params.turnId : info?.id;
    if (typeof id !== "string") return;
    const key = JSON.stringify([thread, id]);
    if (frame.method === "turn/started") {
      const named = fileNamed(this.placeOf(thread) ?? "", null, this.on.windows);
      if (named === null) return;
      const cwd = diskPath(this.on, this.root, this.editorRoot, named);
      if (relativeInside(this.on, this.root, cwd) === null) return;
      if (this.turns.size >= MAX_TURNS) return;
      this.turns.set(key, {
        id, cwd, editorRoot: this.editorRoot, items: new Map(), invalid: false, diffRoot: diffRootOf(this.on, cwd), diff: "", absent: new Set(), unread: new Set(),
      });
      return;
    }
    const turn = this.turns.get(key);
    if (!turn) return;
    if (frame.method === "turn/completed") {
      this.turns.delete(key);
      this.documents.detach(key, this);
      if (info?.status === "completed" && !turn.invalid && turn.items.size) {
        this.completed = captureCompleted(this.on, this.root, turn, thread, this.documents.strings);
      }
      return;
    }
    if (frame.method === "turn/diff/updated") {
      turn.diff = typeof params.diff === "string" ? params.diff : "";
      return;
    }
    const item = record(params.item);
    const patch = frame.method === "item/fileChange/patchUpdated";
    const done = frame.method === "item/completed";
    if (!patch && ((frame.method !== "item/started" && !done) || item?.type !== "fileChange")) return;
    const itemId = patch ? params.itemId : item?.id;
    const changes = parseChanges(patch ? params.changes : item?.changes);
    if (typeof itemId !== "string" || !changes) {
      if (done) turn.invalid = true;
      // The newest change cannot be shown: a diff of an older one must not pass for it.
      if (typeof itemId === "string" && !turn.items.get(itemId)?.done && turn.items.delete(itemId)) {
        turn.unread.add(itemId);
        this.documents.update(this, key);
      }
      return;
    }
    const previous = turn.items.get(itemId);
    if (previous?.done || turn.invalid) return;
    if (done && item?.status !== "completed") {
      turn.invalid = true;
      this.documents.detach(key, this);
      return;
    }
    if (!done) this.noteAbsent(turn, changes);
    turn.unread.delete(itemId);
    turn.items.set(itemId, { changes, done });
    if (turn.items.size > MAX_FILES || [...turn.items.values()].reduce((count, item) => count + item.changes.length, 0) > MAX_FILES) {
      turn.items.clear();
      turn.invalid = true;
    }
    this.documents.update(this, key);
  }

  /** An announced change is not on disk yet, or already is: only a file that is missing now says which. */
  private noteAbsent(turn: Turn, changes: FileUpdateChange[]): void {
    for (const change of changes) {
      const move = moveTargetOf(change.kind);
      if (change.kind.type !== "add" && move === null) continue;
      const file = resolveFile(this.on, this.root, turn, move ?? change.path);
      if (file && isAbsent(this.on, file)) turn.absent.add(file);
    }
  }

  /** Whether the newest list of this change cannot be read: it takes a decline and nothing else. */
  unread(turnKey: string, itemId: string): boolean {
    return this.turns.get(turnKey)?.unread.has(itemId) ?? false;
  }

  /** A tracked proposal can still be declined when its preview no longer matches the disk. */
  canDecline(turnKey: string, itemId: string): boolean {
    const turn = this.turns.get(turnKey);
    return this.activeRoot() && turn !== undefined && !turn.invalid &&
      (turn.items.get(itemId)?.done === false || this.unread(turnKey, itemId));
  }

  views(turnKey?: string): View[] {
    if (!this.activeRoot()) return [];
    const views: View[] = [];
    for (const [key, turn] of this.turns) {
      if (turn.invalid || (turnKey !== undefined && key !== turnKey)) continue;
      for (const [id, item] of turn.items) {
        if (item.done) continue;
        for (const change of item.changes) {
          const file = resolveFile(this.on, this.root, turn, change.path);
          const target = resolveFile(this.on, this.root, turn, moveTargetOf(change.kind) ?? change.path);
          if (!file || !target || (target !== file && snapshot(this.on, this.root, target) !== null)) continue;
          const state = snapshot(this.on, this.root, file);
          if (state === undefined || (change.kind.type === "add" && state !== null)) continue;
          const after = applyForwardChange(state?.text ?? null, change);
          if (after.ok && after.content.length <= MAX_TEXT) views.push({
            label: this.on.path.relative(this.root, target), file,
            before: state?.text ?? "", after: after.content, turn: key, proposal: JSON.stringify([key, id, file]),
          });
        }
      }
    }
    if (turnKey !== undefined) return views;
    for (const group of this.completed?.groups ?? []) {
      for (const file of group.files) {
        if (!this.matches(file.path, file.after)) continue;
        views.push({
          label: this.on.path.relative(this.root, file.path), file: file.path,
          before: file.before ?? "", after: file.after?.text ?? "", turn: this.completed!.id,
        });
      }
    }
    return views;
  }

  undoChoice(): Completed | null {
    return !this.undoing && this.activeRoot() && !this.turns.size ? this.completed : null;
  }

  async confirmUndo(turn: Completed): Promise<void> {
    if (this.undoChoice() !== turn) return;
    const strings = this.documents.strings;
    const confirmed = await vscode.window.showWarningMessage(
      fillText(strings.nativeUndoTurn, { id: turn.id }), { modal: true, detail: strings.nativeUndoDetail }, strings.nativeUndoConfirm,
    );
    if (confirmed === strings.nativeUndoConfirm) await this.undo(turn);
  }

  private async undo(turn: Completed): Promise<void> {
    if (this.undoChoice() !== turn) return;
    this.undoing = true;
    const skipped = [...turn.skipped];
    let attempted = false;
    let failed = false;
    try {
      for (const group of turn.groups) {
        // A move and the edits around it are one change: check all of its files before the first step.
        const blocked = group.files.map((file) => this.fileBlock(turn, file)).find((reason) => reason !== null);
        const moved = new Set(group.files.map((file) => file.moved?.path));
        for (const file of group.files) {
          if (!blocked && moved.has(file.path)) continue;
          const outcome = blocked ?? await this.undoFile(turn, file);
          if (typeof outcome === "string") {
            skipped.push({ path: this.on.path.relative(this.root, file.path), reason: outcome });
          } else {
            attempted = true;
            failed ||= !outcome;
          }
          if (!blocked && outcome !== true) break;
        }
      }
    } finally {
      if (attempted && this.completed === turn) this.completed = null;
      this.undoing = false;
    }
    if (failed) await vscode.window.showWarningMessage(this.documents.strings.nativeUndoFailed);
    if (skipped.length) {
      const details = skipped.map(({ path, reason }) => `${path} (${reason})`);
      await vscode.window.showWarningMessage(fillText(this.documents.strings.nativeUndoSkipped, { files: [...new Set(details)].join("; ") }));
    }
  }

  private editorUri(file: string): vscode.Uri {
    return vscode.Uri.file(this.editorRoot === this.root ? file :
      this.on.path.join(this.editorRoot, this.on.path.relative(this.root, file)));
  }

  private isFile(doc: vscode.TextDocument, file: string): boolean {
    return doc.uri.scheme === "file" && diskPath(this.on, this.root, this.editorRoot, doc.uri.fsPath) === file;
  }

  private undoBlock(turn: Completed, file: string, after: FileState, doc?: vscode.TextDocument): string | null {
    if (this.completed !== turn || this.turns.size || !this.activeRoot()) return this.documents.strings.nativeUndoInterrupted;
    if (!this.matches(file, after)) return this.documents.strings.nativeUndoChanged;
    if (!doc) return null;
    if (!this.isFile(doc, file) || doc.isClosed) {
      return this.documents.strings.nativeUndoEditor;
    }
    if (doc.isDirty) return this.documents.strings.nativeUndoDirty;
    // The editor shows a file of mixed line endings with one of them; the bytes on disk were compared above.
    const plain = (text: string) => after && mixesLineEndings(after.text) ? text.replace(/\r\n/g, "\n") : text;
    if (after && plain(doc.getText()) !== plain(after.text)) return this.documents.strings.nativeUndoChanged;
    return null;
  }

  private autoSaveBlock(file: string): string | null {
    const autoSave = vscode.workspace.getConfiguration("files", this.editorUri(file)).get("autoSave");
    return autoSave === "off" ? null : this.documents.strings.nativeUndoAutoSave;
  }

  /** Why a file of the turn cannot be undone now. */
  private fileBlock(turn: Completed, { path: file, before, after, moved }: ReverseFile): string | null {
    const blocked = this.undoBlock(turn, file, after);
    if (blocked) return blocked;
    for (const doc of vscode.workspace.textDocuments) {
      if (!doc.isClosed && this.isFile(doc, file)) {
        const reason = this.undoBlock(turn, file, after, doc);
        if (reason) return reason;
      }
    }
    const edited = moved ? moved.after : after;
    return (edited && before !== null && edited.text !== before ? this.autoSaveBlock(file) : null);
  }

  /** Creates, deletes or moves one file through the editor, whose own undo can take it back. */
  private async applyFile(build: (edit: vscode.WorkspaceEdit) => void, done: () => boolean): Promise<boolean> {
    const edit = new vscode.WorkspaceEdit();
    build(edit);
    try {
      return await vscode.workspace.applyEdit(edit) && done();
    } catch {
      return false;
    }
  }

  private async undoFile(turn: Completed, item: ReverseFile): Promise<boolean | string> {
    const { path: file, before, after, moved } = item;
    const uri = vscode.Uri.file(file);
    const blocked = this.fileBlock(turn, item) ??
      (moved ? this.fileBlock(turn, { path: moved.path, after: moved.after, before: null }) : null);
    if (blocked) return blocked;
    if (moved) {
      const back = await this.applyFile((edit) => edit.renameFile(vscode.Uri.file(moved.path), uri, { overwrite: false }),
        () => this.textOf(file) === moved.after.text && this.textOf(moved.path) === null);
      const now = snapshot(this.on, this.root, file);
      if (!back || !now || now.text === before || before === null) return back;
      // The file has its name back. An edit that is skipped now leaves the undo half done: a failure.
      return await this.editFile(turn, file, before, now) === true;
    }
    if (before === null) {
      return this.applyFile((edit) => edit.deleteFile(uri, { ignoreIfNotExists: false }), () => this.textOf(file) === null);
    }
    if (after === null) {
      return this.applyFile((edit) => edit.createFile(uri, { overwrite: false, contents: Buffer.from(before) }),
        () => this.textOf(file) === before);
    }
    return this.editFile(turn, file, before, after);
  }

  /** The text on disk, null for no file, undefined for a path that is not safe to read. */
  private textOf(file: string): string | null | undefined {
    const state = snapshot(this.on, this.root, file);
    return state && state.text;
  }

  private async editFile(turn: Completed, file: string, before: string, after: Snapshot): Promise<boolean | string> {
    const block = (doc?: vscode.TextDocument) =>
      this.fileBlock(turn, { path: file, before, after }) ??
      (doc ? this.undoBlock(turn, file, after, doc) : null);
    let editor = vscode.window.visibleTextEditors.find(({ document }) => this.isFile(document, file));
    let blocked = block(editor?.document);
    if (blocked) return blocked;
    if (!editor) {
      try {
        const document = await vscode.workspace.openTextDocument(this.editorUri(file));
        blocked = block(document);
        if (blocked) return blocked;
        editor = await vscode.window.showTextDocument(document, { preserveFocus: true, preview: false });
        if (editor.document !== document) return this.documents.strings.nativeUndoEditor;
      } catch {
        return this.documents.strings.nativeUndoEditor;
      }
    }
    // Opening the model or showing the editor can yield to workspace and child events.
    // Revalidate immediately before submitting the versioned model edit.
    blocked = block(editor.document);
    if (blocked) return blocked;
    try {
      const eol = before.includes("\r\n") ? vscode.EndOfLine.CRLF : vscode.EndOfLine.LF;
      return await editor.edit((edit) => {
        edit.replace(fullTextRange(after.text), before);
        if (before.includes("\n") && editor.document.eol !== eol) edit.setEndOfLine(eol);
      });
    } catch {
      return false;
    }
  }

  reset(): void {
    this.sessionGeneration += 1;
    const keys = [...this.turns.keys()];
    this.turns.clear();
    this.completed = null;
    for (const key of keys) {
      this.documents.update(this, key);
      this.documents.detach(key, this);
    }
  }

  private matches(file: string, after: FileState): boolean {
    const now = snapshot(this.on, this.root, file);
    return now !== undefined && now?.identity === after?.identity && now?.text === after?.text;
  }
}

type DiffScheme = typeof BEFORE_SCHEME | typeof PROPOSED_SCHEME;

interface VirtualDocument {
  scheme: DiffScheme;
  uri: vscode.Uri;
  text: string;
  owner?: { session: DiffSession; turn: string; item: string };
}

/** One item's proposed change as an open diff shows it now. */
export interface ShownProposal {
  session: DiffSession;
  turn: string;
  item: string;
  files: string[];
  sides: VirtualDocument[];
  texts: string[];
}

function tabSides(tab: vscode.Tab | undefined): vscode.Uri[] {
  const input = tab?.input as { modified?: vscode.Uri; textDiffs?: { modified?: vscode.Uri }[] } | undefined;
  const sides = Array.isArray(input?.textDiffs) ? input.textDiffs.map((diff) => diff.modified) : [input?.modified];
  return sides.filter((uri) => uri !== undefined);
}

/** What VS Code calls the diff of several files: its address names no request, and no tab says which address it has. */
const MULTI_DIFF_SCHEME = "multi-diff-editor";

/** The diffs of several files that are in view, anybody's: a button above one of them could be above any of them. */
function multiDiffsInView(): vscode.Tab[] {
  return vscode.window.tabGroups.all.map((group) => group.activeTab)
    .filter((tab) => tab !== undefined && Array.isArray((tab.input as { textDiffs?: unknown } | undefined)?.textDiffs)) as vscode.Tab[];
}

export class DiffDocuments implements vscode.Disposable {
  private readonly emitters = {
    [BEFORE_SCHEME]: new vscode.EventEmitter<vscode.Uri>(),
    [PROPOSED_SCHEME]: new vscode.EventEmitter<vscode.Uri>(),
  };
  private readonly contents = new Map<string, VirtualDocument>();
  private readonly opened = new Map<DiffSession, Map<string, [VirtualDocument, VirtualDocument]>>();
  readonly sessions = new Set<DiffSession>();
  /** What the editor was last told: no diff has an Accept. */
  private offered = "[[],false,false]";
  private readonly registrations: vscode.Disposable[];

  constructor(
    private readonly locale: () => string | undefined = () => vscode.env?.language,
    readonly nativeDiffs = true,
  ) {
    this.registrations = nativeDiffs ? ([BEFORE_SCHEME, PROPOSED_SCHEME] as const).map((scheme) =>
      vscode.workspace.registerTextDocumentContentProvider(scheme, {
        onDidChange: this.emitters[scheme].event,
        provideTextDocumentContent: (uri) => {
          const doc = this.contents.get(uri.toString());
          if (!doc || uri.scheme !== scheme) throw new Error(this.strings.nativeDiffUnavailable);
          return doc.text;
        },
      })) : [];
  }

  /** The texts in the editor's language. */
  get strings(): Strings {
    return stringsFor(this.locale());
  }

  async open(sessions: ReadonlySet<DiffSession>): Promise<void> {
    const choices = [...sessions].flatMap((session) => {
      const byTurn = new Map<string, View[]>();
      for (const view of session.views()) {
        const list = byTurn.get(view.turn) ?? [];
        list.push(view);
        byTurn.set(view.turn, list);
      }
      return [...byTurn.values()].flatMap((views) => {
        const description = views[0].proposal ? this.strings.nativeDiffProposed : this.strings.nativeDiffCompleted;
        return [
          ...(views.length > 1 ? [{ label: this.strings.nativeDiffAll, description, session, generation: session.generation, views }] : []),
          ...views.map((view) => ({ label: view.label, description, session, generation: session.generation, views: [view] })),
        ];
      });
    });
    if (!choices.length) {
      await vscode.window.showInformationMessage(this.strings.nativeDiffUnavailable);
      return;
    }
    const picked = await vscode.window.showQuickPick(choices);
    if (!picked || !sessions.has(picked.session) || picked.generation !== picked.session.generation) return;
    const { session } = picked;
    const currentViews = session.views();
    const resources: [vscode.Uri, vscode.Uri, vscode.Uri][] = [];
    for (const choice of picked.views) {
      const view = currentViews.find((candidate) => candidate.file === choice.file && candidate.turn === choice.turn &&
        candidate.proposal === choice.proposal && candidate.before === choice.before && candidate.after === choice.after);
      if (!view) continue;
      const left = this.allocate(BEFORE_SCHEME, view.file, view.before);
      const right = this.allocate(PROPOSED_SCHEME, view.file, view.after);
      if (view.proposal) {
        const byProposal = this.opened.get(session) ?? new Map<string, [VirtualDocument, VirtualDocument]>();
        byProposal.set(view.proposal, [left, right]);
        const [turn, item] = JSON.parse(view.proposal) as [string, string];
        right.owner = { session, turn, item };
        this.opened.set(session, byProposal);
      }
      resources.push([left.uri, left.uri, right.uri]);
      if (resources.length === MAX_FILES) break;
    }
    if (resources.length === 1) {
      await vscode.commands.executeCommand("vscode.diff", resources[0][1], resources[0][2], picked.label);
    } else if (resources.length) {
      await vscode.commands.executeCommand("vscode.changes", this.strings.nativeDiffAll, resources);
    }
  }

  /** The sides of the diff a command is for: the one it was pressed above, or without one the active tab. */
  private sidesFor(uri: unknown): vscode.Uri[] {
    if (uri === undefined) return tabSides(vscode.window.tabGroups.activeTabGroup.activeTab);
    if (!(uri instanceof vscode.Uri)) return [];
    if (uri.scheme === PROPOSED_SCHEME) return [uri];
    const several = uri.scheme === MULTI_DIFF_SCHEME ? multiDiffsInView() : [];
    return several.length === 1 ? tabSides(several[0]) : [];
  }

  /**
   * The one item the given diff, or the active tab, proposes; null when it is none, several, out of date or not to be told.
   * Decline needs a tracked proposal, even when its preview is stale or its newest list is unreadable.
   */
  shown(uri?: unknown, declining = false): ShownProposal | null {
    const shown = this.proposalIn(this.sidesFor(uri));
    if (!shown || (declining && shown.session.canDecline(shown.turn, shown.item)) || this.current(shown)) return shown;
    this.update(shown.session, shown.turn);
    return null;
  }

  /** The one item these sides propose, or null; an open diff that is out of date is left as it is. */
  shownIn(uris: readonly vscode.Uri[]): ShownProposal | null {
    const shown = this.proposalIn(uris);
    return shown && this.current(shown) ? shown : null;
  }

  private proposalIn(uris: readonly vscode.Uri[]): ShownProposal | null {
    const sides = uris.map((side) => this.contents.get(side.toString()));
    const owner = sides[0]?.owner;
    if (!owner) return null;
    const { session, turn, item } = owner;
    const files: string[] = [];
    for (const side of sides) {
      const entry = [...this.opened.get(session) ?? []].find(([, pair]) => pair[1] === side);
      if (!side || !entry || side.owner?.session !== session || side.owner.turn !== turn || side.owner.item !== item) return null;
      files.push((JSON.parse(entry[0]) as [string, string, string])[2]);
    }
    return { session, turn, item, files, sides: sides as VirtualDocument[], texts: sides.map((side) => side!.text) };
  }

  /** Whether the diff still shows what applying the change to the files on disk would give. */
  current({ session, turn, sides, texts }: ShownProposal): boolean {
    const views = new Map(session.views(turn).map((view) => [view.proposal, view]));
    return sides.every((side, index) => [...this.opened.get(session) ?? []].some(([key, [left, right]]) => {
      const view = views.get(key);
      return right === side && right.text === texts[index] && view?.before === left.text && view.after === right.text;
    }));
  }

  /** Shows every open proposal against the files as they are on disk now. */
  refresh(): void {
    for (const [session, entries] of this.opened) {
      for (const turn of new Set([...entries.keys()].map((key) => JSON.parse(key)[0] as string))) this.update(session, turn);
    }
  }

  /** Tells the editor which open diffs have an Accept that the waiting request takes. */
  offerAccept(): void {
    const waiting = [...this.sessions].some((session) => session.approvals?.waiting);
    const offers = (tab: vscode.Tab | undefined): boolean => {
      const shown = waiting ? this.shownIn(tabSides(tab)) : null;
      return shown?.session.approvals?.offersAccept(shown) ?? false;
    };
    const diffs = vscode.window.tabGroups.all.flatMap((group) => group.tabs)
      .filter((tab) => tabSides(tab).length === 1 && offers(tab)).map((tab) => tabSides(tab)[0].toString());
    // For the palette, which answers for the active tab.
    const active = offers(vscode.window.tabGroups.activeTabGroup.activeTab);
    // The title bar of a diff of several files: this key holds for all of them, so there may be one only.
    const several = multiDiffsInView();
    const multi = several.length === 1 && offers(several[0]);
    const now = JSON.stringify([diffs, active, multi]);
    if (now === this.offered) return;
    this.offered = now;
    void vscode.commands.executeCommand("setContext", "ragon.acceptableDiffs", diffs);
    void vscode.commands.executeCommand("setContext", "ragon.activeDiffAcceptable", active);
    void vscode.commands.executeCommand("setContext", "ragon.multiDiffAcceptable", multi);
  }

  /**
   * The request about an item has ended: closes its diffs, but no diff that also shows another change. One that
   * stays open, or a button kept from before, answers no later request; that takes a diff opened anew.
   */
  close(approvals: ApprovalSession, turn: string, item: string): void {
    const tabs = vscode.window.tabGroups.all.flatMap((group) => group.tabs).filter((tab) => {
      const sides = tabSides(tab);
      return sides.length > 0 && sides.every((side) => {
        const owner = this.contents.get(side.toString())?.owner;
        return owner?.session.approvals === approvals && owner.turn === turn && owner.item === item;
      });
    });
    for (const doc of this.contents.values()) {
      if (doc.owner?.session.approvals === approvals && doc.owner.turn === turn && doc.owner.item === item) delete doc.owner;
    }
    if (tabs.length) void Promise.resolve(vscode.window.tabGroups.close(tabs, true)).catch(() => undefined);
  }

  /** Opens the text on disk beside the editor's own copy of a file. */
  async compare(file: vscode.Uri, disk: string, title: string): Promise<void> {
    await vscode.commands.executeCommand("vscode.diff", this.allocate(BEFORE_SCHEME, file.fsPath, disk).uri, file, title);
  }

  update(session: DiffSession, turnKey: string): void {
    const entries = this.opened.get(session);
    if (!entries?.size) return;
    const views = new Map(session.views(turnKey).map((view) => [view.proposal, view]));
    for (const [key, pair] of entries) {
      const [turn, item] = JSON.parse(key) as [string, string, string];
      if (turn !== turnKey) continue;
      const view = views.get(key);
      const missing = session.unread(turn, item) ? this.strings.nativeDiffUnread : this.strings.nativeDiffUnavailable;
      for (const [index, doc] of pair.entries()) {
        const text = view ? (index ? view.after : view.before) : missing;
        if (doc.text !== text) {
          doc.text = text;
          this.emitters[doc.scheme].fire(doc.uri);
        }
      }
    }
  }

  detach(turnKey: string, session: DiffSession): void {
    const entries = this.opened.get(session);
    if (!entries) return;
    for (const key of entries.keys()) {
      if (JSON.parse(key)[0] === turnKey) entries.delete(key);
    }
    if (!entries.size) this.opened.delete(session);
  }

  dispose(): void {
    for (const registration of this.registrations) registration.dispose();
    for (const emitter of Object.values(this.emitters)) emitter.dispose();
    this.contents.clear();
    this.opened.clear();
    this.sessions.clear();
  }

  private allocate(scheme: DiffScheme, file: string, text: string): VirtualDocument {
    const uri = vscode.Uri.from({ scheme, path: `/${path.basename(file)}`, query: randomUUID() });
    const doc: VirtualDocument = { scheme, uri, text };
    if (this.contents.size >= MAX_OPEN_DOCUMENTS) {
      const oldest = this.contents.keys().next().value;
      if (oldest !== undefined) this.contents.delete(oldest);
    }
    this.contents.set(uri.toString(), doc);
    return doc;
  }
}
