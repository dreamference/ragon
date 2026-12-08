import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { applyContext, collectContext, pathInside, renderContext, type EditorApi, type IdeContext } from "./context";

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

function fakeEditor(path: string, text: string, selection: { start: ReturnType<typeof at>; end: ReturnType<typeof at> }) {
  return { document: { uri: uri(path), getText: () => text }, selection, selections: [selection] };
}

function fakeApi(overrides: Partial<EditorApi["window"]> = {}, diagnostics: Record<string, unknown[]> = {}): EditorApi {
  return {
    window: { tabGroups: { all: [] }, ...overrides },
    languages: { getDiagnostics: (u) => (diagnostics[u.fsPath] ?? []) as never },
    workspace: { asRelativePath: (u) => u.fsPath.replace("/w/", "") },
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

  test("pathInside compares resolved paths and refuses prefixes and junk", () => {
    expect(pathInside("/w/a/b.ts", "/w/a")).toBe(true);
    expect(pathInside("/w/a", "/w/a/")).toBe(true);
    expect(pathInside("/w/ab/b.ts", "/w/a")).toBe(false);
    expect(pathInside("/w/a/../b/x", "/w/a")).toBe(false);
    for (const junk of [undefined, null, 7, "", {}]) expect(pathInside(junk, "/w/a")).toBe(false);
    expect(pathInside("/w/a/x", "")).toBe(false);
  });
});
