// Ask threads' scratch folders in the app (specs/DREAMFERENCE_RAGON_ASK.md §3.1), under
// `$CODEX_HOME/ask/`: a port of `ragon-rs/web/src/ask.rs` and of `ragon web`'s `/api/upload`, so a
// thread asked in the app and one asked in a browser live in the same place, the same way.
//
// The thread id does not exist yet when `thread/start` is vetted, and a running session's `cwd`
// cannot be renamed, so each folder is created under a random name and, once the server answers
// with the new thread's id, `ask/<thread-id>` is made a link to it. The link is also how an Ask
// thread is recognised later: a thread with one is resumed and forked in its folder, whatever the
// page asks for, and attachments for it land there. No Electron here, so this tests on its own.

import { FILE_CAP, IMAGE_CAP } from "../../shared/attachment-limits";
import { command } from "./platform";
import { readProgram } from "../../shared/leader";
import { execTimed, ONLY_READS } from "../../shared/server";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import type { PromptSource } from "../../shared/policy";
import { parseToml } from "./toml";

export { FILE_CAP, IMAGE_CAP };
/** Composing reads the apps' state and the code index; it never takes this long. */
export const COMPOSE_TIMEOUT_MS = 60_000;

/** Whether a thread id is safe as a file name here. */
export function validThreadId(id: string): boolean {
  return id.length > 0 && id.length <= 128 && /^[A-Za-z0-9_-]+$/.test(id);
}

/** The root of every Ask folder. */
export function askRoot(codexHome: string): string {
  return path.join(codexHome, "ask");
}

/** Creates a folder private to the user (0700), parents included. */
export function privateDir(folder: string): void {
  fs.mkdirSync(folder, { recursive: true });
  if (process.platform !== "win32") fs.chmodSync(folder, 0o700);
}

/** The root, created, as the server will name the threads' `cwd` (canonical). */
export function canonicalRoot(root: string): string {
  privateDir(root);
  return fs.realpathSync(root);
}

/** Creates a new, empty folder for one Ask thread. */
export function newFolder(root: string, prefix = "q"): string {
  if (!/^[a-z]+$/.test(prefix)) throw new Error("invalid scratch folder prefix");
  privateDir(root);
  const folder = path.join(root, `${prefix}-${randomBytes(8).toString("hex")}`);
  fs.mkdirSync(folder, { mode: 0o700 });
  if (process.platform !== "win32") fs.chmodSync(folder, 0o700);
  return fs.realpathSync(folder);
}

const realDir = (folder: string): string | null => {
  try {
    const real = fs.realpathSync(folder);
    return fs.statSync(real).isDirectory() ? real : null;
  } catch {
    return null;
  }
};

/** Whether the resolved folder is a direct child, using the platform's path comparison. */
export function isDirectAskChild(root: string, folder: string, paths = path): boolean {
  return paths.relative(root, paths.dirname(folder)) === "";
}

/** Whether a path is one of the Ask folders: a folder whose parent is the root itself. */
export function isFolder(root: string, folder: string): boolean {
  const real = realDir(folder);
  const realRoot = realDir(root);
  return real !== null && realRoot !== null && isDirectAskChild(realRoot, real);
}

/** Reads the small basename file written by the web host on Windows. */
function mappedFolder(root: string, link: string): string | null {
  let fd: number | undefined;
  try {
    const entry = fs.lstatSync(link, { bigint: true });
    if (!entry.isFile() || entry.size > 128n) return null;
    const c = fs.constants;
    fd = fs.openSync(link, c.O_RDONLY | (c.O_NOFOLLOW ?? 0) | (c.O_NONBLOCK ?? 0));
    const opened = fs.fstatSync(fd, { bigint: true });
    if (!opened.isFile() || !sameEntry(entry, opened)) return null;
    const bytes = Buffer.alloc(129);
    const used = fs.readSync(fd, bytes);
    if (used === bytes.length || BigInt(used) !== opened.size) return null;
    const basename = bytes.toString("utf8", 0, used).trim();
    return validThreadId(basename) ? realDir(path.join(root, basename)) : null;
  } catch {
    return null;
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

/** The folder of an Ask thread, or null for any other thread. */
export function folderOf(root: string, threadId: string): string | null {
  if (!validThreadId(threadId)) return null;
  const realRoot = realDir(root);
  if (realRoot === null) return null;
  const link = path.join(realRoot, threadId);
  const folder = realDir(link) ?? mappedFolder(realRoot, link);
  return folder !== null && isDirectAskChild(realRoot, folder) ? folder : null;
}

/**
 * Whether a path is a folder a Work thread may work in: an existing directory named by an absolute
 * path, neither the Ask root nor inside it, links resolved (`ragon web`'s `is_work_folder`). An Ask
 * thread's fork may move there (a project's primary folder, DESKTOP §16 B33).
 */
export function isWorkFolder(root: string, folder: string): boolean {
  if (!path.isAbsolute(folder)) return false;
  const real = realDir(folder);
  if (real === null) return false;
  // Without a home folder there is no Ask root to stay out of.
  if (!root) return true;
  const relative = path.relative(realDir(root) ?? path.resolve(root), real);
  return relative === ".." || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative);
}

/** Names a folder after the thread that works in it: `ask/<thread-id>` → the folder. */
export function linkThread(root: string, threadId: string, folder: string): void {
  if (!validThreadId(threadId)) throw new Error(`not a thread id: ${threadId}`);
  const link = path.join(root, threadId);
  try {
    fs.lstatSync(link);
    return;
  } catch {
    // Not there yet.
  }
  // A relative link, as `ragon web` makes; Windows gets a junction, which needs no privilege.
  if (process.platform === "win32") fs.symlinkSync(folder, link, "junction");
  else fs.symlinkSync(path.basename(folder), link);
}

const BROWSER_NOTE_CAP = 64 * 1024;

function sameEntry(a: fs.BigIntStats, b: fs.BigIntStats): boolean {
  return a.dev === b.dev && a.ino === b.ino;
}

function ownedEntry(entry: fs.BigIntStats): boolean {
  return !process.getuid || (entry.uid === BigInt(process.getuid()) && (entry.mode & 0o022n) === 0n);
}

/** Read one regular launcher file, using the checked descriptor through EOF. */
function readBrowserNote(home: string, name: string): Buffer | null {
  const parent = path.join(home, "browser");
  const file = path.join(parent, name);
  const stat = (entry: string) => fs.lstatSync(entry, { bigint: true });
  let fd: number | undefined;
  try {
    const root = stat(home);
    const dir = stat(parent);
    const leaf = stat(file);
    if (
      !root.isDirectory() ||
      !dir.isDirectory() ||
      !ownedEntry(dir) ||
      !leaf.isFile() ||
      !ownedEntry(leaf) ||
      leaf.nlink !== 1n ||
      leaf.size > BigInt(BROWSER_NOTE_CAP)
    ) {
      return null;
    }
    const c = fs.constants;
    fd = fs.openSync(file, c.O_RDONLY | (c.O_NOFOLLOW ?? 0) | (c.O_NONBLOCK ?? 0));
    const opened = fs.fstatSync(fd, { bigint: true });
    const stillCurrent = () => sameEntry(root, stat(home)) && sameEntry(dir, stat(parent)) && sameEntry(opened, stat(file));
    if (!sameEntry(opened, leaf) || !stillCurrent()) return null;

    const bytes = Buffer.alloc(Number(leaf.size) + 1);
    let used = 0;
    while (used < bytes.length) {
      const count = fs.readSync(fd, bytes, used, bytes.length - used, null);
      if (count === 0) return stillCurrent() ? bytes.subarray(0, used) : null;
      used += count;
    }
    return null;
  } catch {
    return null;
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

/** One app-server this app started: its process id, and the name the app gave it, as another container's server can have the same id. */
export interface ServerInstance {
  pid: number;
  instance: string;
}

/** The file name of a server's record. */
export function serverRecordName({ pid, instance }: ServerInstance): string {
  return `app-server.${pid}.${instance}.json`;
}

/**
 * What this app-server says of browser use: its own record,
 * `$CODEX_HOME/browser/app-server.<pid>.<instance>.json`, a regular private file owned by the user (never
 * a link or replaced entry) that names the same process and instance. Every live server of the home has its own, so what
 * other windows and the editor start or end changes nothing here. No such record: the composer has no
 * `@Browser` and no thread may switch the browser on.
 */
export function browserStatusIn(home: string, server: ServerInstance | null): { switchable: boolean | null; firstRun: unknown } {
  const none = { switchable: null, firstRun: null };
  const record = server && readBrowserNote(home, serverRecordName(server));
  if (!server || !record) return none;
  try {
    const said = JSON.parse(record.toString("utf8")) as { pid?: unknown; instance?: unknown; switchable?: unknown; firstRun?: unknown } | null;
    if (said?.pid !== server.pid || said?.instance !== server.instance || typeof said?.switchable !== "boolean") return none;
    return { switchable: said.switchable, firstRun: said.firstRun ?? null };
  } catch {
    return none;
  }
}

/** Whether browser use is off only in the user's settings, so one thread may switch it on. */
export function browserSwitchableIn(home: string, server: ServerInstance | null): boolean {
  return browserStatusIn(home, server).switchable === true;
}

/** The policy's view of the Ask folders while one message is vetted, with the prompt composed beforehand. */
export class MessagePrompts implements PromptSource {
  /** The folder a vetted `thread/start` created, if it created one. */
  created: string | null = null;

  constructor(
    private readonly root: string,
    private readonly prompt: { name: string; text: string } | null,
    /** The configured air-gap level was `on` when the message arrived (`ragon airgapped`). */
    private readonly airgapped = false,
    /** The desk PATH for a folder, asked of the launcher before the message was vetted (desk-path.ts). */
    private readonly deskPaths: ReadonlyMap<string, string> = new Map(),
    /** The launcher's note says browser use is off only in the user's settings (`browserSwitchable`). */
    private readonly browserOffBySettings = false,
  ) {}

  /** The PATH of a thread in `cwd` when the launcher said it is a desk folder; the window's view choice was part of that question. */
  deskShellPath(cwd: string, _view: "files" | "code" | null): string | null {
    return this.deskPaths.get(cwd) ?? null;
  }

  /**
   * `@Browser` may switch browser use on for one thread (BROWSER_USE §10.3) only when the launcher
   * said that the user's own settings have it off, and the air gap is not `on`; a managed
   * requirement or a flag never leaves the note.
   */
  browserSwitchable(): boolean {
    return this.browserOffBySettings && !this.airgapped;
  }

  composed(name: string): string {
    if (this.prompt && this.prompt.name === name) return this.prompt.text;
    throw new Error(`the prompt ${name} could not be composed`);
  }

  newScratchFolder(prefix?: string): string {
    try {
      this.created = newFolder(this.root, prefix);
    } catch (error) {
      throw new Error(`could not create an Ask folder: ${error instanceof Error ? error.message : String(error)}`);
    }
    return this.created;
  }

  scratchFolderOf(threadId: string): string | null {
    return folderOf(this.root, threadId);
  }

  workFolder(cwd: string): boolean {
    return isWorkFolder(this.root, cwd);
  }

  /** The level the host resolved before vetting: the named thread's for a `!` command, else the configured one. */
  airgappedOn(_threadId: string | null = null): boolean {
    return this.airgapped;
  }

  /** The desktop app has no phone repository checkouts. */
  repoCheckout(_cwd: string): boolean | null {
    return null;
  }

  /** The desktop app has no phone repository threads. */
  repoThreadCwd(_threadId: string): string | null {
    return null;
  }

  /** The desktop app has no phone repository Full Access grants. */
  repoThreadFullAccess(_threadId: string): boolean {
    return false;
  }

  /** The desktop app is never a phone bridge. */
  isBridge(): boolean {
    return false;
  }

  /** Whether `requirements.toml` leaves `in_app_local_automation` enabled (AUTOMATIONS §1.1 row 2). */
  automationsEnabled(): boolean {
    return automationsEnabledByRequirements(this.root ? path.dirname(this.root) : "");
  }
}

let cachedProgramData: string | undefined;

/**
 * The machine's ProgramData folder, from the system (the registry's profile list, which only an
 * administrator can write), never from the process environment: `ProgramData` there is the caller's
 * to set, and the machine's requirements are an administrator's policy. Falls back to
 * `C:\\ProgramData`.
 */
export function windowsProgramData(): string {
  if (cachedProgramData !== undefined) return cachedProgramData;
  let found = "C:\\ProgramData";
  try {
    const out = readProgram("C:\\Windows\\System32\\reg.exe", ["query", "HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList", "/v", "ProgramData"], { timeout: 3000 });
    const value = /ProgramData\s+REG_(?:EXPAND_)?SZ\s+(.+)/.exec(out)?.[1]?.trim().replace(/^%SystemDrive%/i, "C:");
    if (value && path.win32.isAbsolute(value)) found = value;
  } catch {
    // Keep the fallback.
  }
  cachedProgramData = found;
  return found;
}

/**
 * The requirements files that can turn `in_app_local_automation` off: the user's
 * `<codexHome>/requirements.toml`, then the machine's (`/etc/codex/requirements.toml`, or on Windows
 * the administrator's `<ProgramData>\\OpenAI\\Codex\\requirements.toml`). `programData` is for tests;
 * production resolves it from the system (`windowsProgramData`), never from `process.env`.
 */
export function requirementsFiles(codexHome: string, platform: NodeJS.Platform = process.platform, programData?: string): string[] {
  const machine =
    platform === "win32"
      ? (process.platform === "win32" ? path.win32 : path.posix).join(programData ?? windowsProgramData(), "OpenAI", "Codex", "requirements.toml")
      : "/etc/codex/requirements.toml";
  return [...(codexHome ? [path.join(codexHome, "requirements.toml")] : []), machine];
}

/** One `[features]` value of a config file; undefined when the file is missing or unreadable. */
export function featureInFile(file: string, name: string): unknown {
  try {
    const parsed = parseToml(fs.readFileSync(file, "utf8")) as Record<string, unknown>;
    const features = (parsed.features ?? parsed.feature_requirements) as Record<string, unknown> | undefined;
    return features?.[name];
  } catch {
    return undefined;
  }
}

const isTable = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value) && !(value instanceof Date);

/**
 * The `[features]` tables of one requirements file; none where there is no file. Throws where the file
 * is there and cannot be read whole, as `read_requirements_file` (automations-sched/src/host.rs) does.
 */
function requirementTables(file: string): Record<string, unknown>[] {
  try {
    fs.lstatSync(file);
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ENOENT" || code === "ENOTDIR") return [];
    throw error;
  }
  if (!fs.statSync(file).isFile()) throw new Error("it is not a regular file");
  const text = new TextDecoder("utf-8", { fatal: true }).decode(fs.readFileSync(file));
  const parsed = parseToml(text) as Record<string, unknown>;
  if (parsed.allowed_approval_policies !== undefined && !Array.isArray(parsed.allowed_approval_policies)) {
    throw new Error("`allowed_approval_policies` is not a list");
  }
  return ["features", "feature_requirements"].flatMap((name) => {
    const table = parsed[name];
    if (table === undefined) return [];
    if (!isTable(table)) throw new Error(`\`${name}\` is not a table`);
    return [table];
  });
}

/** Why one requirements file cannot be read; null when it can, or when there is none. */
export function requirementsFileFault(file: string): { file: string; why: string } | null {
  try {
    requirementTables(file);
    return null;
  } catch (error) {
    // The first line only: a parser's message goes on to quote the file.
    return { file, why: (error instanceof Error ? error.message : String(error)).split("\n")[0] };
  }
}

/** The first requirements file (`requirementsFiles`) that cannot be read, and why; null when all can. */
export function requirementsFault(codexHome: string, platform: NodeJS.Platform = process.platform, programData?: string): { file: string; why: string } | null {
  for (const file of requirementsFiles(codexHome, platform, programData)) {
    const fault = requirementsFileFault(file);
    if (fault) return fault;
  }
  return null;
}

/** What the app says when it starts and a requirements file cannot be read; null when all can. */
export function requirementsNotice(codexHome: string, platform: NodeJS.Platform = process.platform, programData?: string): { message: string; detail: string } | null {
  const fault = requirementsFault(codexHome, platform, programData);
  if (!fault) return null;
  return {
    message: "Ragon cannot read a requirements file",
    detail: `${fault.file}: ${fault.why}\n\nWhat it can restrict is off until the file can be read, automations among it.`,
  };
}

/**
 * Whether no requirements file keeps `[features] <name>` off. A file that cannot be read keeps it off,
 * and so does any value but `true`.
 */
export function allowedByRequirements(codexHome: string, name: string, platform: NodeJS.Platform = process.platform, programData?: string): boolean {
  return requirementsFiles(codexHome, platform, programData).every((file) => {
    try {
      return requirementTables(file).every((table) => table[name] === undefined || table[name] === true);
    } catch {
      return false;
    }
  });
}

/** Whether the requirements files leave `in_app_local_automation` enabled. */
export function automationsEnabledByRequirements(codexHome: string, platform: NodeJS.Platform = process.platform, programData?: string): boolean {
  return allowedByRequirements(codexHome, "in_app_local_automation", platform, programData);
}

/**
 * `[features] ide_version_check` in the home's `config.toml`, for the editor extension: off unless it
 * says `true`, and off when the file is missing or unreadable.
 */
export function ideVersionCheckEnabled(codexHome: string): boolean {
  try {
    const parsed = parseToml(fs.readFileSync(path.join(codexHome, "config.toml"), "utf8")) as Record<string, unknown>;
    return (parsed.features as Record<string, unknown> | undefined)?.ide_version_check === true;
  } catch {
    return false;
  }
}

/**
 * The system prompt a session under `name` receives: `ragon prompt show <name> --composed`, run in
 * the Ask root with the app-server's own environment, as `ragon web` runs it.
 */
export function composePrompt(ragon: string, name: string, cwd: string, env: NodeJS.ProcessEnv, timeoutMs = COMPOSE_TIMEOUT_MS): Promise<string> {
  privateDir(cwd);
  return new Promise((resolve, reject) => {
    const run = command(ragon, ["prompt", "show", name, "--composed"]);
    const options = { cwd, env, timeout: timeoutMs, shell: run.shell, windowsHide: true, stdin: "ignore", maxBuffer: Infinity, look: ONLY_READS } as const;
    execTimed(run.file, run.args, options, (error, stdout, stderr) => {
      if (error?.killed) reject(new Error(`composing the ${name} prompt took too long`));
      else if (error?.ran === "maybe" || error?.ran === "yes") reject(new Error(`the ${name} prompt could not be composed: ${error.message}`));
      else if (typeof error?.code === "string") reject(new Error(`could not run ${ragon}: ${error.message}`));
      else if (error || stdout.trim() === "") reject(new Error(`the ${name} prompt could not be composed: ${stderr.trim()}`));
      else resolve(stdout);
    });
  });
}

const MAX_ATTACHMENT_NAME_BYTES = 255;

function utf8Prefix(value: string, limit: number): string {
  let prefix = "";
  for (const char of value) {
    limit -= Buffer.byteLength(char);
    if (limit < 0) break;
    prefix += char;
  }
  return prefix;
}

function attachmentName(name: string, suffix: string): string {
  const dot = name.lastIndexOf(".");
  const [stem, extension] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
  const remaining = MAX_ATTACHMENT_NAME_BYTES - Buffer.byteLength(suffix);
  const fittedExtension = utf8Prefix(extension, remaining - 1);
  const fittedStem = utf8Prefix(stem, remaining - Buffer.byteLength(fittedExtension));
  return `${fittedStem || "_"}${suffix}${fittedExtension}`;
}

/** A file name the page sent, made safe to write: its last component, printable, not hidden. */
export function cleanFileName(name: string): string {
  const base = name.split(/[/\\]/).pop() ?? "";
  // eslint-disable-next-line no-control-regex
  const cleaned = base.replace(/[\u0000-\u001f\u007f-\u009f]/g, "").trim().replace(/^\.+/, "");
  return cleaned === "" ? "attachment" : attachmentName(cleaned, "");
}

/** A path in `folder` for `name` that does not exist yet. */
export function unusedPath(folder: string, name: string): string {
  const exists = (file: string) => {
    try {
      fs.lstatSync(file);
      return true;
    } catch {
      return false;
    }
  };
  const first = path.join(folder, name);
  if (!exists(first)) return first;
  for (let n = 1; ; n++) {
    const candidate = path.join(folder, attachmentName(name, `-${n}`));
    if (!exists(candidate)) return candidate;
  }
}

export interface Upload {
  thread: string;
  name: string;
  kind: "image" | "file";
  /** The bytes, base64: the window's messages are JSON. */
  data: string;
}

/** An attachment into an Ask thread's folder, as `ragon web`'s `/api/upload` writes one. */
export function writeUpload(root: string, upload: Upload): { path: string; bytes: number } {
  if (upload.kind !== "image" && upload.kind !== "file") throw new Error("kind is image or file");
  const cap = upload.kind === "image" ? IMAGE_CAP : FILE_CAP;
  const folder = folderOf(root, typeof upload.thread === "string" ? upload.thread : "");
  if (!folder) throw new Error("Attachments go to an Ask thread, and that is not one.");
  if (typeof upload.data !== "string" || upload.data.length > Math.ceil(cap / 3) * 4) throw new Error(`The limit is ${cap >> 20} MB.`);
  const bytes = Buffer.from(upload.data, "base64");
  if (bytes.length > cap) throw new Error(`The limit is ${cap >> 20} MB.`);
  const file = unusedPath(folder, cleanFileName(typeof upload.name === "string" ? upload.name : ""));
  // Opened before the `try`: a name that could not be opened is somebody else's file.
  const fd = fs.openSync(file, "wx", 0o600);
  try {
    try {
      fs.writeFileSync(fd, bytes);
    } finally {
      fs.closeSync(fd);
    }
  } catch (error) {
    try {
      fs.unlinkSync(file);
    } catch {
      // The write's error is the one to report.
    }
    throw error;
  }
  return { path: file, bytes: bytes.length };
}

/** The mark in an incognito question's folder (DESKTOP_PARITY_CLAUDE §4.3): the folder goes when the question is left. */
export const INCOGNITO_MARK = ".ragon-incognito";

/** Marks an Ask thread's folder incognito; answers the folder. Only an Ask thread's folder can be marked. */
export function markIncognito(root: string, threadId: string): string {
  const folder = folderOf(root, threadId);
  if (!folder) throw new Error("only an Ask question can be incognito");
  fs.writeFileSync(path.join(folder, INCOGNITO_MARK), "This question is incognito: Ragon deletes this folder when you leave it.\n", { mode: 0o600 });
  return folder;
}

/** Removes a link under the root that names a folder (`ask/<thread-id>` → `q-…`), when it does. */
function unlinkTo(root: string, names: Set<string>): void {
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    if (!entry.isSymbolicLink()) continue;
    const link = path.join(root, entry.name);
    try {
      if (names.has(path.basename(fs.readlinkSync(link)))) fs.unlinkSync(link);
    } catch {
      // Gone already.
    }
  }
}

/**
 * Deletes a marked folder with every file in it. On Windows a process that still works in the folder keeps
 * the folder itself, empty: the mark goes back into it, so the next sweep takes it. A file that stays is an error.
 */
function removeMarked(folder: string): boolean {
  try {
    fs.rmSync(folder, { recursive: true, force: true });
    return true;
  } catch (error) {
    fs.writeFileSync(path.join(folder, INCOGNITO_MARK), "Ragon deletes this folder when the app quits or starts.\n", { mode: 0o600 });
    if (fs.readdirSync(folder).some((name) => name !== INCOGNITO_MARK)) throw error;
    return false;
  }
}

/**
 * Deletes an incognito question: its folder, with every file in it, and the link that names it.
 * Refuses a folder that is not marked incognito, so no other question can be deleted this way.
 * Answers false when there was nothing left to delete.
 */
export function forgetIncognito(root: string, threadId: string): boolean {
  if (!validThreadId(threadId)) throw new Error(`not a thread id: ${threadId}`);
  const folder = folderOf(root, threadId);
  if (!folder) return false;
  if (!fs.existsSync(path.join(folder, INCOGNITO_MARK))) throw new Error("this question is not incognito; it is kept");
  removeMarked(folder);
  unlinkTo(root, new Set([path.basename(folder)]));
  return true;
}

/** Deletes every incognito folder left under the root (an app that quit or crashed while one was open); answers how many. */
export function sweepIncognito(root: string): number {
  let entries: fs.Dirent[];
  try {
    entries = fs.readdirSync(root, { withFileTypes: true });
  } catch {
    return 0;
  }
  const gone = new Set<string>();
  let count = 0;
  for (const entry of entries) {
    if (!entry.isDirectory() || !/^q-[0-9a-f]+$/.test(entry.name)) continue;
    const folder = path.join(root, entry.name);
    if (!fs.existsSync(path.join(folder, INCOGNITO_MARK))) continue;
    try {
      if (removeMarked(folder)) count += 1;
      gone.add(entry.name);
    } catch {
      // A file in use: the mark is back, the next sweep tries again.
    }
  }
  if (gone.size) unlinkTo(root, gone);
  return count;
}
