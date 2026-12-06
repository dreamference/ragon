/**
 * Approval coordinator, dirty-buffer guard, `"Review changes"`, `"Undo turn's changes"` (N4), and
 * command registration entry point (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §5).
 *
 * - `item/fileChange/requestApproval` can be answered (`accept`, `acceptForSession`, `decline`,
 *   `cancel`) from either the panel or the diff view's title bar; the first answer wins and closes
 *   the other surface.
 * - `item/commandExecution/requestApproval` is handled in the panel only.
 * - Dirty-buffer guard: disables Accept (`"Save or revert <file> first"`) while any target file has
 *   unsaved editor edits, and surfaces a warning with `"Compare"` (dirty buffer vs disk) when an
 *   unapproved workspace-write `fileChange` lands on a dirty file.
 */

import * as path from "node:path";
import * as vscode from "vscode";
import {
  ACCEPT_DIFF_COMMAND,
  BEFORE_SCHEME,
  DECLINE_DIFF_COMMAND,
  DiffManager,
  moveTargetOf,
  PROPOSED_SCHEME,
  REVIEW_CHANGES_COMMAND,
  UNDO_TURN_COMMAND,
  type DiffManagerOptions,
  type FileChangeRecord,
  type FileUpdateChange,
  type PatchApplyStatus,
  type PatchChangeKind,
  type UndoTurnResult,
} from "./diff";
import { STRINGS } from "./strings";

export type RequestId = string | number;

export type FileChangeDecision = "accept" | "acceptForSession" | "decline" | "cancel";

export type CommandApprovalDecision =
  | "accept"
  | "acceptForSession"
  | "decline"
  | "cancel"
  | { acceptWithExecpolicyAmendment: { execpolicyAmendment: string[] } }
  | { applyNetworkPolicyAmendment: { networkPolicyAmendment: { host: string; action: "allow" | "deny" } } };

export type ApprovalSource = "panel" | "diff";

export interface PendingFileApprovalView {
  kind: "fileChange";
  surface: "panelAndDiff";
  requestId: RequestId;
  threadId: string;
  turnId: string;
  itemId: string;
  reason: string | null;
  grantRoot: string | null;
  files: string[];
  acceptDisabled: boolean;
  dirtyFiles: string[];
  dirtyMessage: string | null;
}

export interface PendingCommandApprovalView {
  kind: "commandExecution";
  surface: "panel";
  requestId: RequestId;
  threadId: string;
  turnId: string;
  itemId: string;
  approvalId: string | null;
  command: string;
  cwd: string;
  reason: string | null;
  availableDecisions?: CommandApprovalDecision[];
}

export type PanelApprovalEvent =
  | { type: "approval/pending"; approval: PendingFileApprovalView | PendingCommandApprovalView }
  | { type: "approval/updated"; approval: PendingFileApprovalView }
  | {
      type: "approval/resolved";
      requestId: RequestId;
      threadId: string;
      itemId: string;
      decision: FileChangeDecision | CommandApprovalDecision | null;
      source: ApprovalSource | "server";
    }
  | {
      type: "diff/fallback";
      threadId: string;
      turnId: string;
      itemId: string;
      path: string;
      diff: string;
      reason: string;
    }
  | {
      type: "diff/dirtyWarning";
      threadId: string;
      turnId: string;
      itemId: string;
      files: string[];
      message: string;
    };

export interface ApprovalHost {
  /** Sends a JSON-RPC response frame `{ id, result }` to the `ragon app-server` child. */
  sendResponse(response: { id: RequestId; result: { decision: FileChangeDecision | CommandApprovalDecision } }): void | Promise<void>;
  /** Sends a JSON-RPC request (such as `review/start` or `thread/revert`) to the child. */
  requestServer(method: string, params: Record<string, unknown>): Promise<unknown>;
  /** Notifies the webview panel of approval state transitions, fallbacks, and dirty warnings. */
  notifyPanel?(event: PanelApprovalEvent): void;
  /** Currently selected thread in the panel, used when commands run without an explicit thread id. */
  activeThreadId?(): string | null;
}

export type AnswerApprovalResult =
  | {
      won: true;
      requestId: RequestId;
      decision: FileChangeDecision | CommandApprovalDecision;
      source: ApprovalSource;
    }
  | {
      won: false;
      reason: "alreadyResolved" | "invalidDecision" | "ambiguousApproval";
    }
  | {
      won: false;
      reason: "dirtyBuffer";
      dirtyFiles: string[];
      message: string;
    };

interface PendingFileApprovalEntry {
  key: string;
  requestId: RequestId;
  threadId: string;
  turnId: string;
  itemId: string;
  reason: string | null;
  grantRoot: string | null;
}

interface PendingCommandApprovalEntry {
  key: string;
  requestId: RequestId;
  threadId: string;
  turnId: string;
  itemId: string;
  approvalId: string | null;
  command: string;
  cwd: string;
  reason: string | null;
  availableDecisions?: CommandApprovalDecision[];
}

const FILE_DECISIONS: ReadonlySet<string> = new Set(["accept", "acceptForSession", "decline", "cancel"]);

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const asString = (value: unknown): string | null => (typeof value === "string" ? value : null);

function requestKey(id: RequestId): string {
  return JSON.stringify(id);
}

function itemKey(threadId: string, itemId: string): string {
  return `${JSON.stringify(threadId)}:${JSON.stringify(itemId)}`;
}

export function isFileChangeDecision(value: unknown): value is FileChangeDecision {
  return typeof value === "string" && FILE_DECISIONS.has(value);
}

export function isCommandApprovalDecision(value: unknown): value is CommandApprovalDecision {
  if (typeof value === "string") {
    return FILE_DECISIONS.has(value);
  }
  if (!isObject(value)) return false;
  if ("acceptWithExecpolicyAmendment" in value && Object.keys(value).length === 1) {
    const inner = value.acceptWithExecpolicyAmendment;
    return (
      isObject(inner) &&
      Array.isArray(inner.execpolicyAmendment) &&
      inner.execpolicyAmendment.every((part) => typeof part === "string")
    );
  }
  if ("applyNetworkPolicyAmendment" in value && Object.keys(value).length === 1) {
    const inner = value.applyNetworkPolicyAmendment;
    if (!isObject(inner) || !isObject(inner.networkPolicyAmendment)) return false;
    const net = inner.networkPolicyAmendment;
    return typeof net.host === "string" && (net.action === "allow" || net.action === "deny");
  }
  return false;
}

function parsePatchChangeKind(raw: unknown): PatchChangeKind | null {
  if (!isObject(raw) || typeof raw.type !== "string") return null;
  if (raw.type === "add") return { type: "add" };
  if (raw.type === "delete") return { type: "delete" };
  if (raw.type === "update") {
    return {
      type: "update",
      movePath: asString(raw.movePath) ?? asString(raw.move_path),
    };
  }
  return null;
}

function parseFileChanges(raw: unknown): FileUpdateChange[] {
  if (!Array.isArray(raw)) return [];
  const parsed: FileUpdateChange[] = [];
  for (const entry of raw) {
    if (!isObject(entry) || typeof entry.path !== "string" || typeof entry.diff !== "string") continue;
    const kind = parsePatchChangeKind(entry.kind);
    if (!kind) continue;
    parsed.push({ path: entry.path, kind, diff: entry.diff });
  }
  return parsed;
}

function parseStatus(raw: unknown): PatchApplyStatus {
  if (raw === "completed" || raw === "failed" || raw === "declined" || raw === "inProgress") {
    return raw;
  }
  return "inProgress";
}

/**
 * Coordinates file-change and command-execution approvals across the panel and native diff views,
 * enforces the dirty-buffer guard, and drives `"Review changes"` and N4 `"Undo turn's changes"`.
 */
export class ApprovalCoordinator {
  private readonly pendingFiles = new Map<string, PendingFileApprovalEntry>();
  private readonly pendingCommands = new Map<string, PendingCommandApprovalEntry>();
  private readonly approvedFileItems = new Set<string>();
  private readonly knownCommands = new Map<string, { command: string; cwd: string }>();

  constructor(
    private readonly host: ApprovalHost,
    readonly diff: DiffManager,
  ) {}

  pendingFileApprovals(): PendingFileApprovalView[] {
    return [...this.pendingFiles.values()].map((entry) => this.buildFileApprovalView(entry));
  }

  pendingCommandApprovals(): PendingCommandApprovalView[] {
    return [...this.pendingCommands.values()].map((entry) => this.buildCommandApprovalView(entry));
  }

  /** Processes a server notification or request frame after policy filtering. */
  async handleServerMessage(message: Record<string, unknown>): Promise<void> {
    const method = asString(message.method);
    const validId =
      typeof message.id === "string" || (typeof message.id === "number" && Number.isFinite(message.id));
    const hasId = validId && method !== null;
    const params = isObject(message.params) ? message.params : {};

    if (method === null) {
      if (isObject(message.result) && isObject(message.result.thread)) {
        this.ingestThreadObject(message.result.thread);
      }
      return;
    }

    if (hasId) {
      const reqId = message.id as RequestId;
      if (method === "item/fileChange/requestApproval") {
        await this.onFileChangeRequestApproval(reqId, params);
      } else if (method === "item/commandExecution/requestApproval") {
        this.onCommandRequestApproval(reqId, params);
      }
      return;
    }

    switch (method) {
      case "thread/started": {
        if (isObject(params.thread)) {
          this.ingestThreadObject(params.thread);
        }
        break;
      }
      case "item/started": {
        const started = this.onItemLifecycle(params, "started");
        if (started) {
          await this.refreshDirtyStateForThreadItem(started.threadId, started.id);
        }
        break;
      }
      case "item/fileChange/patchUpdated": {
        const threadId = asString(params.threadId);
        const turnId = asString(params.turnId);
        const itemId = asString(params.itemId);
        if (threadId && turnId && itemId) {
          this.diff.applyPatchUpdated({
            threadId,
            turnId,
            itemId,
            changes: parseFileChanges(params.changes),
          });
          await this.refreshDirtyStateForThreadItem(threadId, itemId);
        }
        break;
      }
      case "item/completed": {
        await this.onItemCompleted(params);
        break;
      }
      case "serverRequest/resolved": {
        const resolvedId = params.requestId;
        if (
          typeof resolvedId === "string" ||
          (typeof resolvedId === "number" && Number.isFinite(resolvedId))
        ) {
          await this.onServerRequestResolved(resolvedId);
        }
        break;
      }
    }
  }

  /** Re-evaluates dirty-buffer state whenever editor buffers become dirty, save, or close. */
  async handleDocumentStateChanged(savedFsPath?: string): Promise<void> {
    if (savedFsPath) {
      this.diff.refreshProposedForSavedFile(savedFsPath);
    }
    await this.syncContextKeys();
    for (const entry of this.pendingFiles.values()) {
      this.host.notifyPanel?.({
        type: "approval/updated",
        approval: this.buildFileApprovalView(entry),
      });
    }
  }

  /**
   * Answers a pending `item/fileChange/requestApproval` from either the panel or the diff title bar.
   * Synchronous removal before sending guarantees the first answer wins and closes the other surface.
   */
  async answerFileChange(
    requestId: RequestId,
    decision: FileChangeDecision,
    source: ApprovalSource,
  ): Promise<AnswerApprovalResult> {
    if (!isFileChangeDecision(decision)) {
      return { won: false, reason: "invalidDecision" };
    }
    const key = requestKey(requestId);
    const entry = this.pendingFiles.get(key);
    if (!entry) {
      return { won: false, reason: "alreadyResolved" };
    }

    if (decision === "accept" || decision === "acceptForSession") {
      const dirty = this.dirtyFilesForItem(entry.threadId, entry.itemId);
      if (dirty.length > 0) {
        const message = STRINGS.saveOrRevertFirst(dirty[0].displayPath);
        await this.syncContextKeys();
        this.host.notifyPanel?.({
          type: "approval/updated",
          approval: this.buildFileApprovalView(entry),
        });
        if (source === "diff") {
          await vscode.window.showWarningMessage(message);
        }
        return {
          won: false,
          reason: "dirtyBuffer",
          dirtyFiles: dirty.map((d) => d.displayPath),
          message,
        };
      }
    }

    // Atomic claim: pop synchronously so any racing answer sees `alreadyResolved`.
    this.pendingFiles.delete(key);
    if (decision === "accept" || decision === "acceptForSession") {
      this.approvedFileItems.add(itemKey(entry.threadId, entry.itemId));
    }

    await this.syncContextKeys();
    await this.host.sendResponse({ id: entry.requestId, result: { decision } });
    await this.diff.closeApprovalDiffTabs(entry.threadId, entry.itemId);
    this.host.notifyPanel?.({
      type: "approval/resolved",
      requestId: entry.requestId,
      threadId: entry.threadId,
      itemId: entry.itemId,
      decision,
      source,
    });

    return { won: true, requestId: entry.requestId, decision, source };
  }

  /** Answers a pending `item/commandExecution/requestApproval` from the panel (never from diff view). */
  async answerCommandExecution(
    requestId: RequestId,
    decision: CommandApprovalDecision,
  ): Promise<AnswerApprovalResult> {
    if (!isCommandApprovalDecision(decision)) {
      return { won: false, reason: "invalidDecision" };
    }
    const key = requestKey(requestId);
    const entry = this.pendingCommands.get(key);
    if (!entry) {
      return { won: false, reason: "alreadyResolved" };
    }

    this.pendingCommands.delete(key);
    await this.host.sendResponse({ id: entry.requestId, result: { decision } });
    this.host.notifyPanel?.({
      type: "approval/resolved",
      requestId: entry.requestId,
      threadId: entry.threadId,
      itemId: entry.itemId,
      decision,
      source: "panel",
    });

    return { won: true, requestId: entry.requestId, decision, source: "panel" };
  }

  /** Opens a single-file diff via `DiffManager` and refreshes diff context keys. */
  async openFileDiff(threadId: string, itemId: string, rawPath?: string) {
    const result = await this.diff.openFileDiff(threadId, itemId, rawPath);
    await this.syncContextKeys();
    return result;
  }

  /** Opens a multi-file turn diff via `DiffManager` and refreshes diff context keys. */
  async openTurnDiff(threadId: string, turnId: string) {
    const result = await this.diff.openTurnDiff(threadId, turnId);
    await this.syncContextKeys();
    return result;
  }

  /** Editor title-bar **Accept** command handler. */
  async acceptFromDiff(uri?: vscode.Uri): Promise<AnswerApprovalResult> {
    const resolved = this.resolveDiffApprovalTarget(uri);
    if (!resolved.ok) return { won: false, reason: resolved.reason };
    return await this.answerFileChange(resolved.entry.requestId, "accept", "diff");
  }

  /** Editor title-bar **Decline** command handler. */
  async declineFromDiff(uri?: vscode.Uri): Promise<AnswerApprovalResult> {
    const resolved = this.resolveDiffApprovalTarget(uri);
    if (!resolved.ok) return { won: false, reason: resolved.reason };
    return await this.answerFileChange(resolved.entry.requestId, "decline", "diff");
  }

  /** `"Review changes"`: sends `review/start` with target `uncommittedChanges` (§5). */
  async reviewChanges(threadId?: string): Promise<unknown> {
    const targetThread = threadId ?? this.host.activeThreadId?.() ?? null;
    if (!targetThread) {
      await vscode.window.showWarningMessage(STRINGS.noActiveThread);
      return null;
    }
    return await this.host.requestServer("review/start", {
      threadId: targetThread,
      target: { type: "uncommittedChanges" },
    });
  }

  /** `"Undo turn's changes"` (N4): reverse-applies turn file changes via one `WorkspaceEdit`. */
  async undoTurnChanges(threadId?: string, turnId?: string): Promise<UndoTurnResult | null> {
    const targetThread = threadId ?? this.host.activeThreadId?.() ?? null;
    if (!targetThread) {
      await vscode.window.showWarningMessage(STRINGS.noActiveThread);
      return null;
    }
    const targetTurn = turnId ?? this.diff.lastCompletedTurnWithChanges(targetThread);
    if (!targetTurn) {
      await vscode.window.showWarningMessage(STRINGS.noTurnToUndo);
      return null;
    }
    return await this.diff.undoTurnChanges(targetThread, targetTurn);
  }

  /** Separate `"Rewind thread"` action (`thread/revert`), cutting thread history without touching local files. */
  async rewindThread(threadId: string, beforeTurnId: string): Promise<unknown> {
    return await this.host.requestServer("thread/revert", {
      threadId,
      beforeTurnId,
    });
  }

  /** Resets in-flight approvals when the `ragon app-server` child exits or restarts. */
  async reset(): Promise<void> {
    this.pendingFiles.clear();
    this.pendingCommands.clear();
    this.approvedFileItems.clear();
    this.knownCommands.clear();
    await this.syncContextKeys();
  }

  dispose(): void {
    this.pendingFiles.clear();
    this.pendingCommands.clear();
    this.approvedFileItems.clear();
    this.knownCommands.clear();
  }

  private ingestThreadObject(thread: Record<string, unknown>): void {
    const threadId = asString(thread.id);
    const cwd = asString(thread.cwd);
    if (!threadId) return;
    if (cwd) this.diff.setThreadCwd(threadId, cwd);
    if (!Array.isArray(thread.turns)) return;
    for (const turn of thread.turns) {
      if (!isObject(turn) || typeof turn.id !== "string" || !Array.isArray(turn.items)) continue;
      for (const item of turn.items) {
        if (!isObject(item) || item.type !== "fileChange" || typeof item.id !== "string") continue;
        this.diff.upsertItem({
          id: item.id,
          threadId,
          turnId: turn.id,
          cwd,
          status: parseStatus(item.status),
          changes: parseFileChanges(item.changes),
        });
      }
    }
  }

  private onItemLifecycle(params: Record<string, unknown>, stage: "started" | "completed"): FileChangeRecord | null {
    const threadId = asString(params.threadId);
    const turnId = asString(params.turnId);
    const item = isObject(params.item) ? params.item : null;
    if (!threadId || !turnId || !item || typeof item.id !== "string") return null;

    if (item.type === "commandExecution") {
      const command = asString(item.command) ?? "";
      const cwd = asString(item.cwd) ?? this.diff.threadCwd(threadId) ?? "";
      this.knownCommands.set(itemKey(threadId, item.id), { command, cwd });
      return null;
    }

    if (item.type === "fileChange") {
      const record: FileChangeRecord = {
        id: item.id,
        threadId,
        turnId,
        cwd: this.diff.threadCwd(threadId),
        status: stage === "started" ? "inProgress" : parseStatus(item.status),
        changes: parseFileChanges(item.changes),
      };
      this.diff.upsertItem(record);
      return record;
    }

    return null;
  }

  private async onFileChangeRequestApproval(reqId: RequestId, params: Record<string, unknown>): Promise<void> {
    const threadId = asString(params.threadId);
    const turnId = asString(params.turnId);
    const itemId = asString(params.itemId);
    if (!threadId || !turnId || !itemId) return;

    const entry: PendingFileApprovalEntry = {
      key: requestKey(reqId),
      requestId: reqId,
      threadId,
      turnId,
      itemId,
      reason: asString(params.reason),
      grantRoot: asString(params.grantRoot),
    };
    this.pendingFiles.set(entry.key, entry);
    await this.syncContextKeys();
    this.host.notifyPanel?.({
      type: "approval/pending",
      approval: this.buildFileApprovalView(entry),
    });
  }

  private onCommandRequestApproval(reqId: RequestId, params: Record<string, unknown>): void {
    const threadId = asString(params.threadId);
    const turnId = asString(params.turnId) ?? "";
    const itemId = asString(params.itemId);
    if (!threadId || !itemId) return;

    const known = this.knownCommands.get(itemKey(threadId, itemId));
    const available = Array.isArray(params.availableDecisions)
      ? params.availableDecisions.filter(isCommandApprovalDecision)
      : undefined;

    const entry: PendingCommandApprovalEntry = {
      key: requestKey(reqId),
      requestId: reqId,
      threadId,
      turnId,
      itemId,
      approvalId: asString(params.approvalId),
      command: asString(params.command) ?? known?.command ?? "",
      cwd: asString(params.cwd) ?? known?.cwd ?? this.diff.threadCwd(threadId) ?? "",
      reason: asString(params.reason),
      availableDecisions: available,
    };
    this.pendingCommands.set(entry.key, entry);
    this.host.notifyPanel?.({
      type: "approval/pending",
      approval: this.buildCommandApprovalView(entry),
    });
  }

  private async onServerRequestResolved(reqId: RequestId): Promise<void> {
    const key = requestKey(reqId);
    const fileEntry = this.pendingFiles.get(key);
    if (fileEntry) {
      this.pendingFiles.delete(key);
      await this.syncContextKeys();
      await this.diff.closeApprovalDiffTabs(fileEntry.threadId, fileEntry.itemId);
      this.host.notifyPanel?.({
        type: "approval/resolved",
        requestId: fileEntry.requestId,
        threadId: fileEntry.threadId,
        itemId: fileEntry.itemId,
        decision: null,
        source: "server",
      });
      return;
    }

    const cmdEntry = this.pendingCommands.get(key);
    if (cmdEntry) {
      this.pendingCommands.delete(key);
      this.host.notifyPanel?.({
        type: "approval/resolved",
        requestId: cmdEntry.requestId,
        threadId: cmdEntry.threadId,
        itemId: cmdEntry.itemId,
        decision: null,
        source: "server",
      });
    }
  }

  private async onItemCompleted(params: Record<string, unknown>): Promise<void> {
    const record = this.onItemLifecycle(params, "completed");
    if (!record) return;

    await this.diff.closeApprovalDiffTabs(record.threadId, record.id);

    const iKey = itemKey(record.threadId, record.id);
    const wasApproved = this.approvedFileItems.delete(iKey);
    if (record.status !== "completed" || wasApproved) {
      return;
    }

    // Unapproved workspace-write fileChange landed directly: check if any target buffer is dirty.
    const dirtyTargets = this.dirtyFilesForItem(record.threadId, record.id);
    if (dirtyTargets.length === 0) return;

    const names = dirtyTargets.map((entry) => entry.displayPath);
    const message = STRINGS.dirtyBufferChangedOnDisk(names);
    this.host.notifyPanel?.({
      type: "diff/dirtyWarning",
      threadId: record.threadId,
      turnId: record.turnId,
      itemId: record.id,
      files: names,
      message,
    });

    const choice = await vscode.window.showWarningMessage(message, STRINGS.compareAction);
    if (choice === STRINGS.compareAction) {
      await this.diff.openDirtyVsDiskDiff(dirtyTargets);
    }
  }

  private async refreshDirtyStateForThreadItem(threadId: string, itemId: string): Promise<void> {
    await this.syncContextKeys();
    for (const entry of this.pendingFiles.values()) {
      if (entry.threadId === threadId && entry.itemId === itemId) {
        this.host.notifyPanel?.({
          type: "approval/updated",
          approval: this.buildFileApprovalView(entry),
        });
      }
    }
  }

  private dirtyFilesForItem(
    threadId: string,
    itemId: string,
  ): { docUri: vscode.Uri; fsPath: string; displayPath: string }[] {
    const openDirtyByPath = new Map<string, vscode.Uri>();
    for (const doc of vscode.workspace.textDocuments) {
      if (doc.isDirty && doc.uri.scheme === "file") {
        const resolvedDoc = path.resolve(doc.uri.fsPath);
        openDirtyByPath.set(resolvedDoc, doc.uri);
        const realDoc = this.diff.realPathOf(resolvedDoc);
        if (realDoc) openDirtyByPath.set(realDoc, doc.uri);
      }
    }
    if (openDirtyByPath.size === 0) return [];

    const item = this.diff.getItem(threadId, itemId);
    if (!item) {
      // Fail closed when target files are not yet known (`item/started` has not arrived) and any editor buffer is dirty.
      const firstDoc = vscode.workspace.textDocuments.find((doc) => doc.isDirty && doc.uri.scheme === "file");
      if (!firstDoc) return [];
      const fsPath = path.resolve(firstDoc.uri.fsPath);
      const resolved = this.diff.resolveFile(fsPath, threadId);
      return [
        {
          docUri: firstDoc.uri,
          fsPath,
          displayPath: resolved ? resolved.displayPath : path.basename(fsPath),
        },
      ];
    }

    const found: { docUri: vscode.Uri; fsPath: string; displayPath: string }[] = [];
    const seen = new Set<string>();
    const fallbackBase =
      item.cwd ?? this.diff.threadCwd(threadId) ?? this.diff.workspaceRoots()[0] ?? null;

    for (const change of item.changes) {
      for (const rawTarget of [change.path, moveTargetOf(change.kind)]) {
        if (!rawTarget || rawTarget.includes("\0")) continue;
        const resolved = this.diff.resolveFile(rawTarget, threadId, item.cwd);
        const fsPath = resolved
          ? resolved.fsPath
          : path.isAbsolute(rawTarget)
            ? path.resolve(rawTarget)
            : fallbackBase && path.isAbsolute(fallbackBase)
              ? path.resolve(fallbackBase, rawTarget)
              : null;
        if (!fsPath) continue;
        const realCandidate = this.diff.realPathOf(fsPath);
        const docUri =
          openDirtyByPath.get(fsPath) ?? (realCandidate ? openDirtyByPath.get(realCandidate) : undefined);
        const dedupeKey = path.resolve(docUri?.fsPath ?? fsPath);
        if (docUri && !seen.has(dedupeKey)) {
          seen.add(dedupeKey);
          found.push({
            docUri,
            fsPath: dedupeKey,
            displayPath: resolved ? resolved.displayPath : path.basename(fsPath),
          });
        }
      }
    }
    return found;
  }

  private buildFileApprovalView(entry: PendingFileApprovalEntry): PendingFileApprovalView {
    const item = this.diff.getItem(entry.threadId, entry.itemId);
    const files = (item?.changes ?? []).map((change) => {
      const resolved = this.diff.resolveFile(change.path, entry.threadId, item?.cwd);
      return resolved ? resolved.displayPath : change.path;
    });
    const dirty = this.dirtyFilesForItem(entry.threadId, entry.itemId);
    const dirtyNames = dirty.map((d) => d.displayPath);
    return {
      kind: "fileChange",
      surface: "panelAndDiff",
      requestId: entry.requestId,
      threadId: entry.threadId,
      turnId: entry.turnId,
      itemId: entry.itemId,
      reason: entry.reason,
      grantRoot: entry.grantRoot,
      files,
      acceptDisabled: dirtyNames.length > 0,
      dirtyFiles: dirtyNames,
      dirtyMessage: dirtyNames.length > 0 ? STRINGS.saveOrRevertFirst(dirtyNames[0]) : null,
    };
  }

  private buildCommandApprovalView(entry: PendingCommandApprovalEntry): PendingCommandApprovalView {
    return {
      kind: "commandExecution",
      surface: "panel",
      requestId: entry.requestId,
      threadId: entry.threadId,
      turnId: entry.turnId,
      itemId: entry.itemId,
      approvalId: entry.approvalId,
      command: entry.command,
      cwd: entry.cwd,
      reason: entry.reason,
      availableDecisions: entry.availableDecisions,
    };
  }

  private resolveDiffApprovalTarget(
    uri?: vscode.Uri,
  ):
    | { ok: true; entry: PendingFileApprovalEntry }
    | { ok: false; reason: "alreadyResolved" | "ambiguousApproval" } {
    if (this.pendingFiles.size === 0) {
      return { ok: false, reason: "alreadyResolved" };
    }

    const findByProposal = (candidate: vscode.Uri | undefined): PendingFileApprovalEntry | null => {
      if (!candidate || candidate.scheme !== PROPOSED_SCHEME) return null;
      const proposal = this.diff.resolveProposalFromUri(candidate);
      if (!proposal) return null;
      for (const entry of this.pendingFiles.values()) {
        if (entry.threadId === proposal.threadId && entry.itemId === proposal.itemId) {
          return entry;
        }
      }
      return null;
    };

    if (uri && uri.scheme === PROPOSED_SCHEME) {
      const exact = findByProposal(uri);
      return exact ? { ok: true, entry: exact } : { ok: false, reason: "alreadyResolved" };
    }

    const activeGroup = vscode.window.tabGroups.activeTabGroup ?? vscode.window.tabGroups.all[0];
    const activeTab = activeGroup?.activeTab ?? activeGroup?.tabs.at(-1);
    const activeInput = activeTab?.input as
      | { uri?: vscode.Uri; modified?: vscode.Uri; textDiffs?: { modified?: vscode.Uri }[] }
      | undefined;
    if (activeInput) {
      const candidates: (PendingFileApprovalEntry | null)[] = [
        findByProposal(activeInput.modified),
        findByProposal(activeInput.uri),
        ...(Array.isArray(activeInput.textDiffs) ? activeInput.textDiffs.map((d) => findByProposal(d.modified)) : []),
      ];
      const matched = candidates.filter((entry): entry is PendingFileApprovalEntry => entry !== null);
      const uniqueKeys = new Set(matched.map((entry) => entry.key));
      if (uniqueKeys.size > 1) {
        return { ok: false, reason: "ambiguousApproval" };
      }
      if (matched.length > 0) {
        return { ok: true, entry: matched[0] };
      }
    }

    if (this.pendingFiles.size === 1) {
      return { ok: true, entry: [...this.pendingFiles.values()][0] };
    }
    return { ok: false, reason: "ambiguousApproval" };
  }

  private async syncContextKeys(): Promise<void> {
    const hasPending = this.pendingFiles.size > 0;
    let anyDirty = false;
    for (const entry of this.pendingFiles.values()) {
      if (this.dirtyFilesForItem(entry.threadId, entry.itemId).length > 0) {
        anyDirty = true;
        break;
      }
    }
    const diffActive = hasPending && this.diff.hasOpenApprovalDiffTabs();
    await vscode.commands.executeCommand("setContext", "ragon.approvalPending", hasPending);
    await vscode.commands.executeCommand("setContext", "ragon.approvalDirtyBlocked", hasPending && anyDirty);
    await vscode.commands.executeCommand("setContext", "ragon.diffActive", diffActive);
  }
}

/**
 * Modular registration entry point for `extension.ts` (row I12): registers virtual document
 * providers (`ragon-proposed:`, `ragon-before:`), diff title-bar Accept/Decline commands,
 * `"Review changes"`, `"Undo turn's changes"` (N4), and dirty-buffer listeners.
 */
export function registerDiffAndApprovals(
  context: Pick<vscode.ExtensionContext, "subscriptions">,
  host: ApprovalHost,
  diffOptions: DiffManagerOptions = {},
): { diff: DiffManager; approvals: ApprovalCoordinator } {
  const diff = new DiffManager({
    ...diffOptions,
    onFallbackToDiffText: (info) => {
      diffOptions.onFallbackToDiffText?.(info);
      host.notifyPanel?.({ type: "diff/fallback", ...info });
    },
  });
  const approvals = new ApprovalCoordinator(host, diff);

  context.subscriptions.push(
    vscode.workspace.registerTextDocumentContentProvider(PROPOSED_SCHEME, diff.proposedProvider),
    vscode.workspace.registerTextDocumentContentProvider(BEFORE_SCHEME, diff.beforeProvider),
    vscode.commands.registerCommand(ACCEPT_DIFF_COMMAND, (uri?: vscode.Uri) => approvals.acceptFromDiff(uri)),
    vscode.commands.registerCommand(DECLINE_DIFF_COMMAND, (uri?: vscode.Uri) => approvals.declineFromDiff(uri)),
    vscode.commands.registerCommand(REVIEW_CHANGES_COMMAND, (threadId?: string) => approvals.reviewChanges(threadId)),
    vscode.commands.registerCommand(
      UNDO_TURN_COMMAND,
      (threadId?: string, turnId?: string) => approvals.undoTurnChanges(threadId, turnId),
    ),
    vscode.workspace.onDidChangeTextDocument(() => {
      void approvals.handleDocumentStateChanged();
    }),
    vscode.workspace.onDidSaveTextDocument((doc) => {
      void approvals.handleDocumentStateChanged(doc.uri.scheme === "file" ? doc.uri.fsPath : undefined);
    }),
    vscode.workspace.onDidCloseTextDocument(() => {
      void approvals.handleDocumentStateChanged();
    }),
    {
      dispose() {
        approvals.dispose();
        diff.dispose();
      },
    },
  );

  return { diff, approvals };
}
