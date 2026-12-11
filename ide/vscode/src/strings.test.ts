import { existsSync, readFileSync, readdirSync } from "node:fs";
import { expect, test } from "vitest";
import { format, LANGUAGES, languageOf, messagesFor, SHARED_WITH_ENGLISH, STRINGS, stringsFor, TABLES, type Strings } from "./strings";

const site = JSON.parse(readFileSync(new URL("../../../website/src/languages.json", import.meta.url), "utf8")) as {
  code: string;
  dir: string;
}[];
const nlsOf = (suffix: string) => new URL(`../package.nls${suffix}.json`, import.meta.url);
const NLS_SUFFIX: Record<string, string> = { zh: "zh-cn", pt: "pt-br" };
const LIMIT: Record<string, number> = { panelTitle: 40, viewContainerTitle: 40, tabTitle: 40, openInTabTitle: 60, emptyBundle: 120 };
const limitOf = (key: string): number => LIMIT[key] ?? (key === "containerNoRagon" ? 260 : 200);
/** Words that must survive translation byte for byte: the setting name and the product name. */
const KEEP: Record<string, string[]> = { executableMustBeAbsolute: ["ragon.executable", "~"], executableNotRunnable: ["ragon.executable"] };

type Issue = { key: string; issue: "missing" | "unknown" | "invalid" | "empty" | "placeholders" | "too-long" | "untranslated" };

/** One language row checked against English: keys, empty values, placeholders, length, untranslated copies. */
function checkRow(language: string, row: Record<string, unknown>): Issue[] {
  const issues: Issue[] = [];
  const names = (s: string) => [...s.matchAll(/\{([A-Za-z][A-Za-z0-9_]*)\}/g)].map((m) => m[1]).sort().join(",");
  for (const key of Object.keys(row)) if (!Object.hasOwn(STRINGS, key)) issues.push({ key, issue: "unknown" });
  for (const key of Object.keys(STRINGS) as (keyof Strings)[]) {
    if (!Object.hasOwn(row, key)) { issues.push({ key, issue: "missing" }); continue; }
    const value = row[key];
    if (typeof value !== "string") { issues.push({ key, issue: "invalid" }); continue; }
    const text = value.trim();
    if (!text) { issues.push({ key, issue: "empty" }); continue; }
    if (/[{}]/.test(text.replace(/\{[A-Za-z][A-Za-z0-9_]*\}/g, "")) || names(text) !== names(STRINGS[key])) issues.push({ key, issue: "placeholders" });
    if (Array.from(text).length > limitOf(key)) issues.push({ key, issue: "too-long" });
    if ((KEEP[key] ?? []).some((word) => !text.includes(word))) issues.push({ key, issue: "placeholders" });
    if (language !== "en" && text === STRINGS[key] && !SHARED_WITH_ENGLISH.includes(key)) issues.push({ key, issue: "untranslated" });
  }
  return issues;
}

test("the language set is the site's, in the site's order, 20 of them", () => {
  expect([...LANGUAGES]).toEqual(site.map((l) => l.code));
  expect(LANGUAGES).toHaveLength(20);
});

test("every language file is shipped, checked, and the folder holds no other", () => {
  const files = readdirSync(new URL("./i18n/", import.meta.url)).sort();
  expect(files).toEqual([...LANGUAGES].map((c) => `${c}.json`).sort());
  for (const code of LANGUAGES) {
    const row = JSON.parse(readFileSync(new URL(`./i18n/${code}.json`, import.meta.url), "utf8"));
    expect(row, code).toEqual(TABLES[code]);
    expect(checkRow(code, row), code).toEqual([]);
  }
  expect(TABLES.en).toEqual(STRINGS);
});

test("the manifest's translation files carry the same text as the language files", () => {
  const en = JSON.parse(readFileSync(nlsOf(""), "utf8"));
  const keys = Object.keys(en).sort();
  for (const code of LANGUAGES) {
    const path = nlsOf(code === "en" ? "" : `.${NLS_SUFFIX[code] ?? code}`);
    expect(existsSync(path), code).toBe(true);
    const nls = JSON.parse(readFileSync(path, "utf8"));
    expect(Object.keys(nls).sort(), code).toEqual(keys);
    expect(nls, code).toEqual({
      "ragon.viewContainerTitle": TABLES[code].viewContainerTitle,
      "ragon.panelTitle": TABLES[code].panelTitle,
      "ragon.openInTab": TABLES[code].openInTabTitle,
      "ragon.acceptDiff": TABLES[code].acceptDiffTitle,
      "ragon.acceptDiffShort": TABLES[code].acceptDiffShortTitle,
      "ragon.declineDiff": TABLES[code].declineDiffTitle,
      "ragon.declineDiffShort": TABLES[code].declineDiffShortTitle,
      "ragon.reviewChanges": TABLES[code].reviewChangesTitle,
      "ragon.undoTurnChanges": TABLES[code].undoTurnChangesTitle,
    });
  }
});

test("the right-to-left languages are the site's", () => {
  expect(site.filter((l) => l.dir === "rtl").map((l) => l.code)).toEqual(["ar", "ur"]);
});

test("the check fails a planted gap, blank, copy, placeholder and overlong value", () => {
  const good = { ...TABLES.de };
  const missing: Record<string, unknown> = { ...good };
  delete missing.emptyBundle;
  expect(checkRow("de", missing)).toEqual([{ key: "emptyBundle", issue: "missing" }]);
  expect(checkRow("de", { ...good, extra: "x" })).toEqual([{ key: "extra", issue: "unknown" }]);
  expect(checkRow("de", { ...good, tabTitle: "  " })).toEqual([{ key: "tabTitle", issue: "empty" }]);
  expect(checkRow("de", { ...good, tabTitle: 3 })).toEqual([{ key: "tabTitle", issue: "invalid" }]);
  expect(checkRow("de", { ...good, emptyBundle: STRINGS.emptyBundle })).toEqual([{ key: "emptyBundle", issue: "untranslated" }]);
  expect(checkRow("de", { ...good, emptyBundle: "Ragon {x}" })).toEqual([{ key: "emptyBundle", issue: "placeholders" }]);
  expect(checkRow("de", { ...good, openInTabTitle: "x".repeat(61) })).toEqual([{ key: "openInTabTitle", issue: "too-long" }]);
  expect(checkRow("de", { ...good, panelTitle: "Ragon" })).toEqual([]);
});

test("the editor's language ids select a file, English otherwise", () => {
  expect(languageOf("de")).toBe("de");
  expect(languageOf("pt-br")).toBe("pt");
  expect(languageOf("zh-TW")).toBe("zh");
  expect(languageOf("fr_CA")).toBe("fr");
  expect(languageOf("xx")).toBe("en");
  expect(languageOf(undefined)).toBe("en");
  expect(stringsFor("ja").emptyBundle).toBe("Ragon を読み込み中です。");
});

test("the 23 operational messages are in all 20 languages, not English-only", () => {
  const added = Object.keys(STRINGS).filter((key) => !["panelTitle", "viewContainerTitle", "openInTabTitle", "tabTitle", "emptyBundle"].includes(key));
  expect(added.length).toBeGreaterThanOrEqual(23);
  for (const code of LANGUAGES.filter((c) => c !== "en")) {
    for (const key of added) expect(TABLES[code][key as keyof Strings], `${code}.${key}`).not.toBe(STRINGS[key as keyof typeof STRINGS]);
  }
});

test("english messages read as the English-only block did", () => {
  const m = messagesFor("en");
  expect(m.saveOrRevertFirst("a.ts")).toBe("Save or revert a.ts first");
  expect(m.dirtyBufferChangedOnDisk(["a.ts"])).toBe("Ragon updated a.ts on disk while the editor has unsaved edits. Your unsaved buffer was kept.");
  expect(m.dirtyBufferChangedOnDisk(["a.ts", "b.ts"])).toBe("Ragon updated a.ts, b.ts on disk while the editor has unsaved edits. Your unsaved buffers were kept.");
  expect(m.compareDirtyTitle("a.ts")).toBe("a.ts (Unsaved Buffer ↔ Disk)");
  expect(m.proposedDiffTitle("a.ts")).toBe("a.ts (Proposed by Ragon)");
  expect(m.completedDiffTitle("a.ts")).toBe("a.ts (Before ↔ After)");
  expect(m.turnDiffTitle(1)).toBe("Ragon: Turn changes (1 file)");
  expect(m.turnDiffTitle(3)).toBe("Ragon: Turn changes (3 files)");
  expect(m.undoSkippedNote(["a.ts"])).toBe("Skipped a.ts because it was modified since this turn.");
  expect(m.undoSkippedNote(["a.ts", "b.ts"])).toBe("Skipped a.ts, b.ts because they were modified since this turn.");
  expect(m.undoSkippedNote([{ path: "a.ts", reason: "file has unsaved editor edits" }])).toBe("Skipped a.ts because it has unsaved editor edits.");
  expect(m.undoSkippedNote([{ path: "a.ts", reason: "path targets .git internals" }])).toBe("Skipped a.ts because its path was refused (path targets .git internals).");
  expect(m.undoSkippedNote([{ path: "a.ts", reason: "path is outside the workspace" }, { path: "b.ts", reason: "path targets .git internals" }])).toBe(
    "Skipped a.ts (outside workspace), b.ts (path targets .git internals) because their paths were refused.",
  );
  expect(m.undoSkippedNote([{ path: "a.ts", reason: "ambiguous hunk" }, { path: "b.ts", reason: "file has unsaved editor edits" }])).toBe(
    "Skipped a.ts (ambiguous context hunk), b.ts (has unsaved editor edits).",
  );
});

test("Portuguese localizes a .git refusal on its own, among refusals, and among mixed skips", () => {
  const { undoSkippedNote } = messagesFor("pt-br");
  const git = { path: "a.ts", reason: "path targets .git internals" };
  expect(undoSkippedNote([git])).toBe(
    "a.ts foi ignorado porque seu caminho foi recusado (o caminho aponta para arquivos internos de .git).",
  );
  expect(undoSkippedNote([git, { path: "b.ts", reason: "path is outside the workspace" }])).toBe(
    "a.ts (o caminho aponta para arquivos internos de .git), b.ts (fora do espaço de trabalho) foram ignorados porque seus caminhos foram recusados.",
  );
  expect(undoSkippedNote([git, { path: "b.ts", reason: "file has unsaved editor edits" }])).toBe(
    "a.ts (o caminho aponta para arquivos internos de .git), b.ts (tem edições não salvas no editor) foram ignorados.",
  );
});

test("every language fills every placeholder of every message and keeps the setting name", () => {
  for (const code of LANGUAGES) {
    const m = messagesFor(code);
    const out = [
      m.saveOrRevertFirst("f.ts"), m.dirtyBufferChangedOnDisk(["f.ts"]), m.dirtyBufferChangedOnDisk(["f.ts", "g.ts"]), m.compareDirtyTitle("f.ts"),
      m.proposedDiffTitle("f.ts"), m.completedDiffTitle("f.ts"), m.turnDiffTitle(1), m.turnDiffTitle(4),
      ...["file has unsaved editor edits", "a symbolic link", "path targets .git internals", "ambiguous hunk", "changed"].flatMap((reason) => [
        m.undoSkippedNote([{ path: "f.ts", reason }]), m.undoSkippedNote([{ path: "f.ts", reason }, { path: "g.ts", reason }]),
      ]),
      m.undoSkippedNote([{ path: "f.ts", reason: "changed" }, { path: "g.ts", reason: "a symbolic link" }]),
    ];
    for (const text of out) expect(text, code).not.toMatch(/[{}]/);
    expect(m.dirtyBufferChangedOnDisk(["f.ts", "g.ts"]), code).toContain("f.ts, g.ts");
    expect(m.turnDiffTitle(4), code).toContain("4");
    expect(m.executableNotRunnable, code).toContain("ragon.executable");
  }
});

test("format leaves an unknown placeholder as written", () => {
  expect(format("a {x} b {y}", { x: 1 })).toBe("a 1 b {y}");
});
