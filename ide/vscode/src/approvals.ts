/** File-change approvals answered from the panel or a native diff, and the guard for unsaved edits (IDE spec §5). */

import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import * as vscode from "vscode";
import { shownChanges, type ShownChange } from "../../../desktop/shared/shown-changes";
import { Asked, refuses } from "../../../desktop/ui/src/approval-scope";
import { FILE_CHANGE, fileNamed, offeredFileAnswers, REFUSING, wholeFileRequest } from "./answers";
import { diffPathKey, diffSystem, type DiffDocuments, type DiffSystem, type ShownProposal } from "./diff";
import { fillText, stringsFor } from "./strings";

export const ACCEPT_DIFF_COMMAND = "ragon.acceptDiff";
export const DECLINE_DIFF_COMMAND = "ragon.declineDiff";

/** How many changes one child can make the host remember. A forgotten one is guarded as unknown. */
const MAX_ITEMS = 1024;
const MAX_COMPARE = 5 * 1024 * 1024;

type RequestId = string | number;

interface Pending {
  id: RequestId;
  /** The request as it came, and the host's own value for it: an answer says which one it is for. */
  params: Record<string, unknown>;
  arrival: unknown;
  /** The change it asks about; null when the request does not say. */
  item: string | null;
  /** Every field of the request is known here and can be read. */
  whole: boolean;
  /** It says more than its files: a reason, or a folder to write in. A diff shows neither. */
  more: boolean;
  /** The approving answers the request takes. */
  offered: readonly string[];
  /** What a diff shows may not be what is asked: the change came, or was told otherwise, after the request. For good. */
  stale: boolean;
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
  /** The files of the newest list; null when an entry is not known here or cannot be read. */
  shown: ShownChange[] | null;
  /** Tells the newest list from another one, with its texts. */
  digest: string;
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown> : null;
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
function canonicalFile(on: DiffSystem, file: string): string {
  let dir = on.path.resolve(file);
  let rest = "";
  for (;;) {
    try {
      return diffPathKey(on.path.join(on.realpath(dir), rest));
    } catch {
      const parent = on.path.dirname(dir);
      if (parent === dir) return diffPathKey(on.path.resolve(file));
      rest = on.path.join(on.path.basename(dir), rest);
      dir = parent;
    }
  }
}

/** The server a Windows path starts on, or null. */
function serverOf(file: string): string | null {
  return /^\\\\([^\\]+)/.exec(file)?.[1].toLowerCase() ?? null;
}

/** Every file open with unsaved edits: text files, and the notebooks and custom editors only their tabs know. */
function dirtyFiles(on: DiffSystem): Map<string, vscode.Uri> {
  const uris = vscode.workspace.textDocuments.filter((doc) => doc.isDirty && !doc.isClosed).map((doc) => doc.uri);
  for (const tab of vscode.window.tabGroups.all.flatMap((group) => group.tabs)) {
    const input = tab.input as { uri?: vscode.Uri; modified?: vscode.Uri } | undefined;
    const uri = input?.uri ?? input?.modified;
    if (tab.isDirty && uri) uris.push(uri);
  }
  return new Map(uris.filter((uri) => uri.scheme === "file").map((uri) => [canonicalFile(on, uri.fsPath), uri]));
}

/** What the changes of an item touch, or null when the host cannot tell. */
function parseChanges(raw: unknown, cwd: string | null, windows: boolean): Change[] | null {
  if (!Array.isArray(raw) || !raw.length) return null;
  const changes: Change[] = [];
  for (const value of raw) {
    const entry = record(value);
    const kind = record(entry?.kind);
    const move = kind?.move_path ?? kind?.movePath ?? null;
    if (typeof entry?.path !== "string" || (move !== null && typeof move !== "string")) return null;
    const [source, target] = [entry.path, move ?? entry.path].map((file) => fileNamed(file, cwd, windows));
    if (source === null || target === null) return null;
    const plain = (kind?.type === "add" || (kind?.type === "update" && move === null)) && Boolean(entry.diff);
    changes.push({ source, target, plain });
  }
  return changes;
}

/** The file-change requests of one surface's own child. */
export class ApprovalSession {
  private readonly pending = new Map<string, Pending>();
  private readonly items = new Map<string, ChangeItem>();
  /** Whether the change of each request is in progress, by the rule the cards of the panel follow. */
  private readonly asked = new Asked();

  constructor(
    private readonly placeOf: (thread: string) => string | null,
    private readonly send: (message: unknown) => Promise<void>,
    /** Null when native diffs are off: then no file of a change is tracked, and an Accept still needs its change in progress. */
    private readonly documents: DiffDocuments | null,
    private readonly locale: () => string,
    private readonly changed?: () => void,
    /** The system of the child's paths and of the files they name. */
    private readonly on: DiffSystem = diffSystem(process.platform),
  ) {}

  get waiting(): boolean {
    return this.pending.size > 0;
  }

  /** One vetted frame of the child, recorded before the panel gets it. */
  receive(payload: unknown): void {
    const frame = record(payload);
    this.asked.take(frame);
    const params = record(frame?.params);
    if (!frame) return;
    if (typeof frame.method === "string" && "id" in frame) {
      const key = JSON.stringify(frame.id);
      const before = this.pending.get(key);
      const change = frame.method === FILE_CHANGE;
      // The filter gives a request that is sent again while it waits the value it had.
      if (before && change && before.arrival === frame.arrival) return;
      // A newer request under the id, of whatever kind, ends this one.
      this.settle(key);
      if (change) this.ask(frame.id, params ?? {}, frame.arrival);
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
    const changes = parseChanges(raw, this.placeOf(params.threadId), this.on.windows);
    const digest = createHash("sha256").update(JSON.stringify(raw) ?? "").digest("hex");
    if (this.items.get(key)?.digest !== digest) this.outdate(key);
    this.items.delete(key);
    this.items.set(key, { turn, changes, shown: shownChanges(raw, "with texts"), digest });
    if (this.items.size > MAX_ITEMS) this.items.delete(this.items.keys().next().value!);
    if (this.waiting) this.changed?.();
    if (done && item?.status === "completed" && changes && this.documents) void this.warnLanded(key, this.documents);
  }

  /** One file change request, kept also when it does not say what it is about: such a request takes no Accept. */
  private ask(id: unknown, params: Record<string, unknown>, arrival: unknown): void {
    if (typeof id !== "string" && typeof id !== "number") return;
    const turn = turnOf(params);
    const item = turn && typeof params.itemId === "string" ? itemKey(turn, params.itemId) : null;
    // The server answers the newest question about a change: an older one would get its answer.
    if (item !== null) this.outdate(item);
    this.pending.set(JSON.stringify(id), {
      id,
      params,
      arrival,
      item,
      whole: wholeFileRequest(params, typeof params.threadId === "string" ? this.placeOf(params.threadId) : null, this.on.windows),
      more: Boolean(params.reason) || Boolean(params.grantRoot),
      offered: offeredFileAnswers(params.availableDecisions),
      stale: item === null || !this.items.has(item),
    });
    this.changed?.();
  }

  /** What the waiting requests about this change were asked with is not what a diff of it shows now. */
  private outdate(item: string): void {
    for (const request of this.pending.values()) if (request.item === item) request.stale = true;
  }

  /** A newer message about a change that does not say whose turn it is: what is held of that change may be old. */
  private doubt(params: Record<string, unknown>): void {
    const id = typeof params.itemId === "string" ? params.itemId : record(params.item)?.id;
    for (const [key, item] of this.items) {
      if (JSON.parse(key)[1] !== id) continue;
      this.items.set(key, { ...item, shown: null });
      this.outdate(key);
    }
    if (this.waiting) this.changed?.();
  }

  /**
   * Every answer, from the panel or the title bar of a diff, passes the one check of `refusal` immediately before it is
   * written to the child, with native diffs on or off; the diff takes none once the child has it. An answer to any other
   * request passes `closed`, the same check of whether its item is in progress.
   */
  async sendChecked(message: unknown): Promise<void> {
    const request = this.answered(message);
    const result = record((message as Record<string, unknown> | null)?.result);
    const blocked = request ? this.refusal(request, result?.decision) : this.closed(message, result);
    if (blocked) throw new Error(blocked);
    await this.send(message);
    if (request && this.answered(message) === request) this.settle(JSON.stringify(request.id));
  }

  /**
   * Why this answer may not be given now, or null: the one decision, asked by the panel's answer, by the
   * diff's title bar before it offers Accept, and again when an answer is sent. Refusing is always possible;
   * a decision not known here is guarded.
   */
  private refusal(request: Pending, decision: unknown, running = true): string | null {
    if (REFUSING.includes(decision as string)) return null;
    // A change that is over takes nothing but a refusal, whatever else is wrong with the answer (#4227).
    if (this.asked.seen(request.id)?.state === "over") return stringsFor(this.locale()).approvalOver;
    // Unsaved edits are known only with native diffs; what the request is and takes is known with them or without.
    const documents = this.documents;
    const shape = (documents ? this.dirtyBlock(request.item, documents) : null) ?? this.notTaken(request, decision);
    // Whether the change is in progress is asked last: whatever else is wrong with the answer is named first.
    return shape ?? (running ? this.notRunning(request) : null);
  }

  /** Why the request does not take this approving answer, whatever is open in the editor; null when it does. */
  private notTaken(request: Pending, decision: unknown): string | null {
    const item = request.item === null ? undefined : this.items.get(request.item);
    const strings = this.documents?.strings ?? stringsFor(this.locale());
    // Files the host cannot name are files nobody checked, for unsaved edits or anything else.
    if (!request.whole || !item?.shown || !item.changes) return strings.approvalUnshown;
    return request.offered.includes(decision as string) ? null : strings.approvalNotOffered;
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
    // Both lists are named by `fileNamed`, so the same file has the same name in them.
    const seen = new Set(shown.files.map(diffPathKey));
    return !request.more && changes.length > 0 && changes.length === shown.files.length && changes.length === seen.size &&
      changes.every(({ source, plain }) => plain && seen.has(diffPathKey(source)));
  }

  /** Whether the title bar of `shown` offers Accept. Unsaved edits do not hide it: pressing it names the file to save. */
  offersAccept(shown: ShownProposal): boolean {
    const request = this.requestOf(shown);
    return this.documents !== null && request !== null && this.notTaken(request, "accept") === null &&
      this.notRunning(request) === null && this.showsAll(shown, request) && !request.stale;
  }

  /** Sends the answer given in the title bar of `shown`; returns why it was not sent, or null. */
  async answerShown(shown: ShownProposal, decision: "accept" | "decline"): Promise<string | null> {
    const documents = this.documents;
    const request = this.requestOf(shown);
    if (!documents || !request) return stringsFor(this.locale()).approvalGone;
    if (decision === "accept") {
      // Whether the change is in progress is asked by `sendChecked`, after what this diff shows of it.
      const blocked = this.refusal(request, decision, false);
      if (blocked) return blocked;
      if (!this.showsAll(shown, request)) return documents.strings.approvalPartial;
      if (request.stale) return documents.strings.approvalReplaced;
    }
    const changes = request.item === null ? null : this.items.get(request.item)?.shown;
    try {
      await this.sendChecked({ id: request.id, result: { decision }, seen: { method: FILE_CHANGE, params: request.params, arrival: request.arrival, item: changes ? { changes } : null } });
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
    return null;
  }

  /** The child is gone: its requests take no answer, and the next child may use their ids again. */
  reset(): void {
    this.items.clear();
    this.asked.clear();
    if (!this.pending.size) return;
    this.pending.clear();
    this.changed?.();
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
      this.documents?.close(this, turn, item);
    }
    this.changed?.();
  }

  /**
   * The unsaved files among the item's own, and every unsaved file when that is not known: the item's files are not, or
   * one is on a server the editor has nothing open on. The disk is asked only to compare with an unsaved file, and
   * never on such a server: that can take long, and the server learns of it.
   */
  private dirtyIn(item: string | null): { own: vscode.Uri[]; unknown: vscode.Uri[] } {
    const dirty = dirtyFiles(this.on);
    if (!dirty.size) return { own: [], unknown: [] };
    const changes = item === null ? null : this.items.get(item)?.changes;
    const named = changes?.flatMap(({ source, target }) => [source, target]) ?? [];
    const open = [...dirty.keys(), ...(vscode.workspace.workspaceFolders ?? []).map(({ uri }) => uri.fsPath)];
    const servers = new Set([null, ...open.map(serverOf)]);
    const near = named.filter((file) => servers.has(serverOf(file)));
    const files = new Set(near.map((file) => canonicalFile(this.on, file)));
    return {
      own: [...dirty].filter(([file]) => files.has(file)).map(([, uri]) => uri),
      unknown: changes && near.length === named.length ? [] : [...dirty.values()],
    };
  }

  /**
   * Why an answer to a request that is no file change may not go now (#4227): it approves something although the item
   * the request is about is over, not said to be in progress, or of another kind than the request asks about. The rule
   * is the cards' own (`Asked`), which keeps that an item is over also once it is forgotten. A refusal always goes.
   */
  private closed(message: unknown, result: Record<string, unknown> | null): string | null {
    const frame = record(message);
    if (!frame || typeof frame.method === "string" || !("id" in frame) || !("result" in frame)) return null;
    const seen = this.asked.seen(frame.id);
    if (!seen?.state || (result && refuses(seen.method, result))) return null;
    const strings = stringsFor(this.locale());
    return seen.state === "over" ? strings.approvalOver : strings.approvalNotRunning;
  }

  /** Why the change of this request takes no approval now (#4227): it is over, or nobody said that it is in progress. */
  private notRunning(request: Pending): string | null {
    const seen = this.asked.seen(request.id);
    const strings = stringsFor(this.locale());
    if (seen?.state === "over") return strings.approvalOver;
    if (this.asked.passes(request.id, seen)) return null;
    // A newer request or message about the change took this one's place: that is the reason named. Otherwise also one
    // that nobody told, or whose files cannot be read.
    return request.stale ? strings.approvalReplaced : strings.approvalNotRunning;
  }

  private dirtyBlock(item: string | null, documents: DiffDocuments): string | null {
    const { own, unknown } = this.dirtyIn(item);
    const [first] = [...own, ...unknown];
    return first ? fillText(documents.strings.approvalDirty, { file: vscode.workspace.asRelativePath(first) }) : null;
  }

  /** A change landed on a file with unsaved edits: the editor keeps them, and the user hears of it. */
  private async warnLanded(item: string, documents: DiffDocuments): Promise<void> {
    const dirty = this.dirtyIn(item).own;
    if (!dirty.length) return;
    const names = dirty.map((uri) => vscode.workspace.asRelativePath(uri));
    const choice = await vscode.window.showWarningMessage(
      fillText(documents.strings.dirtyLanded, { files: names.join(", ") }), documents.strings.dirtyCompare);
    if (choice !== documents.strings.dirtyCompare) return;
    for (const uri of dirty) {
      let text = "";
      try {
        const stat = fs.statSync(uri.fsPath);
        if (!stat.isFile() || stat.size > MAX_COMPARE) throw new Error("not a file to compare");
        text = fs.readFileSync(uri.fsPath, "utf8");
      } catch (error) {
        // A file the change deleted compares with nothing; one that cannot be read is not shown as empty.
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
          await vscode.window.showWarningMessage(documents.strings.nativeDiffUnavailable);
          continue;
        }
      }
      await documents.compare(uri, text, fillText(documents.strings.dirtyCompareTitle, { file: path.basename(uri.fsPath) }));
    }
  }
}

/** The title-bar commands and the listeners that keep an open diff true to the disk. */
export function registerApprovals(documents: DiffDocuments): vscode.Disposable[] {
  const answer = async (decision: "accept" | "decline", uri: unknown): Promise<void> => {
    const shown = documents.shown(uri, decision === "decline");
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
