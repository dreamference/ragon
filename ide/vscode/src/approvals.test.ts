import { readFileSync } from "node:fs";
import { beforeEach, describe, expect, test } from "vitest";
import {
  fireDidChangeTextDocument,
  fireDidSaveTextDocument,
  registered,
  reset,
  TabInputTextDiff,
  Uri,
  type Disposable,
  type FakeTextDocument,
} from "../test/mocks/vscode";
import {
  ApprovalCoordinator,
  registerDiffAndApprovals,
  type ApprovalHost,
  type PanelApprovalEvent,
  type RequestId,
} from "./approvals";
import {
  ACCEPT_DIFF_COMMAND,
  DECLINE_DIFF_COMMAND,
  PROPOSED_SCHEME,
  REVIEW_CHANGES_COMMAND,
  UNDO_TURN_COMMAND,
  type FileSystemReader,
} from "./diff";
import { STRINGS } from "./strings";

const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));

class MemoryFs implements FileSystemReader {
  readonly files = new Map<string, string>();
  readonly symlinks = new Map<string, string>();

  constructor(initial: Record<string, string> = {}) {
    for (const [k, v] of Object.entries(initial)) {
      this.files.set(k, v);
    }
  }

  readText(filePath: string): string | null {
    const real = this.realpath(filePath);
    return real ? (this.files.get(real) ?? null) : null;
  }

  realpath(filePath: string): string | null {
    const target = this.symlinks.get(filePath);
    if (target) return target;
    if (filePath === "/workspace" || this.files.has(filePath)) return filePath;
    for (const key of this.files.keys()) {
      if (key.startsWith(`${filePath}/`)) return filePath;
    }
    return null;
  }

  isSymlink(filePath: string): boolean {
    return this.symlinks.has(filePath);
  }
}

function createHarness(initialFiles: Record<string, string> = { "/workspace/src/main.ts": "const v = 1;\n" }) {
  const memFs = new MemoryFs(initialFiles);
  const sentResponses: { id: RequestId; result: { decision: unknown } }[] = [];
  const serverRequests: { method: string; params: Record<string, unknown> }[] = [];
  const panelEvents: PanelApprovalEvent[] = [];
  const subscriptions: Disposable[] = [];
  let activeThread: string | null = "t1";

  const host: ApprovalHost = {
    sendResponse(response) {
      sentResponses.push(response);
    },
    async requestServer(method, params) {
      serverRequests.push({ method, params });
      return { reviewThreadId: params.threadId };
    },
    notifyPanel(event) {
      panelEvents.push(event);
    },
    activeThreadId() {
      return activeThread;
    },
  };

  const { diff, approvals } = registerDiffAndApprovals(
    { subscriptions },
    host,
    { fs: memFs, workspaceRoots: () => ["/workspace"] },
  );

  return {
    memFs,
    sentResponses,
    serverRequests,
    panelEvents,
    subscriptions,
    diff,
    approvals,
    setActiveThread(id: string | null) {
      activeThread = id;
    },
  };
}

beforeEach(() => {
  reset();
  registered.workspaceFolders.push({ uri: Uri.file("/workspace"), name: "workspace", index: 0 });
});

describe("manifest contributions and registration entry point", () => {
  test("declares diff Accept/Decline, Review changes, and Undo turn's changes commands and menus", () => {
    const byId = new Map<string, Record<string, unknown>>(
      manifest.contributes.commands.map((cmd: { command: string }) => [cmd.command, cmd]),
    );
    expect(byId.get(ACCEPT_DIFF_COMMAND)).toMatchObject({
      title: STRINGS.acceptDiffTitle,
      shortTitle: STRINGS.acceptDiffShortTitle,
      enablement: "!ragon.approvalDirtyBlocked",
    });
    expect(byId.get(DECLINE_DIFF_COMMAND)).toMatchObject({
      title: STRINGS.declineDiffTitle,
      shortTitle: STRINGS.declineDiffShortTitle,
    });
    expect(byId.get(REVIEW_CHANGES_COMMAND)).toMatchObject({ title: STRINGS.reviewChangesTitle });
    expect(byId.get(UNDO_TURN_COMMAND)).toMatchObject({ title: STRINGS.undoTurnChangesTitle });

    const titleMenu = manifest.contributes.menus["editor/title"] as { command: string; when: string }[];
    expect(titleMenu.map((m) => m.command)).toEqual([ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND]);
    for (const item of titleMenu) {
      expect(item.when).toContain("ragon.approvalPending");
      expect(item.when).toContain(PROPOSED_SCHEME);
    }

    const h = createHarness();
    expect(registered.contentProviders.has("ragon-proposed")).toBe(true);
    expect(registered.contentProviders.has("ragon-before")).toBe(true);
    expect([...registered.commands.keys()]).toEqual([
      ACCEPT_DIFF_COMMAND,
      DECLINE_DIFF_COMMAND,
      REVIEW_CHANGES_COMMAND,
      UNDO_TURN_COMMAND,
    ]);
    for (const sub of h.subscriptions) sub.dispose();
  });
});

describe("T5 file-change approvals, first-answer-wins race, and command approvals", () => {
  test.each(["accept", "acceptForSession", "decline", "cancel"] as const)(
    "answers item/fileChange/requestApproval with %s from panel and closes open diff tab",
    async (decision) => {
      const h = createHarness();
      await h.approvals.handleServerMessage({
        method: "item/started",
        params: {
          threadId: "t1",
          turnId: "u1",
          item: {
            type: "fileChange",
            id: "f1",
            status: "inProgress",
            changes: [
              { path: "src/main.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const v = 1;\n+const v = 2;\n" },
            ],
          },
        },
      });
      await h.approvals.handleServerMessage({
        id: 0,
        method: "item/fileChange/requestApproval",
        params: { threadId: "t1", turnId: "u1", itemId: "f1", startedAtMs: 100, reason: "outside sandbox" },
      });

      const opened = await h.approvals.openFileDiff("t1", "f1");
      expect(opened.opened).toBe(true);
      expect(registered.contextKeys.get("ragon.approvalPending")).toBe(true);
      expect(registered.contextKeys.get("ragon.diffActive")).toBe(true);
      expect(registered.tabGroups[0].tabs).toHaveLength(1);

      const res = await h.approvals.answerFileChange(0, decision, "panel");
      expect(res).toEqual({ won: true, requestId: 0, decision, source: "panel" });
      expect(h.sentResponses).toEqual([{ id: 0, result: { decision } }]);
      // Diff tab closed and context cleared
      expect(registered.tabGroups[0].tabs).toHaveLength(0);
      expect(registered.contextKeys.get("ragon.approvalPending")).toBe(false);
      expect(registered.contextKeys.get("ragon.diffActive")).toBe(false);
    },
  );

  test("races panel vs diff title-bar Accept/Decline so first answer wins and closes the other surface", async () => {
    const h = createHarness();
    await h.approvals.handleServerMessage({
      method: "item/started",
      params: {
        threadId: "t1",
        turnId: "u1",
        item: {
          type: "fileChange",
          id: "f-race",
          status: "inProgress",
          changes: [
            { path: "src/main.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const v = 1;\n+const v = 2;\n" },
          ],
        },
      },
    });
    await h.approvals.handleServerMessage({
      id: "req-race-1",
      method: "item/fileChange/requestApproval",
      params: { threadId: "t1", turnId: "u1", itemId: "f-race", startedAtMs: 200 },
    });

    const opened = await h.approvals.openFileDiff("t1", "f-race");
    expect(opened.opened).toBe(true);
    if (!opened.opened) return;

    // Concurrent race: diff title-bar Decline fires first, panel Accept fires immediately after
    const [fromDiff, fromPanel] = await Promise.all([
      registered.commands.get(DECLINE_DIFF_COMMAND)!(opened.rightUri),
      h.approvals.answerFileChange("req-race-1", "accept", "panel"),
    ]);

    expect(fromDiff).toEqual({ won: true, requestId: "req-race-1", decision: "decline", source: "diff" });
    expect(fromPanel).toEqual({ won: false, reason: "alreadyResolved" });
    expect(h.sentResponses).toEqual([{ id: "req-race-1", result: { decision: "decline" } }]);
    expect(h.panelEvents).toContainEqual({
      type: "approval/resolved",
      requestId: "req-race-1",
      threadId: "t1",
      itemId: "f-race",
      decision: "decline",
      source: "diff",
    });
    expect(registered.tabGroups[0].tabs).toHaveLength(0);

    // Server-side resolution (`serverRequest/resolved`) also wins against late clicks
    await h.approvals.handleServerMessage({
      id: "req-race-2",
      method: "item/fileChange/requestApproval",
      params: { threadId: "t1", turnId: "u1", itemId: "f-race", startedAtMs: 210 },
    });
    await h.approvals.handleServerMessage({
      method: "serverRequest/resolved",
      params: { threadId: "t1", requestId: "req-race-2" },
    });
    const lateDiff = await registered.commands.get(ACCEPT_DIFF_COMMAND)!();
    expect(lateDiff).toEqual({ won: false, reason: "alreadyResolved" });
    expect(h.sentResponses).toHaveLength(1);
  });

  test("keeps multiple threads' pending approvals isolated by URI and refuses ambiguous URI-less diff Accept", async () => {
    const h = createHarness({
      "/workspace/src/a.ts": "a1\n",
      "/workspace/src/b.ts": "b1\n",
    });
    for (const [tid, iid, file, reqId] of [
      ["tA", "fA", "src/a.ts", 10],
      ["tB", "fB", "src/b.ts", 20],
    ] as const) {
      await h.approvals.handleServerMessage({
        method: "item/started",
        params: {
          threadId: tid,
          turnId: "u1",
          item: {
            type: "fileChange",
            id: iid,
            status: "inProgress",
            changes: [{ path: file, kind: { type: "update" }, diff: `@@ -1 +1 @@\n-${file[4]}1\n+${file[4]}2\n` }],
          },
        },
      });
      await h.approvals.handleServerMessage({
        id: reqId,
        method: "item/fileChange/requestApproval",
        params: { threadId: tid, turnId: "u1", itemId: iid, startedAtMs: 1 },
      });
    }

    // Without an open diff tab or URI, two pending approvals are ambiguous
    expect(await h.approvals.acceptFromDiff()).toEqual({ won: false, reason: "ambiguousApproval" });
    expect(h.sentResponses).toHaveLength(0);

    // With thread B's specific ragon-proposed: URI, only thread B is accepted
    const uriB = h.diff.proposedUriFor("tB", "fB", "src/b.ts")!;
    expect(await h.approvals.acceptFromDiff(uriB)).toEqual({
      won: true,
      requestId: 20,
      decision: "accept",
      source: "diff",
    });
    expect(h.sentResponses).toEqual([{ id: 20, result: { decision: "accept" } }]);
    expect(h.approvals.pendingFileApprovals().map((p) => p.requestId)).toEqual([10]);
  });

  test("handles item/commandExecution/requestApproval in panel only, never from diff commands", async () => {
    const h = createHarness();
    await h.approvals.handleServerMessage({
      method: "item/started",
      params: {
        threadId: "t1",
        turnId: "u1",
        item: { type: "commandExecution", id: "cmd-1", command: "pytest -q", cwd: "/workspace" },
      },
    });
    await h.approvals.handleServerMessage({
      id: 77,
      method: "item/commandExecution/requestApproval",
      params: { threadId: "t1", turnId: "u1", itemId: "cmd-1", startedAtMs: 300, reason: "needs network" },
    });

    // Diff approval context stays off; diff Accept cannot answer command approvals
    expect(registered.contextKeys.get("ragon.approvalPending")).toBeUndefined();
    expect(await h.approvals.acceptFromDiff()).toEqual({ won: false, reason: "alreadyResolved" });
    expect(h.approvals.pendingCommandApprovals()).toEqual([
      expect.objectContaining({
        kind: "commandExecution",
        surface: "panel",
        requestId: 77,
        command: "pytest -q",
        cwd: "/workspace",
        reason: "needs network",
      }),
    ]);

    const answered = await h.approvals.answerCommandExecution(77, "acceptForSession");
    expect(answered).toEqual({
      won: true,
      requestId: 77,
      decision: "acceptForSession",
      source: "panel",
    });
    expect(h.sentResponses).toEqual([{ id: 77, result: { decision: "acceptForSession" } }]);
  });
});

describe("T5 dirty-buffer guard (pre-approval block and post-apply Compare warning)", () => {
  test("disables Accept with 'Save or revert <file> first' while target buffer is dirty, allowing Decline and enabling after save", async () => {
    const h = createHarness({ "/workspace/src/main.ts": "const v = 1;\n" });
    const dirtyDoc: FakeTextDocument = {
      uri: Uri.file("/workspace/src/main.ts"),
      isDirty: true,
      getText: () => "const v = 1; // unsaved edit\n",
    };
    registered.textDocuments.push(dirtyDoc);

    await h.approvals.handleServerMessage({
      method: "item/started",
      params: {
        threadId: "t1",
        turnId: "u1",
        item: {
          type: "fileChange",
          id: "f-dirty",
          status: "inProgress",
          changes: [
            { path: "src/main.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const v = 1;\n+const v = 2;\n" },
          ],
        },
      },
    });
    await h.approvals.handleServerMessage({
      id: 501,
      method: "item/fileChange/requestApproval",
      params: { threadId: "t1", turnId: "u1", itemId: "f-dirty", startedAtMs: 1 },
    });

    expect(registered.contextKeys.get("ragon.approvalPending")).toBe(true);
    expect(registered.contextKeys.get("ragon.approvalDirtyBlocked")).toBe(true);
    expect(h.approvals.pendingFileApprovals()[0]).toMatchObject({
      acceptDisabled: true,
      dirtyFiles: ["src/main.ts"],
      dirtyMessage: "Save or revert src/main.ts first",
    });

    // Both panel accept/acceptForSession and diff title-bar Accept are blocked; approval stays pending
    const blockedPanel = await h.approvals.answerFileChange(501, "accept", "panel");
    expect(blockedPanel).toEqual({
      won: false,
      reason: "dirtyBuffer",
      dirtyFiles: ["src/main.ts"],
      message: "Save or revert src/main.ts first",
    });
    const blockedSession = await h.approvals.answerFileChange(501, "acceptForSession", "panel");
    expect(blockedSession.won).toBe(false);
    const blockedDiff = await h.approvals.acceptFromDiff();
    expect(blockedDiff).toEqual({
      won: false,
      reason: "dirtyBuffer",
      dirtyFiles: ["src/main.ts"],
      message: "Save or revert src/main.ts first",
    });
    expect(registered.warnings.at(-1)?.message).toBe("Save or revert src/main.ts first");
    expect(h.sentResponses).toHaveLength(0);

    // User saves the file -> dirty guard lifts, ragon-proposed: refreshes, and Accept now succeeds
    h.memFs.files.set("/workspace/src/main.ts", "const v = 1;\n");
    dirtyDoc.isDirty = false;
    fireDidSaveTextDocument(dirtyDoc);
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(registered.contextKeys.get("ragon.approvalDirtyBlocked")).toBe(false);
    expect(h.approvals.pendingFileApprovals()[0]).toMatchObject({
      acceptDisabled: false,
      dirtyFiles: [],
      dirtyMessage: null,
    });

    const accepted = await h.approvals.acceptFromDiff();
    expect(accepted).toEqual({ won: true, requestId: 501, decision: "accept", source: "diff" });
    expect(h.sentResponses).toEqual([{ id: 501, result: { decision: "accept" } }]);
  });

  test("allows Decline even while a target buffer has unsaved edits", async () => {
    const h = createHarness({ "/workspace/src/main.ts": "const v = 1;\n" });
    const doc: FakeTextDocument = {
      uri: Uri.file("/workspace/src/main.ts"),
      isDirty: false,
      getText: () => "const v = 1;\n",
    };
    registered.textDocuments.push(doc);

    await h.approvals.handleServerMessage({
      method: "item/started",
      params: {
        threadId: "t1",
        turnId: "u1",
        item: {
          type: "fileChange",
          id: "f-dec",
          status: "inProgress",
          changes: [{ path: "src/main.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const v = 1;\n+const v = 2;\n" }],
        },
      },
    });
    await h.approvals.handleServerMessage({
      id: 502,
      method: "item/fileChange/requestApproval",
      params: { threadId: "t1", turnId: "u1", itemId: "f-dec", startedAtMs: 1 },
    });

    // Document becomes dirty mid-flight
    doc.isDirty = true;
    fireDidChangeTextDocument(doc);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(registered.contextKeys.get("ragon.approvalDirtyBlocked")).toBe(true);

    const declined = await h.approvals.declineFromDiff();
    expect(declined).toEqual({ won: true, requestId: 502, decision: "decline", source: "diff" });
  });

  test("preserves dirty buffer and surfaces warning with 'Compare' (dirty buffer vs disk) when unapproved fileChange lands", async () => {
    const h = createHarness({ "/workspace/src/main.ts": "const v = 2; // written by agent on disk\n" });
    const dirtyDoc: FakeTextDocument = {
      uri: Uri.file("/workspace/src/main.ts"),
      isDirty: true,
      getText: () => "const v = 1; // my unsaved buffer\n",
    };
    registered.textDocuments.push(dirtyDoc);
    registered.warningResponder = (_msg, items) => (items.includes("Compare") ? "Compare" : undefined);

    await h.approvals.handleServerMessage({
      method: "item/completed",
      params: {
        threadId: "t1",
        turnId: "u2",
        item: {
          type: "fileChange",
          id: "f-unapproved",
          status: "completed",
          changes: [
            {
              path: "src/main.ts",
              kind: { type: "update" },
              diff: "@@ -1 +1 @@\n-const v = 1;\n+const v = 2; // written by agent on disk\n",
            },
          ],
        },
      },
    });

    // Dirty buffer preserved untouched; warning offered "Compare"
    expect(dirtyDoc.isDirty).toBe(true);
    expect(dirtyDoc.getText()).toBe("const v = 1; // my unsaved buffer\n");
    expect(registered.appliedEdits).toHaveLength(0);
    expect(registered.warnings).toEqual([
      {
        message:
          "Ragon updated src/main.ts on disk while the editor has unsaved edits. Your unsaved buffer was kept.",
        items: ["Compare"],
      },
    ]);

    // Clicking "Compare" opened vscode.diff(dirtyDoc.uri, diskSnapshotUri)
    expect(registered.tabGroups[0].tabs).toHaveLength(1);
    const diffInput = registered.tabGroups[0].tabs[0].input as TabInputTextDiff;
    expect(diffInput.original).toBe(dirtyDoc.uri);
    expect(diffInput.modified.scheme).toBe(PROPOSED_SCHEME);
    expect(h.diff.proposedProvider.provideTextDocumentContent(diffInput.modified)).toBe(
      "const v = 2; // written by agent on disk\n",
    );
  });
});

describe("Review changes (review/start uncommittedChanges) and N4 Undo vs Rewind separation", () => {
  test("reviewChanges sends review/start with uncommittedChanges, undoTurnChanges applies WorkspaceEdit without thread/revert, and rewindThread stays separate", async () => {
    const h = createHarness({ "/workspace/src/main.ts": "const v = 2;\n" });
    await h.approvals.handleServerMessage({
      method: "thread/started",
      params: { thread: { id: "t1", cwd: "/workspace", turns: [] } },
    });
    await h.approvals.handleServerMessage({
      method: "item/completed",
      params: {
        threadId: "t1",
        turnId: "turn-9",
        item: {
          type: "fileChange",
          id: "f9",
          status: "completed",
          changes: [
            { path: "src/main.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const v = 1;\n+const v = 2;\n" },
          ],
        },
      },
    });

    await registered.commands.get(REVIEW_CHANGES_COMMAND)!();
    expect(h.serverRequests).toEqual([
      {
        method: "review/start",
        params: { threadId: "t1", target: { type: "uncommittedChanges" } },
      },
    ]);

    const undoRes = (await registered.commands.get(UNDO_TURN_COMMAND)!()) as { applied: string[]; editApplied: boolean };
    expect(undoRes.editApplied).toBe(true);
    expect(undoRes.applied).toEqual(["src/main.ts"]);
    expect(registered.appliedEdits).toHaveLength(1);
    // Undo did NOT send thread/revert
    expect(h.serverRequests).toHaveLength(1);

    // Rewind thread sends thread/revert without touching WorkspaceEdit
    await h.approvals.rewindThread("t1", "turn-9");
    expect(h.serverRequests).toHaveLength(2);
    expect(h.serverRequests[1]).toEqual({
      method: "thread/revert",
      params: { threadId: "t1", beforeTurnId: "turn-9" },
    });
    expect(registered.appliedEdits).toHaveLength(1);
  });
});
