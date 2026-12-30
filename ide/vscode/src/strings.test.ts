import { existsSync, readFileSync, readdirSync } from "node:fs";
import { expect, test } from "vitest";
import { fillText, LANGUAGES, languageOf, SHARED_WITH_ENGLISH, STRINGS, stringsFor, TABLES, type Strings } from "./strings";

const site = JSON.parse(readFileSync(new URL("../../../website/src/languages.json", import.meta.url), "utf8")) as {
  code: string;
  dir: string;
}[];
const nlsOf = (suffix: string) => new URL(`../package.nls${suffix}.json`, import.meta.url);
const LIMIT: Record<string, number> = { panelTitle: 40, viewContainerTitle: 40, tabTitle: 40, openInTabTitle: 60, emptyBundle: 120, notInstalled: 120, noAskThreads: 180, noPrompt: 120, unsupportedMessage: 120, description: 180, executableMustBeAbsolute: 120, executableNotRunnable: 120, executableSetting: 320,
  openNativeDiffTitle: 60, undoTurnTitle: 60, nativeDiffAll: 60, nativeDiffProposed: 40, nativeDiffCompleted: 60, nativeDiffUnavailable: 200, nativeDiffUnread: 200, nativeUndoUnavailable: 120, nativeUndoTurn: 60, nativeUndoDetail: 320, nativeUndoConfirm: 40, nativeUndoFailed: 200, nativeUndoSkipped: 60, nativeUndoIncomplete: 60, nativeUndoUnsafePath: 120, nativeUndoUnverified: 120, nativeUndoReplaced: 120, nativeUndoMaybeReplaced: 120, nativeUndoLinked: 120, nativeUndoLineEndings: 200, nativeUndoInterrupted: 120, nativeUndoChanged: 60, nativeUndoEditor: 120, nativeUndoDirty: 60, nativeUndoAutoSave: 60, approvalDirty: 80, approvalGone: 200, approvalNotOffered: 200, approvalUnshown: 200, approvalPartial: 200, approvalAirgapped: 200, approvalReplaced: 200, approvalAccept: 40, approvalDecline: 40, dirtyLanded: 200, dirtyCompare: 40, dirtyCompareTitle: 120, approvalOver: 160, approvalNotRunning: 160 };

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
    if (Array.from(text).length > LIMIT[key]) issues.push({ key, issue: "too-long" });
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
  const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  expect(manifest.description).toBe("%ragon.description%");
  expect(manifest.contributes.configuration.properties["ragon.executable"].markdownDescription).toBe("%ragon.executableSetting%");
  const keys = Object.keys(en).sort();
  // Every command's title is translated, and every reference has its text.
  const titles = manifest.contributes.commands.map((command: { title: string }) => command.title);
  for (const title of titles) expect(keys, title).toContain(/^%(.+)%$/.exec(title)?.[1]);
  for (const code of LANGUAGES) {
    const path = nlsOf(code === "en" ? "" : `.${code}`);
    expect(existsSync(path), code).toBe(true);
    const nls = JSON.parse(readFileSync(path, "utf8"));
    expect(Object.keys(nls).sort(), code).toEqual(keys);
    expect(nls, code).toEqual({
      "ragon.description": TABLES[code].description,
      "ragon.viewContainerTitle": TABLES[code].viewContainerTitle,
      "ragon.panelTitle": TABLES[code].panelTitle,
      "ragon.openInTab": TABLES[code].openInTabTitle,
      "ragon.addFileToThread": TABLES[code].addFileToThreadTitle,
      "ragon.addSelection": TABLES[code].addSelectionTitle,
      "ragon.executableSetting": TABLES[code].executableSetting,
      "ragon.openNativeDiff": TABLES[code].openNativeDiffTitle,
      "ragon.undoTurnChanges": TABLES[code].undoTurnTitle,
      "ragon.acceptDiff": TABLES[code].approvalAccept,
      "ragon.declineDiff": TABLES[code].approvalDecline,
    });
  }
});

/** VS Code's catalog lookup for a manifest: the exact id, then its base, then English. */
function manifestCatalog(id: string): Record<string, string> {
  const found = [`.${id}`, `.${id.split("-")[0]}`, ""].map(nlsOf).find((path) => existsSync(path));
  return JSON.parse(readFileSync(found!, "utf8"));
}

test("a regional language id reads the same language in the manifest and in the panel", () => {
  for (const [id, code] of [["zh-cn", "zh"], ["zh-tw", "zh"], ["pt-br", "pt"], ["pt-pt", "pt"], ["de", "de"], ["xx", "en"]] as const) {
    expect(languageOf(id), id).toBe(code);
    const nls = manifestCatalog(id);
    expect(nls["ragon.openInTab"], id).toBe(stringsFor(id).openInTabTitle);
    expect(nls["ragon.executableSetting"], id).toBe(stringsFor(id).executableSetting);
    expect(nls["ragon.description"], id).toBe(stringsFor(id).description);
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

test("a value put into a text is never read as a placeholder, and an unknown placeholder stays", () => {
  expect(fillText("{file} in {folder}, {other}", { file: "{folder} $&", folder: "a" })).toBe("{folder} $& in a, {other}");
});
