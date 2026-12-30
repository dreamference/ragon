/**
 * Editor context: the collector and the exact renderer.
 *
 * The app-server protocol has no context field, so the editor's context travels as text at the
 * head of the user's message, in the format Codex's own clients use (spec §4.1). The headings, the
 * caps and the request delimiter are Codex's byte for byte. The one Ragon addition is the
 * `## Diagnostics:` section (N1), placed after the open tabs and before the delimiter.
 *
 * Everything here is pure: the editor API arrives through the structural types below, so the
 * tests need no editor.
 */

import * as fs from "node:fs";
import * as nodePath from "node:path";

export const MAX_SELECTION_CHARS = 40_000;
export const MAX_OPEN_TABS = 100;
export const MAX_SELECTION_RANGES = 256;
export const MAX_OPEN_TABS_BYTES = 20_000;
export const MAX_DIAGNOSTIC_LINES = 50;
export const MAX_DIAGNOSTIC_CHARS = 8_000;

export const CONTEXT_HEADER = "# Context from my IDE setup:";
export const REQUEST_DELIMITER = "## My request for Codex:";

/** A 0-based position, as the editor reports it. */
export interface Position {
  line: number;
  character: number;
}
export interface Range {
  start: Position;
  end: Position;
}
export interface FileDescriptor {
  label: string;
  path: string;
}
export interface ActiveFile {
  descriptor: FileDescriptor;
  /** The primary selection. */
  selection: Range;
  /** The text of the primary selection ("" when it is empty). */
  activeSelectionContent: string;
  /** Every selection; empty means only `selection` counts. */
  selections: Range[];
}
export type Severity = "error" | "warning";
export interface DiagnosticLine {
  path: string;
  /** 0-based, printed 1-based. */
  line: number;
  character: number;
  severity: Severity;
  source: string;
  message: string;
}
export interface IdeContext {
  activeFile: ActiveFile | null;
  openTabs: FileDescriptor[];
  diagnostics: DiagnosticLine[];
}

const encoder = new TextEncoder();
const byteLength = (text: string): number => encoder.encode(text).length;

function emptyRange(range: Range): boolean {
  return range.start.line === range.end.line && range.start.character === range.end.character;
}

/** The first `max` characters (code points, as Codex counts them), or null when the text fits. */
export function truncateChars(text: string, max: number): string | null {
  let count = 0;
  for (let index = 0; index < text.length; ) {
    if (count === max) return text.slice(0, index);
    index += text.codePointAt(index)! > 0xffff ? 2 : 1;
    count += 1;
  }
  return null;
}

function renderRanges(active: ActiveFile): string {
  const source = active.selections.length === 0 ? [active.selection] : active.selections;
  const ranges = source.filter((range) => !emptyRange(range));
  if (ranges.length === 0) return "";
  if (!(active.activeSelectionContent === "" || ranges.length > 1)) return "";
  let out = ranges.length === 1 ? "\n## Active selection range:\n" : "\n## Active selection ranges:\n";
  for (const range of ranges) {
    out += `- ${active.descriptor.path}: line ${range.start.line + 1}, column ${range.start.character + 1} to line ${range.end.line + 1}, column ${range.end.character + 1}\n`;
  }
  return out;
}

function renderSelection(active: ActiveFile): string {
  if (active.activeSelectionContent === "") return "";
  const cut = truncateChars(active.activeSelectionContent, MAX_SELECTION_CHARS);
  const body = cut === null ? active.activeSelectionContent : `${cut}\n[Selection truncated to ${MAX_SELECTION_CHARS} characters.]\n`;
  return `\n## Active selection of the file:\n${body}`;
}

function renderTabs(tabs: FileDescriptor[]): string {
  if (tabs.length === 0) return "";
  let out = "\n## Open tabs:\n";
  let rendered = 0;
  let bytes = 0;
  for (const tab of tabs) {
    if (rendered >= MAX_OPEN_TABS) break;
    const line = `- ${tab.label}: ${tab.path}\n`;
    if (bytes + byteLength(line) > MAX_OPEN_TABS_BYTES) break;
    out += line;
    rendered += 1;
    bytes += byteLength(line);
  }
  const omitted = tabs.length - rendered;
  if (omitted > 0) out += `[${omitted} open tabs omitted.]\n`;
  return out;
}

/** N1: errors first, at most 50 lines and 8,000 characters. */
function renderDiagnostics(diagnostics: DiagnosticLine[]): string {
  if (diagnostics.length === 0) return "";
  const ordered = [...diagnostics.filter((d) => d.severity === "error"), ...diagnostics.filter((d) => d.severity === "warning")];
  let out = "\n## Diagnostics:\n";
  let rendered = 0;
  let chars = 0;
  for (const d of ordered) {
    const source = d.source === "" ? "" : ` ${d.source}`;
    const message = d.message.replace(/\s*\r?\n\s*/g, " ").trim();
    const line = `- ${d.path}:${d.line + 1}:${d.character + 1} ${d.severity}${source}: ${message}\n`;
    const length = Array.from(line).length;
    if (rendered >= MAX_DIAGNOSTIC_LINES || chars + length > MAX_DIAGNOSTIC_CHARS) break;
    out += line;
    rendered += 1;
    chars += length;
  }
  const omitted = ordered.length - rendered;
  if (omitted > 0) out += `[${omitted} diagnostics omitted.]\n`;
  return out;
}

/** The context block, or null when there is nothing to say (no editor open). */
export function renderContext(context: IdeContext): string | null {
  let section = "";
  const active = context.activeFile;
  if (active) {
    section += `\n## Active file: ${active.descriptor.path}\n`;
    section += renderRanges(active);
    section += renderSelection(active);
  }
  section += renderTabs(context.openTabs);
  section += renderDiagnostics(context.diagnostics);
  return section === "" ? null : `${CONTEXT_HEADER}\n${section}`;
}

/** The text of the `UserInput::Text` item: the block, the delimiter, then what the user typed. */
export function applyContext(context: IdeContext | null, request: string): string {
  const block = context === null ? null : renderContext(context);
  return block === null ? request : `${block}\n${REQUEST_DELIMITER}\n${request}`;
}

// ---- the collector ---------------------------------------------------------------------------

interface UriLike {
  fsPath: string;
  toString(): string;
}
interface DiagnosticLike {
  severity: number;
  message: string;
  source?: string;
  range: Range;
}
interface EditorLike {
  document: {
    uri: UriLike;
    getText(range?: Range): string;
    offsetAt(position: Position): number;
    positionAt?(offset: number): Position;
  };
  selection: Range;
  selections: readonly Range[];
}

/** The slice of the editor API the collector reads. */
export interface EditorApi {
  /** The editor's own class: its documents refuse to read a plain object of the same shape. */
  Range: new (startLine: number, startCharacter: number, endLine: number, endCharacter: number) => Range;
  window: {
    activeTextEditor?: EditorLike;
    visibleTextEditors?: readonly EditorLike[];
    tabGroups: { all: readonly { tabs: readonly { label: string; input?: unknown }[] }[] };
  };
  languages: { getDiagnostics(uri: UriLike): readonly DiagnosticLike[] };
  workspace: {
    asRelativePath(uri: UriLike, includeWorkspaceFolder?: boolean): string;
    workspaceFolders?: readonly { uri: UriLike }[];
    getWorkspaceFolder(uri: UriLike): { uri: UriLike } | undefined;
  };
}

const SEVERITY: Record<number, Severity | undefined> = { 0: "error", 1: "warning" };

function tabUri(input: unknown): UriLike | null {
  const uri = (input as { uri?: UriLike } | undefined)?.uri;
  return uri && typeof uri.fsPath === "string" ? uri : null;
}

const nativeRealpath: (p: string) => string =
  typeof fs.realpathSync.native === "function" ? fs.realpathSync.native : fs.realpathSync;

/**
 * Resolves symlinks (such as macOS `/tmp` -> `/private/tmp`) and on-disk filesystem casing
 * (case-insensitive APFS) across the deepest existing prefix of `p`, falling back to lexical
 * resolution for synthetic or not-yet-created path tails.
 */
export function canonicalPath(p: string): string {
  const resolved = nodePath.resolve(p);
  let current = resolved;
  const tail: string[] = [];
  for (;;) {
    try {
      const base = nativeRealpath(current);
      return tail.length === 0 ? base : nodePath.join(base, ...tail.reverse());
    } catch {
      const parent = nodePath.dirname(current);
      if (parent === current) return resolved;
      tail.push(nodePath.basename(current));
      current = parent;
    }
  }
}

/** True when `file` is `root` or lies under it, compared as canonical paths. */
export function pathInside(file: unknown, root: string): boolean {
  if (typeof file !== "string" || file === "" || root === "") return false;
  const base = canonicalPath(root);
  const target = canonicalPath(file);
  return target === base || target.startsWith(base.endsWith(nodePath.sep) ? base : base + nodePath.sep);
}

/** Reads the editor and builds Codex's data model, plus the diagnostics of N1. */
export function collectContext(api: EditorApi): IdeContext;
export function collectContext(api: EditorApi, root: string, diagnostics?: boolean): IdeContext | null;
export function collectContext(api: EditorApi, root?: string, includeDiagnostics = true): IdeContext | null {
  const relative = (uri: UriLike) => api.workspace.asRelativePath(uri, false);
  let folderId: string | undefined;
  if (root !== undefined) {
    // The TUI supplies a filesystem path. It cannot disambiguate URI schemes or authorities.
    const wanted = canonicalPath(root);
    const matches = api.workspace.workspaceFolders?.filter(f => f.uri.fsPath !== "" && canonicalPath(f.uri.fsPath) === wanted);
    if (matches?.length !== 1) return null;
    folderId = matches[0].uri.toString();
  }
  const inRoot = (uri: UriLike) => root === undefined ||
    (pathInside(uri.fsPath, root) && api.workspace.getWorkspaceFolder(uri)?.uri.toString() === folderId);
  const editor = api.window.activeTextEditor && inRoot(api.window.activeTextEditor.document.uri) ? api.window.activeTextEditor : undefined;
  let activeFile: ActiveFile | null = null;
  if (editor) {
    const path = relative(editor.document.uri);
    const { document, selection } = editor;
    let read = selection;
    if (root !== undefined) {
      // Bound the read before asking the document to materialize the selection. Two UTF-16
      // units per code point allow a full selection of astral characters.
      if (editor.selections.length > MAX_SELECTION_RANGES || path.length > MAX_OPEN_TABS_BYTES) return null;
      const { start, end } = selection;
      const limit = MAX_SELECTION_CHARS * 2;
      const upTo = (last: Position) => new api.Range(start.line, start.character, last.line, last.character);
      if (start.line === end.line) {
        if (end.character - start.character > limit) read = upTo({ line: start.line, character: start.character + limit });
      } else {
        const first = document.offsetAt(start);
        if (document.offsetAt(end) - first > limit) {
          if (!document.positionAt) return null;
          read = upTo(document.positionAt(first + limit));
        }
      }
    }
    const content = emptyRange(read) ? "" : document.getText(read);
    activeFile = {
      descriptor: { label: path.split("/").pop() ?? path, path },
      selection: editor.selection,
      // The bounded read can end halfway through an astral character.
      activeSelectionContent: read === selection ? content : content.replace(/[\uD800-\uDBFF]$/, ""),
      selections: [...editor.selections],
    };
  }

  const openTabs: FileDescriptor[] = [];
  const seen = new Set<string>();
  let tabBytes = 0;
  tabs: for (const group of api.window.tabGroups.all) {
    for (const tab of group.tabs) {
      const uri = tabUri(tab.input);
      if (!uri || !inRoot(uri)) continue;
      const path = relative(uri);
      if (seen.has(path)) continue;
      if (root !== undefined) {
        if (openTabs.length >= MAX_OPEN_TABS || path.length + tab.label.length > MAX_OPEN_TABS_BYTES) break tabs;
        tabBytes += byteLength(`- ${tab.label}: ${path}\n`);
        if (tabBytes > MAX_OPEN_TABS_BYTES) break tabs;
      }
      seen.add(path);
      openTabs.push({ label: tab.label, path });
    }
  }

  if (!includeDiagnostics) return { activeFile, openTabs, diagnostics: [] };

  const sources: EditorLike[] = [];
  if (editor) sources.push(editor);
  for (const visible of api.window.visibleTextEditors ?? []) {
    if (visible !== editor && inRoot(visible.document.uri) && visible.selections.some((range) => !emptyRange(range))) sources.push(visible);
  }
  const diagnostics: DiagnosticLine[] = [];
  const done = new Set<string>();
  for (const source of sources) {
    const key = source.document.uri.toString();
    if (done.has(key)) continue;
    done.add(key);
    const path = relative(source.document.uri);
    for (const d of api.languages.getDiagnostics(source.document.uri)) {
      const severity = SEVERITY[d.severity];
      if (severity) diagnostics.push({ path, line: d.range.start.line, character: d.range.start.character, severity, source: d.source ?? "", message: d.message });
    }
  }
  return { activeFile, openTabs, diagnostics };
}
