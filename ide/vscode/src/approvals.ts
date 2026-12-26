/** File-change approvals answered from the panel or a native diff, and the guard for unsaved edits (IDE spec §5). */

import fs from "node:fs";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import * as vscode from "vscode";
import { diffPathKey, type DiffDocuments, type ShownProposal } from "./diff";
import { fillText } from "./strings";

export const ACCEPT_DIFF_COMMAND = "ragon.acceptDiff";
export const DECLINE_DIFF_COMMAND = "ragon.declineDiff";

/** How many changes one child can make the host remember. A forgotten one is guarded as unknown. */
const MAX_ITEMS = 1024;
const MAX_COMPARE = 5 * 1024 * 1024;

type RequestId = string | number;

const FILE_CHANGE = "item/fileChange/requestApproval";

/** The answers a file change takes (`FileChangeApprovalDecision`): the two that allow something, and the refusals. */
const APPROVING = ["accept", "acceptForSession"];
const REFUSING = ["decline", "cancel"];

interface Pending {
  id: RequestId;
  /** The request as it came: an answer says which one it is for. */
  params: Record<string, unknown>;
  /** The change it asks about; null when the request does not say. */
  item: string | null;
  /** Every field of the request is known here and can be read. */
  whole: boolean;
  /** It says more than its files: a reason, or a folder to write in. A diff shows neither. */
  more: boolean;
  /** The approving answers the request takes. */
  offered: readonly string[];
}

interface Change {
  source: string;
  target: string;
  /** The diff of the file is the whole change: no move, no deletion, and something to see. */
  plain: boolean;
}

interface ChangeItem {
  turn: string;
  /** Where the changes are; null when the host cannot tell. */
  changes: Change[] | null;
  /** Each entry of the newest list is known here and can be read. */
  whole: boolean;
  /** The path and the kind of each entry of the newest list, as they came. */
  scope: unknown;
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown> : null;
}

/** The fields of a file change request (`item/fileChange/requestApproval`); another request's fields are not known here. */
const REQUEST_FIELDS = ["threadId", "turnId", "itemId", "startedAtMs", "reason", "grantRoot", "availableDecisions"];

/** Whether an object has only these fields; one that is null says nothing. */
function onlyFields(value: Record<string, unknown>, known: readonly string[]): boolean {
  return Object.entries(value).every(([key, entry]) => known.includes(key) || entry === null || entry === undefined);
}

/** Whether every field of a request is known and can be read. */
function wholeRequest(params: Record<string, unknown>): boolean {
  const { reason = null, grantRoot = null } = params;
  return onlyFields(params, REQUEST_FIELDS) && (reason === null || typeof reason === "string") &&
    (grantRoot === null || (typeof grantRoot === "string" && grantRoot.trim() !== ""));
}

/** Whether every entry of a list of changes is known and can be read: one that is not could be anything. */
function wholeChanges(raw: unknown): boolean {
  return Array.isArray(raw) && raw.length > 0 && raw.every((value) => {
    const entry = record(value);
    const kind = record(entry?.kind);
    if (!entry || !kind || !onlyFields(entry, ["path", "kind", "diff"])) return false;
    if (typeof entry.path !== "string" || !entry.path.trim() || typeof entry.diff !== "string") return false;
    if (kind.type === "add" || kind.type === "delete") return onlyFields(kind, ["type"]);
    // `movePath` is an older server's spelling.
    const moves = [kind.move_path, kind.movePath].filter((move) => move !== null && move !== undefined);
    return kind.type === "update" && onlyFields(kind, ["type", "move_path", "movePath"]) &&
      moves.every((move) => typeof move === "string" && move.trim() !== "" && move === moves[0]);
  });
}

/** What a card says of a list of changes it showed: the path and the kind of each. */
function scopeOf(raw: unknown): unknown {
  return Array.isArray(raw) ? raw.map((entry) => [record(entry)?.path, record(entry)?.kind]) : null;
}

/**
 * The approving answers a request offers by its own list. A request without a list is an older server's,
 * which takes each. A list with a member that is not known offers none: what it means is not known either.
 */
function offeredBy(list: unknown): readonly string[] {
  if (list === undefined || list === null) return APPROVING;
  if (!Array.isArray(list) || !list.every((answer) => [...APPROVING, ...REFUSING].includes(answer))) return [];
  return APPROVING.filter((answer) => list.includes(answer));
}

/** One item of one turn of one thread, the way `DiffSession` names a turn. */
function itemKey(turn: string, item: string): string {
  return JSON.stringify([turn, item]);
}

/** The turn a message names, or null. */
function turnOf(params: Record<string, unknown>): string | null {
  const turnId = typeof params.turnId === "string" ? params.turnId : record(params.turn)?.id;
  return typeof params.threadId === "string" && typeof turnId === "string" ? JSON.stringify([params.threadId, turnId]) : null;
}

/** The file a path names after links, also for a file that is not there yet. */
function canonicalFile(file: string): string {
  let dir = path.resolve(file);
  let rest = "";
  for (;;) {
    try {
      return diffPathKey(path.join(fs.realpathSync.native(dir), rest));
    } catch {
      const parent = path.dirname(dir);
      if (parent === dir) return diffPathKey(path.resolve(file));
      rest = path.join(path.basename(dir), rest);
      dir = parent;
    }
  }
}

/** Every file open with unsaved edits: text files, and the notebooks and custom editors only their tabs know. */
function dirtyFiles(): Map<string, vscode.Uri> {
  const uris = vscode.workspace.textDocuments.filter((doc) => doc.isDirty && !doc.isClosed).map((doc) => doc.uri);
  for (const tab of vscode.window.tabGroups.all.flatMap((group) => group.tabs)) {
    const input = tab.input as { uri?: vscode.Uri; modified?: vscode.Uri } | undefined;
    const uri = input?.uri ?? input?.modified;
    if (tab.isDirty && uri) uris.push(uri);
  }
  return new Map(uris.filter((uri) => uri.scheme === "file").map((uri) => [canonicalFile(uri.fsPath), uri]));
}

/** What the changes of an item touch, or null when the host cannot tell. */
function parseChanges(raw: unknown, cwd: string | null): Change[] | null {
  if (!Array.isArray(raw) || !raw.length) return null;
  const changes: Change[] = [];
  for (const value of raw) {
    const entry = record(value);
    const kind = record(entry?.kind);
    const move = kind?.move_path ?? kind?.movePath ?? null;
    if (typeof entry?.path !== "string" || (move !== null && typeof move !== "string")) return null;
    const files = [entry.path, move ?? entry.path];
    if (files.some((file) => !file || file.includes("\0") || (!path.isAbsolute(file) && !cwd))) return null;
    const [source, target] = files.map((file) => path.resolve(cwd ?? "", file));
    const plain = (kind?.type === "add" || (kind?.type === "update" && move === null)) && Boolean(entry.diff);
    changes.push({ source, target, plain });
  }
  return changes;
}

/** The file-change requests of one surface's own child. */
export class ApprovalSession {
  private readonly pending = new Map<string, Pending>();
  private readonly items = new Map<string, ChangeItem>();

  constructor(
    private readonly placeOf: (thread: string) => string | null,
    private readonly send: (answer: { id: RequestId; result: { decision: string }; seen: { method: string; params: unknown } }) => Promise<void>,
    private readonly documents: DiffDocuments,
    private readonly changed: () => void,
  ) {}

  get waiting(): boolean {
    return this.pending.size > 0;
  }

  /** One vetted frame of the child, recorded before the panel gets it. */
  receive(payload: unknown): void {
    const frame = record(payload);
    const params = record(frame?.params);
    if (!frame) return;
    if (typeof frame.method === "string" && "id" in frame) {
      const key = JSON.stringify(frame.id);
      const before = this.pending.get(key);
      const change = frame.method === FILE_CHANGE;
      if (before && change && isDeepStrictEqual(before.params, params ?? {})) return;
      // A newer request under the id, of whatever kind, ends this one.
      this.settle(key);
      if (change) this.ask(frame.id, params ?? {});
      return;
    }
    if (!params) return;
    if (frame.method === "serverRequest/resolved" && !("id" in frame)) {
      this.settle(JSON.stringify(params.requestId));
      return;
    }
    if ("id" in frame) return;
    const turn = turnOf(params);
    if (!turn || typeof params.threadId !== "string") {
      this.doubt(params);
      return;
    }
    if (frame.method === "turn/completed") {
      const ended = new Set([...this.items].filter(([, item]) => item.turn === turn).map(([key]) => key));
      for (const [key, request] of this.pending) {
        if (request.item !== null && JSON.parse(request.item)[0] === turn) this.settle(key);
      }
      for (const key of ended) this.items.delete(key);
      return;
    }
    const item = record(params.item);
    const patch = frame.method === "item/fileChange/patchUpdated";
    const done = frame.method === "item/completed";
    if (!patch && ((frame.method !== "item/started" && !done) || item?.type !== "fileChange")) return;
    const id = patch ? params.itemId : item?.id;
    if (typeof id !== "string") return;
    const key = itemKey(turn, id);
    const raw = patch ? params.changes : item?.changes;
    const changes = parseChanges(raw, this.placeOf(params.threadId));
    this.items.delete(key);
    this.items.set(key, { turn, changes, whole: wholeChanges(raw), scope: scopeOf(raw) });
    if (this.items.size > MAX_ITEMS) this.items.delete(this.items.keys().next().value!);
    if (this.waiting) this.changed();
    if (done && item?.status === "completed" && changes) void this.warnLanded(key);
  }

  /** One file change request, kept also when it does not say what it is about: such a request takes no Accept. */
  private ask(id: unknown, params: Record<string, unknown>): void {
    if (typeof id !== "string" && typeof id !== "number") return;
    const turn = turnOf(params);
    this.pending.set(JSON.stringify(id), {
      id,
      params,
      item: turn && typeof params.itemId === "string" ? itemKey(turn, params.itemId) : null,
      whole: wholeRequest(params),
      more: Boolean(params.reason) || Boolean(params.grantRoot),
      offered: offeredBy(params.availableDecisions),
    });
    this.changed();
  }

  /** A newer message about a change that does not say whose turn it is: what is held of that change may be old. */
  private doubt(params: Record<string, unknown>): void {
    const id = typeof params.itemId === "string" ? params.itemId : record(params.item)?.id;
    for (const [key, item] of this.items) {
      if (JSON.parse(key)[1] === id) this.items.set(key, { ...item, whole: false });
    }
    if (this.waiting) this.changed();
  }

  /** Refuses the panel's Accept while a file it changes has unsaved edits, or when the request does not take it or is not understood whole. */
  checkPanel(message: unknown): void {
    const request = this.answered(message);
    if (!request) return;
    const decision = record((message as Record<string, unknown>).result)?.decision;
    const blocked = this.refusal(request, decision) ?? this.otherList(request, message, decision);
    if (blocked) throw new Error(blocked);
  }

  /** Why the list of files the card says it showed is not the newest one; null when it is, or the card says nothing of it. */
  private otherList(request: Pending, message: unknown, decision: unknown): string | null {
    const shown = record(record(record(message)?.seen)?.item)?.changes;
    if (shown === undefined || REFUSING.includes(decision as string)) return null;
    const newest = request.item === null ? undefined : this.items.get(request.item)?.scope;
    return isDeepStrictEqual(scopeOf(shown), newest) ? null : this.documents.strings.approvalReplaced;
  }

  /** The panel's answer reached the child: the diff takes none any more. */
  sentPanel(message: unknown): void {
    if (this.answered(message)) this.settle(JSON.stringify((message as Record<string, unknown>).id));
  }

  /**
   * Why this answer may not be given now, or null: the one decision, asked by the panel's answer, by the
   * diff's title bar before it offers Accept, and again when an answer is sent. Refusing is always possible;
   * a decision not known here is guarded.
   */
  private refusal(request: Pending, decision: unknown): string | null {
    if (REFUSING.includes(decision as string)) return null;
    return this.dirtyBlock(request.item) ?? this.notTaken(request, decision);
  }

  /** Why the request does not take this approving answer, whatever is open in the editor; null when it does. */
  private notTaken(request: Pending, decision: unknown): string | null {
    const item = request.item === null ? undefined : this.items.get(request.item);
    // Files the host cannot name are files nobody checked, for unsaved edits or anything else.
    if (!request.whole || !item?.whole || !item.changes) return this.documents.strings.approvalUnshown;
    return request.offered.includes(decision as string) ? null : this.documents.strings.approvalNotOffered;
  }

  /** The one request the given diff can answer. */
  private requestOf(shown: ShownProposal): Pending | null {
    const item = itemKey(shown.turn, shown.item);
    const requests = [...this.pending.values()].filter((request) => request.item === item);
    return requests.length === 1 ? requests[0] : null;
  }

  /** Whether `shown` is all the request asks for: one answer covers the whole of it, also what this diff leaves out. */
  private showsAll(shown: ShownProposal, request: Pending): boolean {
    const changes = (request.item !== null && this.items.get(request.item)?.changes) || [];
    const seen = new Set(shown.files.map(canonicalFile));
    return !request.more && changes.length > 0 && changes.length === shown.files.length && changes.length === seen.size &&
      changes.every(({ source, plain }) => plain && seen.has(canonicalFile(source)));
  }

  /** Whether the title bar of `shown` offers Accept. Unsaved edits do not hide it: pressing it names the file to save. */
  offersAccept(shown: ShownProposal): boolean {
    const request = this.requestOf(shown);
    return request !== null && this.notTaken(request, "accept") === null && this.showsAll(shown, request);
  }

  /** Sends the answer given in the title bar of `shown`; returns why it was not sent, or null. */
  async answerShown(shown: ShownProposal, decision: "accept" | "decline"): Promise<string | null> {
    const request = this.requestOf(shown);
    if (!request) return this.documents.strings.approvalGone;
    if (decision === "accept") {
      const blocked = this.refusal(request, decision);
      if (blocked) return blocked;
      if (!this.showsAll(shown, request)) return this.documents.strings.approvalPartial;
    }
    try {
      await this.send({ id: request.id, result: { decision }, seen: { method: FILE_CHANGE, params: request.params } });
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
    this.settle(JSON.stringify(request.id));
    return null;
  }

  /** The child is gone: its requests take no answer, and the next child may use their ids again. */
  reset(): void {
    this.items.clear();
    if (!this.pending.size) return;
    this.pending.clear();
    this.changed();
  }

  private answered(message: unknown): Pending | undefined {
    const frame = record(message);
    if (!frame || typeof frame.method === "string" || !("id" in frame) || !("result" in frame)) return undefined;
    return this.pending.get(JSON.stringify(frame.id));
  }

  private settle(key: string): void {
    const request = this.pending.get(key);
    if (!request) return;
    this.pending.delete(key);
    if (request.item !== null) {
      const [turn, item] = JSON.parse(request.item) as [string, string];
      this.documents.close(this, turn, item);
    }
    this.changed();
  }

  /** The unsaved files among the item's own; every unsaved file when the item's files are not known. */
  private dirtyIn(item: string | null): vscode.Uri[] {
    const dirty = dirtyFiles();
    const changes = item === null ? null : this.items.get(item)?.changes;
    if (!changes) return [...dirty.values()];
    const files = new Set(changes.flatMap(({ source, target }) => [canonicalFile(source), canonicalFile(target)]));
    return [...dirty].filter(([file]) => files.has(file)).map(([, uri]) => uri);
  }

  private dirtyBlock(item: string | null): string | null {
    const [first] = this.dirtyIn(item);
    return first ? fillText(this.documents.strings.approvalDirty, { file: vscode.workspace.asRelativePath(first) }) : null;
  }

  /** A change landed on a file with unsaved edits: the editor keeps them, and the user hears of it. */
  private async warnLanded(item: string): Promise<void> {
    const dirty = this.dirtyIn(item);
    if (!dirty.length) return;
    const names = dirty.map((uri) => vscode.workspace.asRelativePath(uri));
    const choice = await vscode.window.showWarningMessage(
      fillText(this.documents.strings.dirtyLanded, { files: names.join(", ") }), this.documents.strings.dirtyCompare);
    if (choice !== this.documents.strings.dirtyCompare) return;
    for (const uri of dirty) {
      let text = "";
      try {
        const stat = fs.statSync(uri.fsPath);
        if (!stat.isFile() || stat.size > MAX_COMPARE) throw new Error("not a file to compare");
        text = fs.readFileSync(uri.fsPath, "utf8");
      } catch (error) {
        // A file the change deleted compares with nothing; one that cannot be read is not shown as empty.
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
          await vscode.window.showWarningMessage(this.documents.strings.nativeDiffUnavailable);
          continue;
        }
      }
      await this.documents.compare(uri, text, fillText(this.documents.strings.dirtyCompareTitle, { file: path.basename(uri.fsPath) }));
    }
  }
}

/** The title-bar commands and the listeners that keep an open diff true to the disk. */
export function registerApprovals(documents: DiffDocuments): vscode.Disposable[] {
  const answer = async (decision: "accept" | "decline", uri: unknown): Promise<void> => {
    const shown = documents.shown(uri);
    const problem = shown?.session.approvals
      ? await shown.session.approvals.answerShown(shown, decision)
      : documents.strings.approvalGone;
    if (problem) await vscode.window.showWarningMessage(problem);
  };
  return [
    vscode.commands.registerCommand(ACCEPT_DIFF_COMMAND, (uri?: unknown) => answer("accept", uri)),
    vscode.commands.registerCommand(DECLINE_DIFF_COMMAND, (uri?: unknown) => answer("decline", uri)),
    vscode.workspace.onDidSaveTextDocument(() => {
      documents.refresh();
      documents.offerAccept();
    }),
    vscode.window.tabGroups.onDidChangeTabs(() => documents.offerAccept()),
    vscode.window.tabGroups.onDidChangeTabGroups(() => documents.offerAccept()),
  ];
}
