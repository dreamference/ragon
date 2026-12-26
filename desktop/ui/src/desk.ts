// The plain Work view for desk tasks (specs/DREAMFERENCE_RAGON_DESK_WORK.md §6.1, §6.2): the folder
// test (shared as one list with the launcher's PATH rule), the per-folder header switch, the default
// `~/Documents/Ragon/` folder, the filtered file list with New / Changed / Removed marks, the file
// the turn last produced with its rendered check pages, and the task's steps in plain words. Pure
// helpers plus an RpcClient session so scripted-server tests run in Node without a browser.

import { plainPath } from "./ask";
import { changeOperation } from "./diff";
import { joinPath, parentOf, resolvedPath, treeEntries } from "./files";
import type { CommandExecResponse } from "./protocol/v2/CommandExecResponse";
import type { FsReadDirectoryEntry } from "./protocol/v2/FsReadDirectoryEntry";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import type { RpcClient } from "./rpc";
import type { TurnView } from "./store";
import { baseName } from "./tabs";
import type { Listen } from "./turns";

export type FolderViewMode = "code" | "files";

const isWindowsPath = (path: string) => /^([A-Za-z]:[\\/]|\\\\)/.test(path);

/** Normalises a folder path for the per-folder view preference; a Windows path is spelled with backslashes and without the verbatim prefix, as git spells it. */
export function folderViewKey(named: string): string {
  const cwd = plainPath(named);
  const trimmed = cwd.trim();
  if (/^[\\/]+$/.test(trimmed)) return "/";
  const spelled = isWindowsPath(trimmed) ? trimmed.replaceAll("/", "\\") : trimmed;
  if (/^[A-Za-z]:\\+$/.test(spelled)) return `${spelled.slice(0, 2)}\\`;
  return spelled.replace(/[\\/]+$/, "");
}

/** Whether a Windows folder name is an 8.3 short name (`DOCUME~1`, `PROGRA~1.TXT`): up to six characters, `~`, digits, an optional short extension. */
const shortSegment = (segment: string) => /^[^~\\/]{1,6}~\d+(\.[^.\\/]{0,3})?$/.test(segment);

/**
 * Whether two Windows names, split at `\`, can be one folder when a segment is an 8.3 short name: same drive, or same server and
 * share, and every directory segment equal (ignoring case) or short on either side. The disk is asked about such names
 * (`sameFolders`), and a name on another drive or on a network share must never be asked, so opening a local folder never makes
 * the program look at a network path (tracker #2561).
 */
function sameShortSpelling(parts: readonly string[], names: readonly string[]): boolean {
  if (parts.length !== names.length) return false;
  const unc = parts[0] === "" && parts[1] === "";
  if (unc !== (names[0] === "" && names[1] === "")) return false;
  // The root is `\\server\share` or the drive; it needs no short name and must match whole.
  const root = unc ? 4 : 1;
  if (parts.length < root) return false;
  for (let i = 0; i < root; i++) if (parts[i].toLowerCase() !== names[i].toLowerCase()) return false;
  if (unc && (parts[2] === "" || parts[3] === "")) return false;
  if (!unc && !/^[A-Za-z]:$/.test(parts[0])) return false;
  let short = false;
  for (let i = root; i < parts.length; i++) {
    if (parts[i] === "" || names[i] === "") return false;
    if (parts[i].toLowerCase() === names[i].toLowerCase()) continue;
    if (!shortSegment(parts[i]) && !shortSegment(names[i])) return false;
    short = true;
  }
  return short;
}

/**
 * The saved names that may be `cwd` under another spelling, on Windows: those that differ in case only, and, when either name
 * has an 8.3 short segment, those with the same number of segments. Most folders there do not tell names apart by case, but one
 * can be set to (tracker #2803), and only the disk knows what a short name stands for (tracker #2561), so only the main process
 * can say whether such a name is this folder (`sameFolders`).
 */
export function otherSpellings(cwd: string, saved: Record<string, unknown>): string[] {
  const key = folderViewKey(cwd);
  if (!isWindowsPath(key)) return [];
  const parts = key.split("\\");
  return Object.keys(saved).filter((name) => {
    const other = folderViewKey(name);
    if (other === key || !isWindowsPath(other)) return false;
    if (other.toLowerCase() === key.toLowerCase()) return true;
    const names = other.split("\\");
    return sameShortSpelling(parts, names);
  });
}

/** The saved choice for `cwd`: under its own name, else under another spelling of it or one of `same`, the names known to be this folder. */
function savedChoice(cwd: string, saved: Record<string, unknown> | undefined, same: readonly string[]): unknown {
  if (!saved) return undefined;
  const key = folderViewKey(cwd);
  if (key in saved) return saved[key];
  const own = Object.entries(saved).find(([name]) => folderViewKey(name) === key) ?? Object.entries(saved).find(([name]) => same.includes(name));
  if (own) return own[1];
  return undefined;
}

/**
 * Which Work view shows for `cwd` (DK-4): the saved choice for that folder if any, else the normal
 * Work view for every folder. Upstream has no folder-driven view switch (docs/dev/desk-view-upstream.md),
 * so nothing switches automatically; only the per-folder header switch changes the view.
 */
export function folderViewMode(
  cwd: string | null | undefined,
  saved: Record<string, unknown> | undefined,
  same: readonly string[] = [],
): FolderViewMode {
  if (!cwd || !cwd.trim()) return "code";
  const picked = savedChoice(cwd, saved, same);
  if (picked === "code" || picked === "files") return picked;
  return "code";
}

/**
 * The thread-opening field that tells the policy which way the header switch is set for this folder
 * (`deskView`, read and removed by the policy), so the desk environment's PATH follows the choice
 * (§6.1). Empty when the user has not chosen: the folder test decides.
 */
export function deskViewField(cwd: string | null | undefined, saved: Record<string, unknown> | undefined, same: readonly string[] = []): { deskView?: "code" | "files" } {
  if (!cwd || !cwd.trim()) return {};
  const picked = savedChoice(cwd, saved, same);
  return picked === "code" || picked === "files" ? { deskView: picked } : {};
}

/** Updates the saved per-folder view map with `mode` for `cwd`. */
export function withFolderView(
  saved: Record<string, FolderViewMode>,
  cwd: string,
  mode: FolderViewMode,
  same: readonly string[] = [],
): Record<string, FolderViewMode> {
  const key = folderViewKey(cwd);
  const others = Object.entries(saved).filter(([name]) => folderViewKey(name) !== key && !same.includes(name));
  return { ...Object.fromEntries(others), [key]: mode };
}

export const DEFAULT_DESK_FOLDER_LABEL = "~/Documents/Ragon/";

/** Create the default after the user picks it. Both commands use fixed arguments relative to home. */
export async function ensureDeskFolder(client: RpcClient, home: string): Promise<string> {
  const windows = /^[A-Za-z]:[\\/]/.test(home) || home.startsWith("\\\\");
  // As git spells it on Windows: the folder is looked up among the roots git names.
  const target = windows ? joinPath(home, "Documents/Ragon").replaceAll("/", "\\") : joinPath(home, "Documents/Ragon");
  try {
    await client.request("fs/readDirectory", { path: target });
    return target;
  } catch {
    // The creation command also reports permission errors.
  }
  const result = (await client.request("command/exec", {
    command: windows ? ["cmd.exe", "/d", "/c", "mkdir", "Documents\\Ragon"] : ["mkdir", "-p", "Documents/Ragon"],
    cwd: home,
    sandboxPolicy: {
      type: "workspaceWrite",
      writableRoots: [],
      networkAccess: false,
      excludeTmpdirEnvVar: true,
      excludeSlashTmp: true,
    },
  })) as CommandExecResponse;
  // Another window may have created the directory while this request was running.
  try {
    await client.request("fs/readDirectory", { path: target });
  } catch {
    throw new Error(result.stderr.trim() || "Could not open the default task folder.");
  }
  return target;
}

/** Extensions shown in the plain Files list (§6.2): documents, sheets, slides, PDFs, images, CSV and text. */
export const DESK_FILE_EXTENSIONS = new Set([
  // Documents
  "doc", "docx", "odt", "rtf", "md", "markdown", "mdx", "tex", "html", "htm",
  // Sheets and tables
  "xls", "xlsx", "ods", "csv", "tsv",
  // Slides
  "ppt", "pptx", "odp",
  // PDFs
  "pdf",
  // Images
  "png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "svg",
  // Text
  "txt", "log", "json", "yaml", "yml", "xml", "eml",
]);

/** Whether a file belongs in the plain Files list (§6.2). */
export function isDeskFile(pathOrName: string): boolean {
  const name = baseName(pathOrName);
  if (!name || name.startsWith(".") || name.startsWith("~$")) return false;
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return false;
  return DESK_FILE_EXTENSIONS.has(name.slice(dot + 1).toLowerCase());
}

function deskPath(root: string | null, path: string): string {
  return resolvedPath(root, path).replace(/\\/g, "/").replace(/\/\.\//g, "/");
}

export function inTaskFolder(root: string | null, path: string): boolean {
  if (!root) return false;
  const base = deskPath(null, root).replace(/\/+$/, "");
  const target = deskPath(null, path);
  return target.startsWith(`${base}/`) && !target.slice(base.length + 1).split("/").includes("..");
}

function inDeskScratch(root: string | null, path: string): boolean {
  return Boolean(root && inTaskFolder(root, path) && deskPath(null, path).startsWith(joinPath(deskPath(null, root), "tmp/check/")));
}

function visibleDeskFile(root: string | null, path: string): boolean {
  if (!root || !inTaskFolder(root, path) || !isDeskFile(path) || inDeskScratch(root, path)) return false;
  const relative = deskPath(null, path).slice(deskPath(null, root).replace(/\/+$/, "").length + 1);
  return !relative.split("/").some((part) => part.startsWith("."));
}

export type DeskFileMark = "new" | "changed" | "removed";

/** Plain words for file marks (§6.2). */
export const DESK_MARK_WORDS: Record<DeskFileMark, string> = {
  new: "New",
  changed: "Changed",
  removed: "Removed",
};

export interface DeskFileEntry {
  path: string;
  name: string;
  isDirectory: boolean;
  mark: DeskFileMark | null;
}

function unquote(token: string): string {
  return token.replace(/^["']|["']$/g, "").replace(/[);,]+$/, "");
}

/** Desk files named in a shell command, in the order they appear. */
function mentionedDeskFiles(command: string, cwd: string | null): string[] {
  const found: string[] = [];
  const seen = new Set<string>();
  const pattern = /"([^"\n]+)"|'([^'\n]+)'|([^\s"'();|&<>]+)/g;
  for (const match of command.matchAll(pattern)) {
    const raw = unquote(match[1] ?? match[2] ?? match[3] ?? "");
    if (!raw || raw.startsWith("-") || /^[a-z]+:\/\//i.test(raw)) continue;
    if (!isDeskFile(raw)) continue;
    const full = deskPath(cwd, raw);
    if (!visibleDeskFile(cwd, full) || seen.has(full)) continue;
    seen.add(full);
    found.push(full);
  }
  return found;
}

/** Desk files a shell command explicitly writes or creates. */
export function writtenDeskFiles(command: string, cwd: string | null): string[] {
  if (/\bragon\s+desk\s+check\b/.test(command) || /\bragon-docs\s+extract\b/.test(command)) return [];
  if (/^\s*(?:pdftotext|pdfinfo|pdftoppm|pdftocairo|ls|dir|cat|head|tail)\b/.test(command) && !/>/.test(command)) return [];

  const explicit: string[] = [];
  const add = (raw: string | undefined) => {
    if (!raw) return;
    const clean = unquote(raw.trim());
    if (!clean || !isDeskFile(clean)) return;
    const full = deskPath(cwd, clean);
    if (visibleDeskFile(cwd, full) && !explicit.includes(full)) explicit.push(full);
  };

  for (const m of command.matchAll(/\.(?:save|to_excel|to_csv|to_html|to_markdown|to_json|write_file)\(\s*(?:r?["']([^"']+)["'])/g)) add(m[1]);
  for (const m of command.matchAll(/writeFile(?:Sync)?\(\s*(?:\{\s*fileName\s*:\s*)?["']([^"']+)["']/g)) add(m[1]);
  for (const m of command.matchAll(/(?:^|[^0-9>])>{1,2}\s*(?:"([^"]+)"|'([^']+)'|([^\s;|&]+))/g)) add(m[1] ?? m[2] ?? m[3]);
  for (const m of command.matchAll(/\s-o\s+(?:"([^"]+)"|'([^']+)'|([^\s;|&]+))/g)) add(m[1] ?? m[2] ?? m[3]);
  if (explicit.length > 0) return explicit;

  const convert = /\bsoffice\b.*--convert-to\s+([a-z0-9]+)\s+(?:"([^"]+)"|'([^']+)'|(\S+))/i.exec(command);
  if (convert) {
    const ext = convert[1].toLowerCase();
    const src = convert[2] ?? convert[3] ?? convert[4] ?? "";
    const stem = baseName(src).replace(/\.[^.]+$/, "");
    if (stem) add(`${stem}.${ext}`);
    return explicit;
  }

  const copyMove = /^\s*(?:cp|mv)\s+(?:-\S+\s+)*(?:"([^"]+)"|'([^']+)'|(\S+))\s+(?:"([^"]+)"|'([^']+)'|(\S+))/.exec(command);
  if (copyMove) {
    add(copyMove[4] ?? copyMove[5] ?? copyMove[6]);
    return explicit;
  }

  return [];
}

/** Desk files removed by an `rm` command. */
function removedDeskFiles(command: string, cwd: string | null): string[] {
  const match = /^\s*rm\s+(.*)$/.exec(command.trim());
  if (!match) return [];
  return mentionedDeskFiles(match[1], cwd);
}

/** Target file of a `ragon desk check <file>` command, resolved against `cwd`. */
export function checkedDeskFile(command: string, cwd: string | null): string | null {
  const match = /\bragon\s+desk\s+check\s+(?:--\S+\s+)*(?:"([^"]+)"|'([^']+)'|(\S+))/.exec(command);
  const raw = match ? unquote(match[1] ?? match[2] ?? match[3] ?? "") : "";
  if (!raw || !isDeskFile(raw)) return null;
  const path = deskPath(cwd, raw);
  return visibleDeskFile(cwd, path) ? path : null;
}

/**
 * Computes `New`, `Changed`, and `Removed (can be undone)` marks for files in `cwd` from the
 * chat's turns and, when known, the folder's baseline vs current file sets.
 */
function deskChanges(
  root: string,
  turns: readonly TurnView[],
  baseline: ReadonlyMap<string, Set<string>>,
  listings: Readonly<Record<string, FsReadDirectoryEntry[]>>,
  touched: ReadonlySet<string>,
): Map<string, DeskFileMark> {
  const marks = new Map<string, DeskFileMark>();
  for (const [dir, entries] of Object.entries(listings)) {
    const before = baseline.get(dir);
    if (!before) continue;
    const after = deskFiles(dir, entries);
    for (const file of after) {
      if (!before.has(file)) marks.set(file, "new");
      else if (touched.has(file)) marks.set(file, "changed");
    }
    for (const file of before) {
      if (!after.has(file)) marks.set(file, "removed");
    }
  }

  for (const turn of turns) {
    for (const item of turn.items) {
      if (item.type === "fileChange" && item.status === "completed") {
        for (const change of item.changes) {
          const path = deskPath(root, change.path);
          if (!visibleDeskFile(root, path)) continue;
          const operation = changeOperation(change);
          if (operation === "delete") marks.set(path, "removed");
          else if (marks.get(path) === "new" || (operation === "add" && !baseline.get(parentOf(path))?.has(path))) {
            marks.set(path, "new");
          }
          else marks.set(path, "changed");
        }
      } else if (item.type === "commandExecution" && item.source !== "userShell" && item.status === "completed" && item.exitCode === 0) {
        for (const path of writtenDeskFiles(item.command, item.cwd)) {
          if (visibleDeskFile(root, path) && listings[parentOf(path)]?.some((entry) => entry.isFile && entry.fileName === baseName(path)) && !marks.has(path)) {
            marks.set(path, "changed");
          }
        }
      }
    }
  }
  return marks;
}

function deskFiles(dir: string, entries: readonly FsReadDirectoryEntry[]): Set<string> {
  return new Set(entries.filter((entry) => entry.isFile && isDeskFile(entry.fileName)).map((entry) => joinPath(dir, entry.fileName)));
}

/**
 * Entries of `dir` filtered and sorted for the plain Files pane (§6.2), with removed files of
 * `dir` appended so the user sees `"Removed (can be undone)"`.
 */
export function deskFileList(
  dir: string,
  entries: readonly FsReadDirectoryEntry[],
  marks: ReadonlyMap<string, DeskFileMark>,
): DeskFileEntry[] {
  const kept: DeskFileEntry[] = [];
  const present = new Set<string>();
  for (const entry of treeEntries([...entries])) {
    if (entry.isDirectory) {
      if (entry.fileName.startsWith(".") || (entry.fileName === "check" && /[\\/]tmp$/.test(dir))) continue;
      const full = joinPath(dir, entry.fileName);
      present.add(full);
      kept.push({ path: full, name: entry.fileName, isDirectory: true, mark: null });
    } else if (entry.isFile && isDeskFile(entry.fileName)) {
      const full = joinPath(dir, entry.fileName);
      present.add(full);
      kept.push({ path: full, name: entry.fileName, isDirectory: false, mark: marks.get(full) === "removed" ? null : marks.get(full) ?? null });
    }
  }
  const cleanDir = deskPath(null, dir).replace(/\/+$/, "") || "/";
  for (const [path, mark] of marks) {
    if (mark !== "removed" || present.has(path)) continue;
    if (parentOf(path) === cleanDir && isDeskFile(path)) {
      kept.push({ path, name: baseName(path), isDirectory: false, mark: "removed" });
    }
  }
  return kept.sort((a, b) => Number(b.isDirectory) - Number(a.isDirectory) || a.name.localeCompare(b.name, undefined, { sensitivity: "base", numeric: true }));
}

function producedPaths(cwd: string, turn: TurnView): string[] {
  return turn.items.flatMap((item) => {
    if (item.type === "fileChange" && item.status === "completed") {
      return item.changes.filter((change) => changeOperation(change) !== "delete").map((change) => deskPath(cwd, change.path));
    }
    if (item.type === "commandExecution" && item.source !== "userShell" && item.status === "completed" && item.exitCode === 0) {
      return writtenDeskFiles(item.command, item.cwd);
    }
    if (item.type === "imageGeneration" && item.savedPath) return [deskPath(cwd, item.savedPath)];
    return [];
  }).filter((path) => visibleDeskFile(cwd, path));
}

/** The most recent produced file still present in the folder. */
function lastProducedFile(
  cwd: string,
  turns: readonly TurnView[],
  marks: ReadonlyMap<string, DeskFileMark>,
  present: ReadonlySet<string>,
  observed: ReadonlyMap<string, string>,
): string | null {
  for (const turn of [...turns].reverse()) {
    const named = producedPaths(cwd, turn).reverse().find((file) => present.has(file));
    if (named) return named;
    const noticed = [...observed].reverse().find(([file, id]) => id === turn.id && present.has(file));
    if (noticed) return noticed[0];
  }
  return [...marks].reverse().find(([path, mark]) => mark !== "removed" && present.has(path))?.[0] ?? null;
}

/**
 * Rendered check page images (`tmp/check/<file>/…`, §5.1 & §6.2 "What Ragon looked at") for
 * `targetFile` (or the latest check in `turns`).
 */
function checkRenderedPages(cwd: string, turns: readonly TurnView[], targetFile: string | null): string[] {
  if (!targetFile) return [];
  const name = baseName(targetFile);
  const checkDir = joinPath(cwd, "tmp/check");
  const folders = [joinPath(checkDir, name), joinPath(checkDir, name.replace(/\.[^.]+$/, ""))];
  for (const turn of [...turns].reverse()) {
    const checked = [...turn.items].reverse().find((item) =>
      item.type === "commandExecution" && item.status === "completed" &&
      checkedDeskFile(item.command, item.cwd) === targetFile,
    );
    if (!checked || checked.type !== "commandExecution") continue;

    const paths = new Set<string>();
    const add = (value: string) => {
      const path = deskPath(cwd, value);
      if (paths.size < 8 && folders.some((folder) => inTaskFolder(folder, path)) && /\.(?:png|jpe?g|webp)$/i.test(path)) paths.add(path);
    };
    const previewPrefix = "Preview image: ";
    for (const line of checked.aggregatedOutput?.split("\n") ?? []) {
      if (line.startsWith(previewPrefix)) {
        try {
          const path: unknown = JSON.parse(line.slice(previewPrefix.length));
          if (typeof path === "string") add(path);
        } catch {
          // A malformed preview line cannot identify an image.
        }
      } else {
        // Plain paths can be quoted or printed as list items.
        add(unquote(line.replace(/^\s*[-*]\s+/, "").trim()));
      }
    }
    for (const item of turn.items.slice(turn.items.indexOf(checked) + 1)) {
      if (item.type === "imageView") add(unquote(item.path.trim()));
    }
    return [...paths];
  }
  return [];
}

export interface DeskStepDetail {
  command?: string;
  output?: string | null;
  exitCode?: number | null;
  diff?: string | null;
}

export interface DeskStep {
  id: string;
  text: string;
  status: "pending" | "inProgress" | "completed" | "failed";
  detail: DeskStepDetail | null;
}

/** Collapses one command item into plain words (§6.2: "Read budget.xlsx", "Wrote report.docx", "Checked report.docx: 4 pages, no problems"). */
export function describeDeskCommand(
  item: Extract<ThreadItem, { type: "commandExecution" }>,
  cwd: string | null,
): { text: string; status: DeskStep["status"] } {
  const running = item.status === "inProgress";
  const failed = item.status === "failed" || item.status === "declined" || (item.exitCode !== null && item.exitCode !== undefined && item.exitCode !== 0);
  const status: DeskStep["status"] = running ? "inProgress" : failed ? "failed" : "completed";
  const command = String(item.command ?? "").trim();

  const checked = checkedDeskFile(command, cwd);
  if (checked) {
    const name = baseName(checked);
    if (running) return { text: `Checking ${name}…`, status };
    // The checker prints facts after its opening line and before findings or a blank line.
    const [, ...reportLines] = (item.aggregatedOutput ?? "").split(/\r?\n/);
    let count: string | null = null;
    for (const line of reportLines) {
      if (!line || line.startsWith("- ")) break;
      const match = /^(\d+ (?:pages?|slides?|sheets?))\.$/.exec(line);
      if (match) {
        count = match[1];
        break;
      }
    }
    if (!failed) return { text: count ? `Checked ${name}: ${count}, no problems` : `Checked ${name}: no problems`, status: "completed" };
    if (item.exitCode === 2) return { text: `Checked ${name}: could not open`, status: "failed" };
    return { text: count ? `Checked ${name}: ${count}, problems found` : `Checked ${name}: problems found`, status: "failed" };
  }

  const extractMatch = /\b(?:ragon-docs\s+extract|pdftotext|pdfinfo)\s+(?:-\S+\s+)*(?:"([^"]+)"|'([^']+)'|(\S+))/.exec(command);
  if (extractMatch) {
    const name = baseName(unquote(extractMatch[1] ?? extractMatch[2] ?? extractMatch[3] ?? ""));
    if (name) return { text: running ? `Reading ${name}…` : `Read ${name}`, status };
  }

  const actions = item.commandActions ?? [];
  for (const action of actions) {
    if (action.type === "read" && action.path) {
      const name = baseName(action.path);
      return { text: running ? `Reading ${name}…` : `Read ${name}`, status };
    }
    if (action.type === "listFiles") return { text: running ? "Listing files…" : "Listed files", status };
    if (action.type === "search") return { text: action.query ? `Searched for “${action.query}”` : "Searched files", status };
  }

  const convertMatch = /\bsoffice\b.*--convert-to\s+([a-z0-9]+)\s+(?:"([^"]+)"|'([^']+)'|(\S+))/i.exec(command);
  if (convertMatch) {
    const fmt = convertMatch[1].toUpperCase();
    const name = baseName(unquote(convertMatch[2] ?? convertMatch[3] ?? convertMatch[4] ?? ""));
    return { text: running ? `Converting ${name} to ${fmt}…` : `Converted ${name} to ${fmt}`, status };
  }

  const renderMatch = /\b(?:pdftoppm|pdftocairo)\b.*?\s(?:"([^"]+\.pdf)"|'([^']+\.pdf)'|(\S+\.pdf))/i.exec(command);
  if (renderMatch) {
    const name = baseName(unquote(renderMatch[1] ?? renderMatch[2] ?? renderMatch[3] ?? ""));
    return { text: running ? `Rendering pages of ${name}…` : `Rendered pages of ${name}`, status };
  }

  const moveMatch = /^\s*(cp|mv)\s+(?:-\S+\s+)*(?:"([^"]+)"|'([^']+)'|(\S+))\s+(?:"([^"]+)"|'([^']+)'|(\S+))/.exec(command);
  if (moveMatch) {
    const verb = moveMatch[1] === "mv" ? (running ? "Moving" : "Moved") : (running ? "Copying" : "Copied");
    const from = baseName(unquote(moveMatch[2] ?? moveMatch[3] ?? moveMatch[4] ?? ""));
    const to = baseName(unquote(moveMatch[5] ?? moveMatch[6] ?? moveMatch[7] ?? ""));
    return { text: `${verb} ${from} to ${to}`, status };
  }

  const removed = removedDeskFiles(command, cwd);
  if (removed.length > 0) {
    const name = baseName(removed[0]);
    return { text: running ? `Removing ${name}…` : `Removed ${name}`, status };
  }

  const written = writtenDeskFiles(command, cwd);
  if (written.length > 0) {
    const name = baseName(written[written.length - 1]);
    return { text: running ? `Writing ${name}…` : `Wrote ${name}`, status };
  }

  const mentioned = mentionedDeskFiles(command, cwd);
  if (mentioned.length > 0) {
    const name = baseName(mentioned[0]);
    return { text: running ? `Reading ${name}…` : `Read ${name}`, status };
  }

  return { text: running ? "Running a command…" : failed ? "Command failed" : "Ran a command", status };
}

/** The steps shown in the plain Steps pane (§6.2): plan items from `turn/plan/updated` and one-line command/change items. */
export function turnDeskSteps(turns: readonly TurnView[], cwd: string | null): DeskStep[] {
  if (turns.length === 0) return [];
  const active = turns.find((turn) => turn.status === "inProgress") ?? turns[turns.length - 1];
  const steps: DeskStep[] = [];

  if (active.checklist?.steps.length) {
    active.checklist.steps.forEach((planStep, index) => {
      steps.push({
        id: `plan-${active.id}-${index}`,
        text: planStep.step,
        status: planStep.status,
        detail: null,
      });
    });
  }

  for (const item of active.items) {
    if (item.type === "commandExecution" && item.source !== "userShell") {
      const described = describeDeskCommand(item, item.cwd);
      steps.push({
        id: item.id,
        text: described.text,
        status: described.status,
        detail: { command: item.command, output: item.aggregatedOutput ?? null, exitCode: item.exitCode ?? null },
      });
    } else if (item.type === "fileChange") {
      for (const change of item.changes) {
        const full = deskPath(cwd, change.path);
        const name = baseName(full);
        const operation = changeOperation(change);
        const verb = operation === "delete" ? "Removed" : operation === "unknown" ? "Changed" : "Wrote";
        const status: DeskStep["status"] = item.status === "inProgress" ? "inProgress" : item.status === "failed" ? "failed" : "completed";
        steps.push({
          id: `${item.id}:${change.path}`,
          text: `${verb} ${name}`,
          status,
          detail: change.diff ? { diff: change.diff } : null,
        });
      }
    } else if (item.type === "imageView") {
      steps.push({
        id: item.id,
        text: `Looked at ${baseName(item.path)}`,
        status: "completed",
        detail: null,
      });

    }
  }
  return steps;
}

export interface DeskSnapshot {
  listings: Readonly<Record<string, FsReadDirectoryEntry[]>>;
  marks: ReadonlyMap<string, DeskFileMark>;
  files: DeskFileEntry[];
  producedFile: string | null;
  selectedFile: string | null;
  checkPages: string[];
  steps: DeskStep[];
}

let nextDeskWatch = 1;

/** Tracks visited folders and turn events while a plain workspace is open. */
export class DeskFolderSession {
  private listings: Record<string, FsReadDirectoryEntry[]> = {};
  private baseline = new Map<string, Set<string>>();
  private touched = new Set<string>();
  private observed = new Map<string, string>();
  private chosenFile: string | null = null;
  private lastAutoFile: string | null = null;
  private turns: readonly TurnView[] = [];
  private readonly watches = new Map<string, string>();
  private readonly pendingReads = new Map<string, symbol>();
  private stopListen: (() => void) | null = null;
  private readonly subscribers = new Set<() => void>();
  readonly root: string;
  private readonly client: RpcClient;
  private readonly listen: Listen;

  // No parameter properties: the tests load this file with a Node that only strips types (#2329).
  constructor(root: string, client: RpcClient, listen: Listen) {
    this.client = client;
    this.listen = listen;
    this.root = deskPath(null, root);
  }

  subscribe(listener: () => void): () => void {
    this.subscribers.add(listener);
    return () => this.subscribers.delete(listener);
  }

  private emit(): void {
    const produced = this.compute().producedFile;
    if (produced !== this.lastAutoFile) {
      this.lastAutoFile = produced;
      if (produced) this.chosenFile = produced;
    }
    for (const listener of this.subscribers) listener();
  }

  async start(): Promise<void> {
    this.stopListen = this.listen((notification) => {
      if (notification.method !== "fs/changed") return;
      const dir = this.watches.get(notification.params.watchId);
      if (!dir) return;
      const active = this.turns.find((turn) => turn.status === "inProgress");
      if (active) {
        for (const raw of notification.params.changedPaths) {
          const path = deskPath(dir, raw);
          if (!visibleDeskFile(this.root, path)) continue;
          this.touched.add(path);
          this.observe(path, active.id);
        }
      }
      void this.readDir(dir, active?.id);
    });
    await this.openSubfolder(this.root);
  }

  stop(): void {
    this.stopListen?.();
    this.stopListen = null;
    this.pendingReads.clear();
    for (const watchId of this.watches.keys()) this.unwatch(watchId);
    this.watches.clear();
  }

  private unwatch(watchId: string): void {
    void this.client.request("fs/unwatch", { watchId }).catch(() => {});
  }

  setInitialEntries(entries: readonly FsReadDirectoryEntry[] | undefined): void {
    if (entries) this.baseline.set(this.root, deskFiles(this.root, entries));
  }

  setTurns(turns: readonly TurnView[]): void {
    const previous = this.turns.at(-1);
    const latest = turns.at(-1);
    this.turns = turns;
    this.emit();
    if (latest && latest.status !== "inProgress" && (previous?.id !== latest.id || previous.status !== latest.status)) {
      void this.refresh(latest);
    }
  }

  selectFile(path: string): void {
    if (!visibleDeskFile(this.root, path)) return;
    this.chosenFile = path;
    this.emit();
  }

  async openSubfolder(dir: string): Promise<void> {
    if (!this.stopListen) return;
    if (![...this.watches.values()].includes(dir)) {
      const watchId = `desk${nextDeskWatch++}`;
      this.watches.set(watchId, dir);
      void this.client.request("fs/watch", { watchId, path: dir }).then(() => {
        if (!this.watches.has(watchId)) this.unwatch(watchId);
      }).catch(() => { this.watches.delete(watchId); });
    }
    await this.readDir(dir);
  }

  async refresh(turn?: TurnView): Promise<void> {
    const dirs = new Set([this.root, ...Object.keys(this.listings)]);
    if (turn) {
      // Also find outputs in subfolders that the user has not opened in the tree.
      const parentLength = this.root.replace(/\/+$/, "").length;
      const limit = dirs.size + 24;
      for (const path of producedPaths(this.root, turn).slice(-16)) {
        const folders = path.slice(parentLength + 1).split("/").slice(0, -1);
        let dir = this.root;
        for (const folder of folders) {
          if (dirs.size >= limit) break;
          dir = joinPath(dir, folder);
          dirs.add(dir);
        }
      }
    }
    await Promise.all([...dirs].map((dir) => this.readDir(dir, turn?.id)));
  }

  private observe(path: string, turnId: string): void {
    this.observed.delete(path);
    this.observed.set(path, turnId);
  }

  private async readDir(dir: string, turnId?: string): Promise<void> {
    if (!this.stopListen) return;
    const read = Symbol();
    this.pendingReads.set(dir, read);
    try {
      const { entries } = await this.client.request("fs/readDirectory", { path: dir });
      if (this.pendingReads.get(dir) !== read) return;
      const previous = this.listings[dir] ? deskFiles(dir, this.listings[dir]) : this.baseline.get(dir);
      const files = deskFiles(dir, entries);
      this.listings = { ...this.listings, [dir]: entries };
      if (!this.baseline.has(dir)) this.baseline.set(dir, files);
      if (turnId && previous) {
        for (const path of files) {
          if (!previous.has(path) && visibleDeskFile(this.root, path)) this.observe(path, turnId);
        }
      }
      this.emit();
    } catch {
      // A failed read is not evidence that the files were removed.
    } finally {
      if (this.pendingReads.get(dir) === read) this.pendingReads.delete(dir);
    }
  }

  private compute() {
    const listings: Record<string, FsReadDirectoryEntry[]> = {};
    const visit = (dir: string) => {
      const entries = this.listings[dir];
      if (!entries) return;
      listings[dir] = entries;
      for (const entry of entries) {
        if (entry.isDirectory) visit(joinPath(dir, entry.fileName));
      }
    };
    visit(this.root);

    const marks = deskChanges(this.root, this.turns, this.baseline, listings, this.touched);
    const present = new Set(Object.entries(listings).flatMap(([dir, entries]) => [...deskFiles(dir, entries)]));
    const producedFile = lastProducedFile(this.root, this.turns, marks, present, this.observed);
    return { listings, marks, present, producedFile };
  }

  snapshot(): DeskSnapshot {
    const { listings, marks, present, producedFile } = this.compute();
    const files = deskFileList(this.root, listings[this.root] ?? [], marks);
    const chosen = this.chosenFile && present.has(this.chosenFile) ? this.chosenFile : null;
    const selectedFile = chosen ?? producedFile;
    return {
      listings, marks, files, producedFile, selectedFile,
      checkPages: checkRenderedPages(this.root, this.turns, selectedFile),
      steps: turnDeskSteps(this.turns, this.root),
    };
  }
}
