import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, test } from "vitest";
import { MAX_OPEN_TABS, MAX_OPEN_TABS_BYTES, MAX_SELECTION_CHARS, MAX_SELECTION_RANGES, applyContext, canonicalPath, collectContext, pathInside, renderContext, type EditorApi, type IdeContext } from "./context";
import { canLinkFiles } from "../test/support/can-link-files";

type Json = unknown;

/** A `{"repeat": [x, n]}` object stands for x n times; strings repeat, other values copy. */
function expand(value: Json): Json {
  if (Array.isArray(value)) return value.map(expand);
  if (value && typeof value === "object") {
    const record = value as Record<string, Json>;
    if ("repeat" in record) {
      const [item, count] = record.repeat as [Json, number];
      let inner = expand(item);
      if (Array.isArray(inner) && inner.every((part) => typeof part === "string")) inner = inner.join("");
      return typeof inner === "string" ? inner.repeat(count) : Array.from({ length: count }, () => structuredClone(inner));
    }
    return Object.fromEntries(Object.entries(record).map(([key, item]) => [key, expand(item)]));
  }
  return value;
}

const vectors = JSON.parse(readFileSync(new URL("../test/vectors/context.json", import.meta.url), "utf8")) as {
  cases: { name: string; context: Json; request: string; expected: Json }[];
};

describe("the context renderer, byte for byte", () => {
  for (const item of vectors.cases) {
    test(item.name, () => {
      const expected = expand(item.expected);
      const text = Array.isArray(expected) ? expected.join("") : (expected as string);
      expect(applyContext(expand(item.context) as IdeContext, item.request)).toBe(text);
    });
  }
});

test("a context with nothing in it renders no block", () => {
  expect(renderContext({ activeFile: null, openTabs: [], diagnostics: [] })).toBeNull();
  expect(applyContext(null, "plain")).toBe("plain");
});

const uri = (path: string) => ({ fsPath: `/w/${path}`, toString: () => `file:///w/${path}` });
const at = (line: number, character: number) => ({ line, character });

/** Like the editor's own class: its documents read a `Range` and refuse an object that only looks like one. */
class Range {
  readonly start: ReturnType<typeof at>;
  readonly end: ReturnType<typeof at>;
  constructor(startLine: number, startCharacter: number, endLine: number, endCharacter: number) {
    this.start = at(startLine, startCharacter);
    this.end = at(endLine, endCharacter);
  }
}

function fakeEditor(path: string, text: string, selection: { start: ReturnType<typeof at>; end: ReturnType<typeof at> }) {
  return { document: { uri: uri(path), getText: () => text }, selection, selections: [selection] };
}

function fakeApi(overrides: Partial<EditorApi["window"]> = {}, diagnostics: Record<string, unknown[]> = {}): EditorApi {
  return {
    Range,
    window: { tabGroups: { all: [] }, ...overrides },
    languages: { getDiagnostics: (u) => (diagnostics[u.fsPath] ?? []) as never },
    workspace: {
      asRelativePath: (u) => u.fsPath.replace("/w/", ""),
      workspaceFolders: [{ uri: uri("") }],
      getWorkspaceFolder: (u) => u.toString().startsWith("file:///w/") ? { uri: uri("") } : undefined,
    },
  };
}

describe("the collector", () => {
  test("no editor, no tabs: an empty context", () => {
    expect(collectContext(fakeApi())).toEqual({ activeFile: null, openTabs: [], diagnostics: [] });
  });

  test("reads the active editor, the tabs and the diagnostics of the active file", () => {
    const editor = fakeEditor("src/a.ts", "foo", { start: at(1, 0), end: at(1, 3) });
    const api = fakeApi(
      {
        activeTextEditor: editor,
        visibleTextEditors: [editor],
        tabGroups: {
          all: [
            { tabs: [{ label: "a.ts", input: { uri: uri("src/a.ts") } }, { label: "Settings", input: {} }] },
            { tabs: [{ label: "a.ts", input: { uri: uri("src/a.ts") } }, { label: "b.ts", input: { uri: uri("src/b.ts") } }] },
          ],
        },
      },
      {
        "/w/src/a.ts": [
          { severity: 0, message: "bad", source: "ts", range: { start: at(2, 4), end: at(2, 5) } },
          { severity: 2, message: "info is left out", range: { start: at(0, 0), end: at(0, 1) } },
        ],
      },
    );
    const context = collectContext(api);
    expect(context.activeFile).toMatchObject({ descriptor: { label: "a.ts", path: "src/a.ts" }, activeSelectionContent: "foo" });
    expect(context.openTabs).toEqual([
      { label: "a.ts", path: "src/a.ts" },
      { label: "b.ts", path: "src/b.ts" },
    ]);
    expect(context.diagnostics).toEqual([{ path: "src/a.ts", line: 2, character: 4, severity: "error", source: "ts", message: "bad" }]);
    expect(applyContext(context, "x")).toContain("## Diagnostics:\n- src/a.ts:3:5 error ts: bad\n");
  });

  test("another visible editor with a selection contributes its diagnostics; one without does not", () => {
    const active = fakeEditor("a.ts", "", { start: at(0, 0), end: at(0, 0) });
    const selected = fakeEditor("b.ts", "x", { start: at(0, 0), end: at(0, 1) });
    const plain = fakeEditor("c.ts", "", { start: at(0, 0), end: at(0, 0) });
    const one = [{ severity: 1, message: "w", range: { start: at(0, 0), end: at(0, 1) } }];
    const api = fakeApi({ activeTextEditor: active, visibleTextEditors: [active, selected, plain] }, { "/w/b.ts": one, "/w/c.ts": one });
    expect(collectContext(api).diagnostics.map((d) => d.path)).toEqual(["b.ts"]);
  });
});

describe("the collector with a requested root (red-team D8)", () => {
  test("only the root's active file, tabs and diagnostics are described", () => {
    const other = { fsPath: "/other/x.ts", toString: () => "file:///other/x.ts" };
    const sel = { start: at(0, 0), end: at(0, 2) };
    const inside = fakeEditor("a.ts", "ab", sel);
    const outside = { document: { uri: other, getText: () => "zz" }, selection: sel, selections: [sel] };
    const tabs = { all: [{ tabs: [{ label: "x.ts", input: { uri: other } }, { label: "a.ts", input: { uri: uri("a.ts") } }] }] };
    const diag = { "/other/x.ts": [{ severity: 0, message: "secret", range: sel }] };
    const api = (active: unknown) => fakeApi({ activeTextEditor: active as never, visibleTextEditors: [outside as never], tabGroups: tabs }, diag);
    const forW = collectContext(api(outside), "/w");
    expect(forW.activeFile).toBeNull();
    expect(forW.openTabs.map((t) => t.path)).toEqual(["a.ts"]);
    expect(forW.diagnostics).toEqual([]);
    expect(collectContext(api(inside), "/w").activeFile?.descriptor.path).toBe("a.ts");
    expect(collectContext(api(outside)).activeFile).not.toBeNull(); // no root named: unchanged
  });

  test.each([
    ["nested", "/w/nested", "file:///w/nested"],
    ["another scheme", "/w", "fixture:///w"],
    ["another authority", "/w", "file://elsewhere/w"],
    ["unowned", "/w", undefined],
  ])("never reads an editor owned by %s", (_label, fsPath, folderId) => {
    const selection = { start: at(0, 0), end: at(0, 1) };
    const resource = { fsPath: fsPath + "/x", toString: () => (folderId ?? "untitled:") + "/x" };
    const unexpected = () => { throw new Error("read outside the requested folder"); };
    const editor = { document: { uri: resource, getText: unexpected }, selection, selections: [selection] };
    const api = fakeApi({
      activeTextEditor: editor, visibleTextEditors: [editor],
      tabGroups: { all: [{ tabs: [{ label: "x", input: { uri: resource } }] }] },
    });
    api.workspace.getWorkspaceFolder = () => folderId ? { uri: { fsPath: fsPath!, toString: () => folderId } } : undefined;
    api.workspace.asRelativePath = unexpected;
    api.languages.getDiagnostics = unexpected;
    expect(collectContext(api, "/w")).toEqual({ activeFile: null, openTabs: [], diagnostics: [] });
  });

  test("an ambiguous or stale requested path refuses context before collecting", () => {
    const api = fakeApi();
    api.workspace.workspaceFolders = [
      { uri: uri("") }, { uri: { fsPath: "/w", toString: () => "fixture:///w" } },
    ];
    expect(collectContext(api, "/w")).toBeNull();
    expect(collectContext(api, "/gone")).toBeNull();
  });

  test.each([
    { name: "one long line", line: "😀".repeat(MAX_SELECTION_CHARS + 1), lines: 1 },
    { name: "many lines", line: "0123456789", lines: 8_000 },
  ])("caps a large selection of $name before asking the document to read it (#6070)", ({ line, lines }) => {
    const limit = MAX_SELECTION_CHARS * 2;
    const text = Array(lines).fill(line).join("\n");
    const width = line.length + 1;
    const offsetAt = (position: ReturnType<typeof at>) => position.line * width + position.character;
    const positionAt = (offset: number) => at(Math.floor(offset / width), offset % width);
    const selection = new Range(0, 0, lines - 1, line.length);
    expect(offsetAt(selection.end)).toBeGreaterThan(limit);
    const editor = {
      selection,
      selections: [selection],
      document: {
        uri: uri("a.ts"),
        offsetAt,
        positionAt,
        getText: (range: unknown) => {
          if (!(range instanceof Range)) throw new Error("Invalid argument");
          expect(offsetAt(range.end) - offsetAt(range.start)).toBeLessThanOrEqual(limit);
          return text.slice(offsetAt(range.start), offsetAt(range.end));
        },
      },
    };
    const context = collectContext(fakeApi({ activeTextEditor: editor }), "/w");
    expect(context?.activeFile?.activeSelectionContent).toBe(text.slice(0, limit));
  });

  test("oversized selection ranges and paths are refused before reading text", () => {
    const editor = fakeEditor("a", "", { start: at(0, 0), end: at(0, 1) });
    editor.document.getText = () => { throw new Error("unexpected document read"); };
    const api = fakeApi({ activeTextEditor: editor });
    editor.selections = Array(MAX_SELECTION_RANGES + 1).fill(editor.selection);
    expect(collectContext(api, "/w")).toBeNull();
    editor.selections = [editor.selection];
    api.workspace.asRelativePath = () => "a".repeat(MAX_OPEN_TABS_BYTES + 1);
    expect(collectContext(api, "/w")).toBeNull();
  });

  test.each([
    { labels: Array.from({ length: MAX_OPEN_TABS + 1 }, (_, i) => String(i)), expected: MAX_OPEN_TABS },
    { labels: ["x".repeat(MAX_OPEN_TABS_BYTES + 1)], expected: 0 },
    { labels: ["a".repeat(MAX_OPEN_TABS_BYTES / 2), "b".repeat(MAX_OPEN_TABS_BYTES / 2)], expected: 1 },
  ])("returns $expected tabs within the socket budget (#6070)", ({ labels, expected }) => {
    const tabs = labels.map((label, i) => ({ label, input: { uri: uri(String(i)) } }));
    const context = collectContext(fakeApi({ tabGroups: { all: [{ tabs }] } }), "/w");
    expect(context?.openTabs).toEqual(labels.slice(0, expected).map((label, i) => ({ label, path: String(i) })));
  });

  test("pathInside compares resolved paths and refuses prefixes and junk", () => {
    expect(pathInside("/w/a/b.ts", "/w/a")).toBe(true);
    expect(pathInside("/w/a", "/w/a/")).toBe(true);
    expect(pathInside("/w/ab/b.ts", "/w/a")).toBe(false);
    expect(pathInside("/w/a/../b/x", "/w/a")).toBe(false);
    for (const junk of [undefined, null, 7, "", {}]) expect(pathInside(junk, "/w/a")).toBe(false);
    expect(pathInside("/w/a/x", "")).toBe(false);
  });

  test("canonicalPath, pathInside and collectContext reconcile symlinked and case-variant roots while blocking symlink escapes", () => {
    const scratch = mkdtempSync(join(tmpdir(), "ragon-ctx-"));
    try {
      const realWs = join(scratch, "MyProject");
      const linkWs = join(scratch, "link-project");
      const outside = join(scratch, "outside");
      mkdirSync(join(realWs, "src"), { recursive: true });
      mkdirSync(outside, { recursive: true });
      writeFileSync(join(realWs, "src", "a.ts"), "ok");
      writeFileSync(join(outside, "secret.ts"), "no");
      symlinkSync(realWs, linkWs, "junction");
      symlinkSync(outside, join(realWs, "escape"), "junction");
      if (canLinkFiles()) symlinkSync(join(outside, "secret.ts"), join(realWs, "escape.ts"));

      const canonicalWs = (realpathSync.native ?? realpathSync)(realWs);
      expect(canonicalPath(linkWs)).toBe(canonicalWs);
      expect(pathInside(join(linkWs, "src", "a.ts"), canonicalWs)).toBe(true);
      expect(pathInside(join(canonicalWs, "src", "a.ts"), linkWs)).toBe(true);
      expect(pathInside(join(linkWs, "src", "unsaved.ts"), canonicalWs)).toBe(true);
      expect(pathInside(join(realWs, "escape", "secret.ts"), canonicalWs)).toBe(false);
      if (canLinkFiles()) expect(pathInside(join(realWs, "escape.ts"), canonicalWs)).toBe(false);

      const folderUri = { fsPath: linkWs, toString: () => `file://${linkWs}` };
      const docUri = { fsPath: join(linkWs, "src", "a.ts"), toString: () => `file://${linkWs}/src/a.ts` };
      const sel = { start: at(0, 0), end: at(0, 2) };
      const api: EditorApi = {
        Range,
        window: {
          activeTextEditor: { document: { uri: docUri, offsetAt: (p) => p.character, getText: () => "ok" }, selection: sel, selections: [sel] },
          tabGroups: { all: [{ tabs: [{ label: "a.ts", input: { uri: docUri } }] }] },
        },
        languages: { getDiagnostics: () => [] },
        workspace: {
          asRelativePath: () => "src/a.ts",
          workspaceFolders: [{ uri: folderUri }],
          getWorkspaceFolder: () => ({ uri: folderUri }),
        },
      };
      expect(collectContext(api, canonicalWs)?.activeFile?.descriptor.path).toBe("src/a.ts");

      const lowerWs = join(scratch, "myproject");
      if (existsSync(lowerWs)) {
        expect(canonicalPath(lowerWs)).toBe(canonicalWs);
        expect(pathInside(join(lowerWs, "src", "a.ts"), canonicalWs)).toBe(true);
        expect(collectContext(api, lowerWs)?.activeFile?.descriptor.path).toBe("src/a.ts");
      }
    } finally {
      rmSync(scratch, { recursive: true, force: true });
    }
  });
});
