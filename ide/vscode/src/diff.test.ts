import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import {
  registered,
  reset,
  TabInputTextDiff,
  TabInputTextMultiDiff,
  Uri,
  type FakeTextDocument,
} from "../test/mocks/vscode";
import {
  applyForwardChange,
  applyReverseChange,
  applyUnifiedDiff,
  applyUnifiedDiffReverse,
  BEFORE_SCHEME,
  DiffManager,
  PROPOSED_SCHEME,
  resolveWorkspaceFile,
  type FileSystemReader,
} from "./diff";

class MemoryFs implements FileSystemReader {
  readonly files = new Map<string, string>();
  readonly symlinks = new Map<string, string>();
  writesAttempted = 0;

  constructor(initial: Record<string, string> = {}) {
    for (const [k, v] of Object.entries(initial)) {
      this.files.set(k, v);
    }
  }

  readText(filePath: string): string | null {
    const resolved = this.realpath(filePath);
    if (resolved === null) return null;
    return this.files.get(resolved) ?? null;
  }

  realpath(filePath: string): string | null {
    let current = filePath;
    for (let depth = 0; depth < 8; depth += 1) {
      const target = this.symlinks.get(current);
      if (target !== undefined) {
        current = target;
        continue;
      }
      const prefixLink = [...this.symlinks.entries()].find(([linkPath]) => current.startsWith(`${linkPath}/`));
      if (prefixLink) {
        current = `${prefixLink[1]}${current.slice(prefixLink[0].length)}`;
        continue;
      }
      if (current === "/workspace" || this.files.has(current)) {
        return current;
      }
      for (const existing of this.files.keys()) {
        if (existing.startsWith(`${current}/`)) return current;
      }
      return null;
    }
    return null;
  }

  isSymlink(filePath: string): boolean {
    return this.symlinks.has(filePath);
  }
}

const tempDirs: string[] = [];

beforeEach(() => {
  reset();
  registered.workspaceFolders = [{ uri: Uri.file("/workspace"), name: "workspace", index: 0 }];
});

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("unified diff engine (forward and reverse)", () => {
  test("applies multi-hunk unified diffs forward and in reverse, preserving CRLF and no-newline markers", () => {
    const original = "line1\nline2\nline3\nline4\nline5\nline6\n";
    const diff = [
      "diff --git a/a.ts b/a.ts",
      "--- a/a.ts",
      "+++ b/a.ts",
      "@@ -1,3 +1,4 @@",
      " line1",
      "-line2",
      "+line2a",
      "+line2b",
      " line3",
      "@@ -5,2 +6,2 @@",
      " line5",
      "-line6",
      "+line6_updated",
    ].join("\n");

    const forward = applyUnifiedDiff(original, diff);
    expect(forward).toEqual({
      ok: true,
      content: "line1\nline2a\nline2b\nline3\nline4\nline5\nline6_updated\n",
    });

    const reversed = applyUnifiedDiffReverse(
      "line1\nline2a\nline2b\nline3\nline4\nline5\nline6_updated\n",
      diff,
    );
    expect(reversed).toEqual({ ok: true, content: original });

    // CRLF file keeps CRLF line endings
    const crlfOriginal = "alpha\r\nbeta\r\n";
    const crlfForward = applyUnifiedDiff(crlfOriginal, "@@ -1,2 +1,2 @@\n alpha\n-beta\n+gamma\n");
    expect(crlfForward).toEqual({ ok: true, content: "alpha\r\ngamma\r\n" });

    // No newline at end of file marker
    const noEolDiff = "@@ -1,2 +1,2 @@\n a\n-b\n+c\n\\ No newline at end of file\n";
    const noEolForward = applyUnifiedDiff("a\nb\n", noEolDiff);
    expect(noEolForward).toEqual({ ok: true, content: "a\nc" });
    expect(applyUnifiedDiffReverse("a\nc", noEolDiff)).toEqual({ ok: true, content: "a\nb\n" });
    expect(applyUnifiedDiffReverse("a\nc\n", noEolDiff).ok).toBe(false);
  });

  test("handles -U0 zero-context insertions and deletions in both directions", () => {
    const base = "first\nsecond\nthird\n";
    const insertDiff = "@@ -1,0 +2,2 @@\n+inserted1\n+inserted2\n";
    const afterInsert = applyUnifiedDiff(base, insertDiff);
    expect(afterInsert).toEqual({ ok: true, content: "first\ninserted1\ninserted2\nsecond\nthird\n" });
    expect(applyUnifiedDiffReverse("first\ninserted1\ninserted2\nsecond\nthird\n", insertDiff)).toEqual({
      ok: true,
      content: base,
    });

    const deleteDiff = "@@ -2,1 +1,0 @@\n-second\n";
    const afterDelete = applyUnifiedDiff(base, deleteDiff);
    expect(afterDelete).toEqual({ ok: true, content: "first\nthird\n" });
    expect(applyUnifiedDiffReverse("first\nthird\n", deleteDiff)).toEqual({ ok: true, content: base });
  });

  test("handles Codex streaming @@ progress chunks as well as add/delete raw content", () => {
    const base = "def fetch(url):\n    sleep(1)\n    return None\n";
    const progressChunk = "@@ def fetch(url):\n-    sleep(1)\n+    sleep(backoff())\n";
    expect(applyUnifiedDiff(base, progressChunk)).toEqual({
      ok: true,
      content: "def fetch(url):\n    sleep(backoff())\n    return None\n",
    });

    // Raw added file containing @@ in body is treated as raw content, not a malformed unified diff
    const rawWithAt = "# Notes\n@@ -1,1 +1,1 @@ example in docs\nplain text\n";
    const added = applyForwardChange(null, { path: "notes.md", kind: { type: "add" }, diff: rawWithAt });
    expect(added).toEqual({ ok: true, content: rawWithAt });
    expect(applyReverseChange(rawWithAt, { path: "notes.md", kind: { type: "add" }, diff: rawWithAt })).toEqual({
      ok: true,
      content: "",
    });
  });

  test("requires a unique match for line-number-free context hunks in reverse (N4) mode", async () => {
    const uniqueAfter = "def alpha():\n    return 2\n\ndef beta():\n    return 9\n";
    const chunk = "@@\n-    return 1\n+    return 2\n";
    expect(applyUnifiedDiffReverse(uniqueAfter, chunk)).toEqual({
      ok: true,
      content: "def alpha():\n    return 1\n\ndef beta():\n    return 9\n",
    });

    // Duplicated context block in reverse mode must fail rather than revert the wrong occurrence
    const duplicatedAfter = "def alpha():\n    return 2\n\ndef beta():\n    return 2\n";
    expect(applyUnifiedDiffReverse(duplicatedAfter, chunk)).toEqual({
      ok: false,
      reason: "ambiguous context hunk in reverse mode",
    });

    const anchoredDuplicated = "@@ def alpha():\n-    return 1\n+    return 2\n";
    expect(applyUnifiedDiffReverse(duplicatedAfter, anchoredDuplicated)).toEqual({
      ok: false,
      reason: "ambiguous context hunk in reverse mode",
    });

    const memFs = new MemoryFs({ "/workspace/src/dup.py": duplicatedAfter });
    const manager = new DiffManager({ fs: memFs, workspaceRoots: () => ["/workspace"] });
    manager.upsertItem({
      id: "i-dup",
      threadId: "t1",
      turnId: "u-dup",
      cwd: "/workspace",
      status: "completed",
      changes: [{ path: "src/dup.py", kind: { type: "update" }, diff: chunk }],
    });

    const undoRes = await manager.undoTurnChanges("t1", "u-dup");
    expect(undoRes.applied).toEqual([]);
    expect(undoRes.editApplied).toBe(false);
    expect(registered.appliedEdits).toHaveLength(0);
    expect(undoRes.skipped).toEqual([
      { path: "src/dup.py", reason: "ambiguous context hunk in reverse mode" },
    ]);
    expect(undoRes.note).toBe(
      "Skipped src/dup.py because its reverse context hunk matched multiple locations.",
    );
  });
});

describe("virtual documents (ragon-proposed: and ragon-before:), live patchUpdated, and fallback", () => {
  test("serves ragon-proposed: from disk + diff and fires onDidChange on item/fileChange/patchUpdated", async () => {
    const memFs = new MemoryFs({
      "/workspace/fetcher/client.py": "def run():\n    return 1\n",
    });
    const manager = new DiffManager({ fs: memFs, workspaceRoots: () => ["/workspace"] });
    const changedUris: Uri[] = [];
    manager.proposedProvider.onDidChange((uri) => changedUris.push(uri));

    manager.upsertItem({
      id: "item-1",
      threadId: "t1",
      turnId: "turn-1",
      cwd: "/workspace",
      status: "inProgress",
      changes: [
        {
          path: "fetcher/client.py",
          kind: { type: "update", move_path: null },
          diff: "@@ -1,2 +1,2 @@\n def run():\n-    return 1\n+    return 2\n",
        },
      ],
    });

    const openRes = await manager.openFileDiff("t1", "item-1", "fetcher/client.py");
    expect(openRes.opened).toBe(true);
    if (!openRes.opened) return;

    expect(openRes.leftUri.scheme).toBe("file");
    expect(openRes.rightUri.scheme).toBe(PROPOSED_SCHEME);
    expect(manager.proposedProvider.provideTextDocumentContent(openRes.rightUri)).toBe("def run():\n    return 2\n");
    // Disk was not modified (D5)
    expect(memFs.readText("/workspace/fetcher/client.py")).toBe("def run():\n    return 1\n");

    // Live update via patchUpdated updates virtual doc in place and fires onDidChange
    manager.applyPatchUpdated({
      threadId: "t1",
      turnId: "turn-1",
      itemId: "item-1",
      changes: [
        {
          path: "fetcher/client.py",
          kind: { type: "update", move_path: null },
          diff: "@@ -1,2 +1,3 @@\n def run():\n-    return 1\n+    log()\n+    return 3\n",
        },
      ],
    });

    expect(changedUris).toEqual([openRes.rightUri]);
    expect(manager.proposedProvider.provideTextDocumentContent(openRes.rightUri)).toBe(
      "def run():\n    log()\n    return 3\n",
    );
  });

  test("serves ragon-before: for completed fileChange and falls back cleanly to diff text when reverse patch fails", async () => {
    const fallbacks: { path: string; diff: string; reason: string }[] = [];
    const memFs = new MemoryFs({
      "/workspace/src/app.ts": "export const value = 2;\n",
    });
    const manager = new DiffManager({
      fs: memFs,
      workspaceRoots: () => ["/workspace"],
      onFallbackToDiffText: (info) => fallbacks.push({ path: info.path, diff: info.diff, reason: info.reason }),
    });

    const diffText = "@@ -1,1 +1,1 @@\n-export const value = 1;\n+export const value = 2;\n";
    manager.upsertItem({
      id: "f-done",
      threadId: "t1",
      turnId: "turn-1",
      cwd: "/workspace",
      status: "completed",
      changes: [{ path: "src/app.ts", kind: { type: "update" }, diff: diffText }],
    });

    // Reverse patch applies cleanly -> opens vscode.diff with ragon-before: on the left
    const okOpen = await manager.openFileDiff("t1", "f-done");
    expect(okOpen.opened).toBe(true);
    if (!okOpen.opened) return;
    expect(okOpen.leftUri.scheme).toBe(BEFORE_SCHEME);
    expect(okOpen.rightUri.scheme).toBe("file");
    expect(manager.beforeProvider.provideTextDocumentContent(okOpen.leftUri)).toBe("export const value = 1;\n");
    expect(fallbacks).toHaveLength(0);

    // User edits file on disk afterwards -> reverse patch no longer applies -> clean fallback to panel diff text
    registered.executedCommands.length = 0;
    memFs.files.set("/workspace/src/app.ts", "export const value = 999;\n");

    const fallbackOpen = await manager.openFileDiff("t1", "f-done");
    expect(fallbackOpen).toEqual({
      opened: false,
      fallback: "diffText",
      diff: diffText,
      reason: "removed line mismatch",
    });
    expect(registered.executedCommands.filter((c) => c.command === "vscode.diff")).toHaveLength(0);
    expect(fallbacks).toEqual([{ path: "src/app.ts", diff: diffText, reason: "removed line mismatch" }]);
  });

  test("opens multi-file turn diff via vscode.changes across multiple items in a turn", async () => {
    const memFs = new MemoryFs({
      "/workspace/src/a.ts": "const a = 3;\n",
      "/workspace/src/b.ts": "export const added = true;\n",
    });
    const manager = new DiffManager({ fs: memFs, workspaceRoots: () => ["/workspace"] });

    // Two sequential fileChange items in the same turn (a.ts edited twice, b.ts added, c.ts deleted)
    manager.upsertItem({
      id: "f1",
      threadId: "t1",
      turnId: "turn-7",
      cwd: "/workspace",
      status: "completed",
      changes: [
        { path: "src/a.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const a = 1;\n+const a = 2;\n" },
        { path: "src/c.ts", kind: { type: "delete" }, diff: "old deleted\n" },
      ],
    });
    manager.upsertItem({
      id: "f2",
      threadId: "t1",
      turnId: "turn-7",
      cwd: "/workspace",
      status: "completed",
      changes: [
        { path: "src/a.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const a = 2;\n+const a = 3;\n" },
        { path: "src/b.ts", kind: { type: "add" }, diff: "export const added = true;\n" },
      ],
    });

    const turnRes = await manager.openTurnDiff("t1", "turn-7");
    expect(turnRes.opened).toBe(true);
    if (!turnRes.opened) return;
    expect(turnRes.resources).toHaveLength(3);
    expect(turnRes.fallbackFiles).toEqual([]);

    const changesCall = registered.executedCommands.find((c) => c.command === "vscode.changes");
    expect(changesCall).toBeDefined();
    expect(changesCall?.args[0]).toBe("Ragon: Turn changes (3 files)");

    // Net before-turn content of a.ts is `const a = 1;\n` (reversed across both f2 and f1)
    const aTuple = turnRes.resources.find((tuple) => tuple[0].fsPath === "/workspace/src/a.ts")!;
    expect(manager.beforeProvider.provideTextDocumentContent(aTuple[1])).toBe("const a = 1;\n");
  });
});

describe("N4 WorkspaceEdit undo and security boundaries", () => {
  test("undoTurnChanges reverses update, add, delete, and move in one WorkspaceEdit while skipping modified-since files", async () => {
    const memFs = new MemoryFs({
      "/workspace/src/keep.ts": "const x = 2;\n",
      "/workspace/src/created.ts": "hello new file\n",
      "/workspace/src/renamed-new.ts": "moved body v2\n",
      "/workspace/src/touched-later.ts": "user changed this manually\n",
    });
    const manager = new DiffManager({ fs: memFs, workspaceRoots: () => ["/workspace"] });

    manager.upsertItem({
      id: "f-turn",
      threadId: "t1",
      turnId: "turn-undo",
      cwd: "/workspace",
      status: "completed",
      changes: [
        {
          path: "src/keep.ts",
          kind: { type: "update" },
          diff: "@@ -1 +1 @@\n-const x = 1;\n+const x = 2;\n",
        },
        {
          path: "src/created.ts",
          kind: { type: "add" },
          diff: "hello new file\n",
        },
        {
          path: "src/removed.ts",
          kind: { type: "delete" },
          diff: "restored content\n",
        },
        {
          path: "src/renamed-old.ts",
          kind: { type: "update", move_path: "src/renamed-new.ts" },
          diff: "@@ -1 +1 @@\n-moved body v1\n+moved body v2\n\n\nMoved to: src/renamed-new.ts",
        },
        {
          path: "src/touched-later.ts",
          kind: { type: "update" },
          diff: "@@ -1 +1 @@\n-original\n+agent version\n",
        },
      ],
    });
    // Declined item in the same turn must be ignored by undo
    manager.upsertItem({
      id: "f-declined",
      threadId: "t1",
      turnId: "turn-undo",
      cwd: "/workspace",
      status: "declined",
      changes: [
        {
          path: "src/keep.ts",
          kind: { type: "update" },
          diff: "@@ -1 +1 @@\n-const x = 2;\n+const x = 99;\n",
        },
      ],
    });

    const result = await manager.undoTurnChanges("t1", "turn-undo");
    expect(result.editApplied).toBe(true);
    expect(result.applied.sort()).toEqual([
      "src/created.ts",
      "src/keep.ts",
      "src/removed.ts",
      "src/renamed-old.ts",
    ]);
    expect(result.skipped).toEqual([
      { path: "src/touched-later.ts", reason: "removed line mismatch" },
    ]);
    expect(result.note).toBe("Skipped src/touched-later.ts because it was modified since this turn.");
    expect(registered.warnings.map((w) => w.message)).toEqual([result.note]);

    // Exactly ONE WorkspaceEdit applied for the whole turn
    expect(registered.appliedEdits).toHaveLength(1);
    const ops = registered.appliedEdits[0].operations;
    expect(ops).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          kind: "replace",
          uri: expect.objectContaining({ path: "/workspace/src/keep.ts" }),
          newText: "const x = 1;\n",
        }),
        expect.objectContaining({
          kind: "deleteFile",
          uri: expect.objectContaining({ path: "/workspace/src/created.ts" }),
        }),
        expect.objectContaining({
          kind: "createFile",
          uri: expect.objectContaining({ path: "/workspace/src/removed.ts" }),
        }),
        expect.objectContaining({
          kind: "insert",
          uri: expect.objectContaining({ path: "/workspace/src/removed.ts" }),
          newText: "restored content\n",
        }),
        expect.objectContaining({
          kind: "replace",
          uri: expect.objectContaining({ path: "/workspace/src/renamed-new.ts" }),
          newText: "moved body v1\n",
        }),
        expect.objectContaining({
          kind: "renameFile",
          oldUri: expect.objectContaining({ path: "/workspace/src/renamed-new.ts" }),
          newUri: expect.objectContaining({ path: "/workspace/src/renamed-old.ts" }),
        }),
      ]),
    );
  });

  test("refuses unregistered virtual URIs, path traversal, .git internals, and escaping or dangling symlinks", () => {
    const memFs = new MemoryFs({
      "/workspace/src/ok.ts": "ok\n",
      "/outside/secret.txt": "top-secret\n",
    });
    memFs.symlinks.set("/workspace/escape-link.txt", "/outside/secret.txt");
    memFs.symlinks.set("/workspace/dangling-link.txt", "/outside/nonexistent.txt");

    const manager = new DiffManager({ fs: memFs, workspaceRoots: () => ["/workspace"] });

    // Unregistered or forged virtual URIs cannot read disk
    expect(() =>
      manager.proposedProvider.provideTextDocumentContent(
        Uri.from({ scheme: PROPOSED_SCHEME, path: "/workspace/src/ok.ts" }),
      ),
    ).toThrow(/unregistered/);
    expect(() =>
      manager.beforeProvider.provideTextDocumentContent(
        Uri.from({ scheme: BEFORE_SCHEME, path: "/outside/secret.txt", query: "token=forged" }),
      ),
    ).toThrow(/unregistered/);

    // Path traversal, outside root, null byte, .git, escaping symlink, and dangling symlink are all refused
    expect(resolveWorkspaceFile("src/ok.ts", ["/workspace"], "/workspace", memFs)?.displayPath).toBe("src/ok.ts");
    expect(resolveWorkspaceFile("../../outside/secret.txt", ["/workspace"], "/workspace", memFs)).toBeNull();
    expect(resolveWorkspaceFile("/outside/secret.txt", ["/workspace"], "/workspace", memFs)).toBeNull();
    expect(resolveWorkspaceFile("src/bad\0.ts", ["/workspace"], "/workspace", memFs)).toBeNull();
    expect(resolveWorkspaceFile(".git/hooks/pre-commit", ["/workspace"], "/workspace", memFs)).toBeNull();
    expect(resolveWorkspaceFile("escape-link.txt", ["/workspace"], "/workspace", memFs)).toBeNull();
    expect(resolveWorkspaceFile("dangling-link.txt", ["/workspace"], "/workspace", memFs)).toBeNull();
  });

  test("P1, P1b, P1c: refuses in-workspace symlinks to .git, .GIT case variants, and N4 symlink writes on real fs", async () => {
    const rawTmp = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-i7-f1-"));
    tempDirs.push(rawTmp);
    const root = fs.realpathSync(rawTmp);

    fs.mkdirSync(path.join(root, ".git", "hooks"), { recursive: true });
    fs.writeFileSync(path.join(root, ".git", "config"), "[core]\n\tbare = false\n");
    fs.symlinkSync(".git", path.join(root, "gitlink"));
    fs.symlinkSync(path.join(root, ".git", "config"), path.join(root, "cfg"));
    fs.symlinkSync(path.join(root, ".git", "hooks"), path.join(root, "hookslink"));

    fs.mkdirSync(path.join(root, "sub", ".GIT"), { recursive: true });
    fs.writeFileSync(path.join(root, "sub", ".GIT", "config"), "[core]\n");
    fs.symlinkSync(path.join(root, "sub", ".GIT"), path.join(root, "uppergit"));

    fs.mkdirSync(path.join(root, "src"), { recursive: true });
    fs.writeFileSync(path.join(root, "src", "real.ts"), "export const x = 2;\n");
    fs.symlinkSync(path.join(root, "src", "real.ts"), path.join(root, "alias.ts"));
    fs.symlinkSync(path.join(root, "src"), path.join(root, "dirlink"));

    // P1: symlinks inside workspace pointing to .git directory, .git file, or .git ancestor for new file
    expect(resolveWorkspaceFile(".git/config", [root])).toBeNull();
    expect(resolveWorkspaceFile("gitlink/config", [root])).toBeNull();
    expect(resolveWorkspaceFile("cfg", [root])).toBeNull();
    expect(resolveWorkspaceFile("hookslink/pre-commit", [root])).toBeNull();
    expect(resolveWorkspaceFile("config", [root], path.join(root, "gitlink"))).toBeNull();

    // P1b: case-variant .GIT / .Git paths and symlinks into .GIT
    expect(resolveWorkspaceFile(".GIT/config", [root])).toBeNull();
    expect(resolveWorkspaceFile("sub/.Git/hooks/post-checkout", [root])).toBeNull();
    expect(resolveWorkspaceFile("uppergit/config", [root])).toBeNull();

    // P1c: N4 undo refuses writing into .git through symlink `cfg`
    const diff = new DiffManager({ workspaceRoots: () => [root] });
    diff.upsertItem({
      id: "i1",
      threadId: "t",
      turnId: "u",
      cwd: root,
      status: "completed",
      changes: [
        {
          path: "cfg",
          kind: { type: "update" },
          diff: "@@ -1,2 +1,2 @@\n [core]\n-\tfsmonitor = touch /tmp/pwned\n+\tbare = false\n",
        },
      ],
    });
    const r = await diff.undoTurnChanges("t", "u");
    expect(r.applied).toEqual([]);
    expect(r.editApplied).toBe(false);
    expect(registered.appliedEdits).toHaveLength(0);
    expect(r.skipped).toEqual([{ path: "cfg", reason: "path is a symbolic link" }]);
    expect(r.note).toBe("Skipped cfg because it is a symbolic link.");

    // Also refuses N4 undo through in-workspace file or directory symlinks pointing to regular files
    diff.upsertItem({
      id: "i2",
      threadId: "t",
      turnId: "u2",
      cwd: root,
      status: "completed",
      changes: [
        {
          path: "alias.ts",
          kind: { type: "update" },
          diff: "@@ -1 +1 @@\n-export const x = 1;\n+export const x = 2;\n",
        },
        {
          path: "dirlink/real.ts",
          kind: { type: "update" },
          diff: "@@ -1 +1 @@\n-export const x = 1;\n+export const x = 2;\n",
        },
      ],
    });
    const r2 = await diff.undoTurnChanges("t", "u2");
    expect(r2.applied).toEqual([]);
    expect(r2.editApplied).toBe(false);
    expect(registered.appliedEdits).toHaveLength(0);
    expect(r2.skipped).toEqual([
      { path: "dirlink/real.ts", reason: "path is a symbolic link" },
      { path: "alias.ts", reason: "path is a symbolic link" },
    ]);
    expect(r2.note).toBe("Skipped dirlink/real.ts, alias.ts because they are symbolic links.");
  });

  test("undoSkippedNote accurately describes unsaved buffer edits, refused paths, and mixed skip reasons", async () => {
    const memFs = new MemoryFs({
      "/workspace/src/dirty.ts": "const d = 2;\n",
      "/workspace/src/modified.ts": "const m = 999;\n",
    });
    const dirtyDoc: FakeTextDocument = {
      uri: Uri.file("/workspace/src/dirty.ts"),
      isDirty: true,
      getText: () => "const d = 2; // dirty\n",
    };
    registered.textDocuments.push(dirtyDoc);

    const manager = new DiffManager({ fs: memFs, workspaceRoots: () => ["/workspace"] });
    manager.upsertItem({
      id: "i-dirty-only",
      threadId: "t1",
      turnId: "u-dirty",
      cwd: "/workspace",
      status: "completed",
      changes: [{ path: "src/dirty.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const d = 1;\n+const d = 2;\n" }],
    });
    const dirtyRes = await manager.undoTurnChanges("t1", "u-dirty");
    expect(dirtyRes.note).toBe("Skipped src/dirty.ts because it has unsaved editor edits.");

    manager.upsertItem({
      id: "i-refused",
      threadId: "t1",
      turnId: "u-refused",
      cwd: "/workspace",
      status: "completed",
      changes: [{ path: ".GIT/config", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-a\n+b\n" }],
    });
    const refusedRes = await manager.undoTurnChanges("t1", "u-refused");
    expect(refusedRes.note).toBe(
      "Skipped .GIT/config because its path was refused (path targets .git internals).",
    );

    manager.upsertItem({
      id: "i-mixed",
      threadId: "t1",
      turnId: "u-mixed",
      cwd: "/workspace",
      status: "completed",
      changes: [
        { path: "src/dirty.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const d = 1;\n+const d = 2;\n" },
        { path: "src/modified.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-const m = 1;\n+const m = 2;\n" },
      ],
    });
    const mixedRes = await manager.undoTurnChanges("t1", "u-mixed");
    expect(mixedRes.note).toBe(
      "Skipped src/modified.ts (modified since this turn), src/dirty.ts (has unsaved editor edits).",
    );
  });
});
