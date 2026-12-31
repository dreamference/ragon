// Window-side git (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §1.2, §2.5): the Codex app runs
// `git` from its main process for everything the protocol has no method for (the review pane's
// scopes, stage and revert by file and by hunk, commit, push, the pull-request page), and so does
// this one. Every call is `git` with an argument list (never a shell), in a repository the page
// names and this module checks; paths stay inside it; a patch arrives on stdin; nothing here reaches
// the network except `push`, which only a click runs and which main.ts refuses at `/airgapped on`.
// No Electron here, so this tests against scratch repositories.

import { isUtf8 } from "node:buffer";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { startProgram } from "../../shared/leader";
import { runProgram } from "../../shared/server";
import { programOnPath } from "./platform";
import { indexHoldsTurn } from "./turnChanges";
import * as userFs from "./userfs";

/** The most a diff or log may weigh: the pane is for reading, and this machine's memory is shared with a model. */
export const MAX_OUTPUT = 16 * 1024 * 1024;

/** The variables that add config or move the system or global config file: never inherited. */
export const REMOVED_CONFIG_ENV = ["GIT_CONFIG_PARAMETERS", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_COUNT"];

/** git's environment: never a prompt for credentials (a click must not hang), never a pager or an editor. */
export function gitEnv(base: NodeJS.ProcessEnv = process.env, platform: NodeJS.Platform = process.platform): NodeJS.ProcessEnv {
  // No GIT_CONFIG_NOSYSTEM: the system config is trusted like the global one, since only an
  // administrator can write it (a per-user Git for Windows install keeps it in the user's own install
  // folder, the user's, not the checkout's); it carries Git for Windows' core.autocrlf=true and its
  // git-lfs filter, and a program it names loses to SAFE_CONFIG. No variable may move it or add config.
  const env: NodeJS.ProcessEnv = { ...base, GIT_TERMINAL_PROMPT: "0", GIT_PAGER: "cat", PAGER: "cat", GIT_EDITOR: "true", LC_ALL: "C", GIT_OPTIONAL_LOCKS: "0" };
  for (const spelled of Object.keys(env)) {
    // Windows has one variable for every spelling of a name, but this plain copy keeps the spelling it was set with.
    const name = platform === "win32" ? spelled.toUpperCase() : spelled;
    if (name === "GIT_EXTERNAL_DIFF" || REMOVED_CONFIG_ENV.includes(name) || name.startsWith("GIT_CONFIG_KEY_") || name.startsWith("GIT_CONFIG_VALUE_")) delete env[spelled];
  }
  // Empty, not deleted: core.gitProxy is first-value-wins, so only the variable outranks the checkout's own value.
  env.GIT_PROXY_COMMAND = "";
  return env;
}

/**
 * Config pinned on every command: a checkout's `.git/config` is writable by the agent while this
 * runs outside the sandbox, and these keys make git execute a program (`core.fsmonitor` on status,
 * `core.pager`, `diff.external`, `core.sshCommand` and `core.gitProxy` on push, `credential.helper`,
 * `gpg.program`, the `ext::` transport). The command line outranks every config file.
 * The keys whose names the agent chooses (`filter.<n>.clean`, `diff.<n>.textconv`, ...) are read
 * from the checkout's own config by `driverOverrides` and blanked there. Repository hooks DO run from here
 * (owner's choice; see docs/dev/host-safety.md).
 */
export const SAFE_CONFIG = [
  "core.fsmonitor=false",
  "core.pager=cat",
  "core.sshCommand=ssh",
  "core.gitProxy=",
  "core.askPass=",
  "core.editor=true",
  "sequence.editor=true",
  "diff.external=",
  "credential.helper=",
  "gpg.program=gpg",
  "gpg.ssh.program=ssh-keygen",
  "gpg.x509.program=gpgsm",
  "gpg.openpgp.program=gpg",
  "gpg.ssh.defaultKeyCommand=",
  "log.showSignature=false",
  "protocol.ext.allow=never",
  "submodule.recurse=false",
  "status.submoduleSummary=false",
  "gc.auto=0",
  "maintenance.auto=false",
];

/** Flags that config cannot override, placed right after the subcommand (the remote's program keys are first-value-wins in git). */
const SUBCOMMAND_FLAGS: Record<string, string[]> = {
  diff: ["--no-ext-diff", "--no-textconv"],
  show: ["--no-ext-diff", "--no-textconv"],
  log: ["--no-ext-diff", "--no-textconv"],
  fetch: ["--upload-pack=git-upload-pack"],
  pull: ["--upload-pack=git-upload-pack"],
  "ls-remote": ["--upload-pack=git-upload-pack"],
  push: ["--receive-pack=git-receive-pack"],
};

/** The `-c key=` pairs that blank checkout-supplied drivers. Hand off also blocks user and system filters. */
export function driverOverridesFrom(listing: string, blockTrustedFilters = false): string[] {
  const out = new Set<string>();
  const fields = listing.split("\0");
  for (let i = 0; i + 1 < fields.length; i += 2) {
    const scope = fields[i];
    const trusted = scope === "global" || scope === "system";
    if (scope !== "local" && scope !== "worktree" && scope !== "command" && !(trusted && blockTrustedFilters)) continue;
    const key = fields[i + 1].split("\n")[0];
    const m = /^(filter|diff|merge|submodule)\.(.+)\.([^.]+)$/.exec(key);
    if (!m || m[2].includes("=") || (trusted && m[1] !== "filter")) continue;
    const variable = m[3].toLowerCase();
    let blank: string | null = null;
    if (m[1] === "filter" && ["clean", "smudge", "process"].includes(variable)) blank = "";
    else if (m[1] === "filter" && variable === "required") blank = "false";
    else if (m[1] === "diff" && ["textconv", "command"].includes(variable)) blank = "";
    else if (m[1] === "merge" && variable === "driver") blank = "false";
    else if (m[1] === "submodule" && variable === "update") blank = "none";
    if (blank !== null) out.add(`${key}=${blank}`);
  }
  return [...out].sort();
}

/**
 * The git to run, by its absolute place on PATH (`programOnPath`), never by its bare name: given a
 * bare name and the repository as `cwd`, Node on Windows would first run a `git.exe` the repository
 * ships. null when PATH has none.
 */
export function gitProgram(): string | null {
  return programOnPath("git");
}

const NO_GIT = "git is not installed: install it, or put it on PATH";

/** Read the configured drivers before running a command that might use them. */
export function driverOverrides(cwd: string, blockTrustedFilters = false): Promise<string[]> {
  return new Promise((resolve, reject) => {
    const program = gitProgram();
    if (!program) return resolve([]);
    runProgram(program, ["-C", cwd, "config", "--list", "--null", "--show-scope"], { env: gitEnv(), timeout: 10_000, maxBuffer: MAX_OUTPUT }, (error, stdout) => {
      if (error && blockTrustedFilters) return reject(new GitError("Cannot verify Git filters before handing off."));
      resolve(error ? [] : driverOverridesFrom(stdout, blockTrustedFilters));
    });
  });
}

/** `args` with the safe config before the subcommand and the unoverridable flags after it. */
export function hardenedArgs(args: string[], drivers: string[] = []): string[] {
  const prefix = ["--no-pager"];
  for (const pair of [...SAFE_CONFIG, ...drivers]) prefix.push("-c", pair);
  let i = 0;
  while (i < args.length && args[i].startsWith("-")) i += ["-c", "-C", "--git-dir", "--work-tree"].includes(args[i]) ? 2 : 1;
  const extra = i < args.length ? SUBCOMMAND_FLAGS[args[i]] : undefined;
  return [...prefix, ...args.slice(0, i + 1), ...(extra ?? []), ...args.slice(i + 1)];
}

export class GitError extends Error {
  /** git's own exit status when it ran and said no; absent when it could not run, timed out or was cut off. */
  constructor(message: string, readonly exitCode?: number) {
    super(message);
  }
}

/** What the page shows when a Mac has only the stub `git`. */
export const NO_COMMAND_LINE_TOOLS =
  "Git needs Apple's Command Line Tools. Install them once in Terminal with xcode-select --install, then reopen the project.";

/** Where `gitMissing` looks; each is this machine's own unless a test names another. */
export interface GitToolsOptions {
  platform?: NodeJS.Platform;
  /** The PATH `git` is found on. */
  pathEnv?: string;
  /** The macOS stub: a `git` that only offers to install the Command Line Tools. */
  stub?: string;
  xcodeSelect?: string;
}

/**
 * Why window-side git cannot run here, or null when it can; it never runs `git` itself. On macOS,
 * `/usr/bin/git` is a stub until Apple's Command Line Tools (or Xcode) are installed, and every run of
 * it pops the system's "install the command line developer tools" dialog, so the stub is run only
 * when `xcode-select -p` names a developer folder with a real git in it. A `git` found on PATH
 * before the stub (Homebrew's, say) is used as it is.
 */
export function gitMissing(options: GitToolsOptions = {}): string | null {
  const platform = options.platform ?? process.platform;
  if (platform !== "darwin") return null;
  const stub = options.stub ?? "/usr/bin/git";
  const found = (options.pathEnv ?? process.env.PATH ?? "")
    .split(path.delimiter)
    .filter(Boolean)
    .map((dir) => path.join(dir, "git"))
    .find((file) => {
      try {
        fs.accessSync(file, fs.constants.X_OK);
        return fs.statSync(file).isFile();
      } catch {
        return false;
      }
    });
  if (found && path.resolve(found) !== path.resolve(stub)) return null;
  try {
    const developer = execFileSync(options.xcodeSelect ?? "/usr/bin/xcode-select", ["-p"], { encoding: "utf8", timeout: 5_000, stdio: ["ignore", "pipe", "ignore"] }).trim();
    if (developer && fs.existsSync(path.join(developer, "usr", "bin", "git"))) return null;
  } catch {
    // No developer folder chosen: the tools are not installed.
  }
  return NO_COMMAND_LINE_TOOLS;
}

/** This machine's answer, kept once git is there and asked again after a while while it is not (the tools may arrive). */
let toolsAnswer: { missing: string | null; at: number } | null = null;
export function gitToolsMissing(now = Date.now()): string | null {
  if (!toolsAnswer || (toolsAnswer.missing !== null && now - toolsAnswer.at > 30_000)) toolsAnswer = { missing: gitMissing(), at: now };
  return toolsAnswer.missing;
}

/** The git commands of this file that change nothing. */
const READING = new Set(["config", "diff", "for-each-ref", "log", "ls-files", "merge-base", "remote", "rev-parse", "show", "status", "symbolic-ref"]);

/** What to say where git was ended at the time limit: a command that writes may have done its work, or a part of it. */
function cutOff(args: string[], timeoutMs: number): string {
  const said = `git ${args[0]} did not finish within ${Math.round(timeoutMs / 1000)} s and was ended.`;
  if (READING.has(args[0])) return said;
  return `${said} It may have done all of its work or only a part. Look at the repository's status and log${args[0] === "push" ? ", and at the branch on the remote" : ""}.`;
}

/** The author of the commits the app makes for itself (snapshots, a hand-off's stash): they need no identity of the user's. */
export const INTERNAL_IDENTITY = {
  GIT_AUTHOR_NAME: "Ragon",
  GIT_AUTHOR_EMAIL: "ragon@localhost",
  GIT_COMMITTER_NAME: "Ragon",
  GIT_COMMITTER_EMAIL: "ragon@localhost",
};

/** Runs `git args` in `cwd`; resolves with stdout, rejects with git's own message. */
export function git(cwd: string, args: string[], input?: string | Buffer, timeoutMs = 60_000, extraEnv: Record<string, string> = {}, encoding: "utf8" | "latin1" = "utf8", beforeSpawn?: () => void, blockTrustedFilters = false, maxBuffer = MAX_OUTPUT): Promise<string> {
  const missing = gitToolsMissing();
  if (missing) return Promise.reject(new GitError(missing));
  return driverOverrides(cwd, blockTrustedFilters).then((drivers) => new Promise<string>((resolve, reject) => {
    const program = gitProgram();
    if (!program) return reject(new GitError(NO_GIT));
    beforeSpawn?.();
    runProgram(program, hardenedArgs(args, drivers), { cwd, env: { ...gitEnv(), ...extraEnv }, maxBuffer, timeout: timeoutMs, input, encoding }, (error, stdout, stderr) => {
      if (error) {
        const tooBig = (error as { code?: string }).code === "ERR_CHILD_PROCESS_STDIO_MAXBUFFER";
        const code = (error as { code?: unknown }).code;
        reject(new GitError(tooBig ? "the output is too large to show here" : error.killed ? cutOff(args, timeoutMs) : (stderr ? Buffer.from(stderr, encoding).toString() : error.message).trim(), typeof code === "number" && !error.killed ? code : undefined));
      } else resolve(stdout);
    });
  }));
}

/** The path git printed: all of it but the line's end, since a folder's name may end with a space (tracker #3874). */
export const printedPath = (out: string): string => out.replace(process.platform === "win32" ? /\r?\n$/ : /\n$/, "");

/** Git writes patch bytes even for files in legacy encodings. latin1 maps each byte to one code unit. */
export async function gitPatch(root: string, args: string[], blockTrustedFilters = false): Promise<Buffer> {
  return Buffer.from(await git(root, args, undefined, 60_000, {}, "latin1", undefined, blockTrustedFilters), "latin1");
}

/** The pane slices strings into hunks. Preserve invalid UTF-8 bytes as unpaired low surrogates
 * (surrogateescape), which cannot collide with any valid Unicode character, including U+FFFD. */
function patchText(bytes: Buffer): string {
  if (isUtf8(bytes)) return bytes.toString();
  const units = Buffer.allocUnsafe(bytes.length * 2);
  let written = 0;
  let start = 0;
  for (let i = 0; i < bytes.length;) {
    const byte = bytes[i];
    if (byte < 0x80) { i++; continue; }
    const width = byte < 0xe0 ? 2 : byte < 0xf0 ? 3 : 4;
    if (byte >= 0xc2 && byte <= 0xf4 && isUtf8(bytes.subarray(i, i + width))) { i += width; continue; }
    if (start < i) written += units.write(bytes.toString("utf8", start, i), written, "utf16le");
    units.writeUInt16LE(0xdc00 + byte, written);
    written += 2;
    start = ++i;
  }
  return units.toString("utf16le", 0, written) + bytes.toString("utf8", start);
}

function patchBytes(text: string): Buffer {
  const bytes = Buffer.allocUnsafe(Buffer.byteLength(text));
  let written = 0;
  let start = 0;
  for (const match of text.matchAll(/[\uDC80-\uDCFF]/gu)) {
    written += bytes.write(text.slice(start, match.index), written);
    bytes[written++] = match[0].charCodeAt(0) - 0xdc00;
    start = match.index + 1;
  }
  written += bytes.write(text.slice(start), written);
  return bytes.subarray(0, written);
}

/** The repository `root` really is: absolute, and git's own top level for it. */
export async function checkRoot(root: unknown): Promise<string> {
  if (typeof root !== "string" || !path.isAbsolute(root)) throw new GitError("a repository is named by its absolute path");
  let top: string;
  try {
    top = printedPath(await git(root, ["rev-parse", "--show-toplevel"]));
  } catch {
    throw new GitError(`${root} is not a git repository`);
  }
  // git answers with forward slashes and long names; Windows may hand us a short (8.3) name.
  if (!(await userFs.samePath(top, root))) throw new GitError(`${root} is not the top of its repository (${top} is)`);
  return userFs.realPath(top);
}

/** What `lstat` says of a file, null when it is certain that there is none; any other failure to look is thrown. */
export const present = (file: string) => fs.promises.lstat(file).catch((error: NodeJS.ErrnoException) => {
  if (error.code === "ENOENT" || error.code === "ENOTDIR") return null;
  throw error;
});

/**
 * The Git operation the checkout is in the middle of: `stash push` drops its state, and no bundle carries it.
 * Throws when it cannot be told whether there is one.
 */
export async function unfinished(root: string): Promise<string | null> {
  // Each of these is the checkout's own, a linked worktree's too, so all are in its git folder: git is asked once.
  const folder = path.resolve(root, (await git(root, ["rev-parse", "--absolute-git-dir"])).trim());
  for (const [marker, operation] of [["MERGE_HEAD", "merge"], ["rebase-merge", "rebase"], ["rebase-apply", "rebase"],
    ["CHERRY_PICK_HEAD", "cherry-pick"], ["REVERT_HEAD", "revert"], ["sequencer", "cherry-pick or revert"], ["BISECT_LOG", "bisect"]]) {
    const found = await present(path.join(folder, marker)).catch((error: Error) => {
      throw new Error(`Ragon could not check whether a ${operation} is unfinished in ${root}: ${error.message}`);
    });
    if (found) return operation;
  }
  return null;
}

/** A path inside the repository, relative to its root; anything that would leave it is refused. */
export function insidePath(root: string, file: unknown): string {
  if (typeof file !== "string" || !file || file.includes("\0")) throw new GitError("a path is needed");
  const resolved = path.resolve(root, file);
  const relative = path.relative(root, resolved);
  if (!relative || relative.startsWith("..") || path.isAbsolute(relative)) throw new GitError(`${file} is outside the repository`);
  return relative;
}

const paths = (root: string, files: unknown): string[] => {
  if (!Array.isArray(files) || files.length === 0) throw new GitError("name at least one file");
  return files.map((file) => insidePath(root, file));
};

/**
 * The repositories a thread's folder belongs to: the one it is inside, or, for a folder that is not
 * itself in one, the repositories directly below it (two levels), for the pane's selector.
 */
export async function repositories(cwd: unknown): Promise<string[]> {
  // Every look at the folder is asynchronous and bounded (userfs.ts): a folder macOS guards (under
  // ~/Downloads, say) waits on the access prompt, which froze the app when this walk was synchronous.
  try {
    if (typeof cwd !== "string" || !path.isAbsolute(cwd) || !(await userFs.exists(cwd))) return [];
    // Without a git to run, there is no repository to show (the page shows why: `gitToolsMissing`).
    if (gitToolsMissing()) return [];
    try {
      return [await userFs.realPath(printedPath(await git(cwd, ["rev-parse", "--show-toplevel"])))];
    } catch (error) {
      if (error instanceof userFs.UserFsTimeout) throw error;
      // Not inside a repository: look a little way down.
    }
    const found: string[] = [];
    const look = async (folder: string, depth: number): Promise<void> => {
      let entries: fs.Dirent[];
      try {
        entries = await userFs.readdir(folder);
      } catch (error) {
        if (error instanceof userFs.UserFsTimeout) throw error;
        return;
      }
      for (const entry of entries) {
        if (!entry.isDirectory() || entry.name === "node_modules" || entry.name.startsWith(".")) continue;
        const child = path.join(folder, entry.name);
        if (await userFs.exists(path.join(child, ".git"))) found.push(child);
        else if (depth > 1) await look(child, depth - 1);
        if (found.length >= 20) return;
      }
    };
    await look(cwd, 2);
    return found.sort();
  } catch (error) {
    // A folder that does not answer has no repository to show yet; the pane asks again later.
    if (error instanceof userFs.UserFsTimeout) return [];
    throw error;
  }
}

/**
 * The repository a folder is in and where in it the folder is ("" for its top, `/` between the names), or null when it is in
 * none. Asked of git and the file system: comparing the two paths as text missed a link, a short name, the verbatim prefix
 * and Windows' letter case, and cannot know whether a folder there tells its names apart by case (trackers #2804, #2803).
 */
export async function enclosing(cwd: unknown): Promise<{ root: string; inside: string } | null> {
  if (typeof cwd !== "string" || !path.isAbsolute(cwd) || !(await userFs.exists(cwd)) || gitToolsMissing()) return null;
  const folder = await userFs.realPath(cwd);
  let top: string;
  try {
    top = (await git(folder, ["rev-parse", "--show-toplevel"])).replace(/\r?\n$/, "");
  } catch {
    return null;
  }
  const root = await userFs.realPath(top);
  const inside = path.relative(root, folder);
  if (inside === ".." || inside.startsWith(`..${path.sep}`) || path.isAbsolute(inside)) return null;
  return { root, inside: inside.split(path.sep).join("/") };
}

export interface FileStatus {
  path: string;
  /** Index (staged) and work-tree (unstaged) states, git's letters: M, A, D, R, C, U, or "." for none; "?" for untracked. */
  staged: string;
  unstaged: string;
  /** The submodule has modified or untracked content in its own checkout. */
  submoduleDirty?: true;
  /** The old path of a rename. */
  from: string | null;
}

export interface Status {
  root: string;
  branch: string | null;
  head: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  files: FileStatus[];
}

function dirtySubmodule(field: string): { submoduleDirty?: true } {
  // Porcelain v2 spells a submodule S<c><m><u>. A changed commit alone is a parent gitlink change.
  return field[0] === "S" && (field[2] === "M" || field[3] === "U") ? { submoduleDirty: true } : {};
}

/** `git status --porcelain=v2 --branch -z`, parsed. */
export function parseStatus(root: string, text: string): Status {
  const status: Status = { root, branch: null, head: null, upstream: null, ahead: 0, behind: 0, files: [] };
  const fields = text.split("\0");
  for (let index = 0; index < fields.length; index++) {
    const line = fields[index];
    if (!line) continue;
    if (line.startsWith("# branch.oid ")) status.head = line.slice(13) === "(initial)" ? null : line.slice(13);
    else if (line.startsWith("# branch.head ")) status.branch = line.slice(14) === "(detached)" ? null : line.slice(14);
    else if (line.startsWith("# branch.upstream ")) status.upstream = line.slice(18);
    else if (line.startsWith("# branch.ab ")) {
      const match = line.match(/\+(\d+) -(\d+)/);
      if (match) [status.ahead, status.behind] = [Number(match[1]), Number(match[2])];
    } else if (line.startsWith("1 ")) {
      const parts = line.split(" ");
      status.files.push({ path: parts.slice(8).join(" "), staged: parts[1][0], unstaged: parts[1][1], from: null, ...dirtySubmodule(parts[2]) });
    } else if (line.startsWith("2 ")) {
      const parts = line.split(" ");
      status.files.push({ path: parts.slice(9).join(" "), staged: parts[1][0], unstaged: parts[1][1], from: fields[++index] ?? null, ...dirtySubmodule(parts[2]) });
    } else if (line.startsWith("u ")) {
      const parts = line.split(" ");
      status.files.push({ path: parts.slice(10).join(" "), staged: "U", unstaged: "U", from: null });
    } else if (line.startsWith("? ")) {
      status.files.push({ path: line.slice(2), staged: ".", unstaged: "?", from: null });
    }
  }
  return status;
}

export async function status(root: string): Promise<Status> {
  return parseStatus(root, await git(root, ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"]));
}

export type Scope = "unstaged" | "staged" | "commit" | "branch";

const DIFF_FLAGS = ["--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", "-U3"];
// The worktree diff also guards Undo. Identify binary changes by their full blob IDs.
const UNSTAGED_DIFF_FLAGS = [...DIFF_FLAGS, "--full-index"];

/** The branch a feature branch is compared with: the remote's default, else main or master. */
export async function baseBranch(root: string): Promise<string | null> {
  try {
    const head = (await git(root, ["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])).trim();
    if (head) return head.replace(/^refs\/remotes\//, "");
  } catch {
    // No remote default.
  }
  for (const name of ["main", "master", "origin/main", "origin/master"]) {
    try {
      await git(root, ["rev-parse", "--verify", "--quiet", `${name}^{commit}`]);
      return name;
    } catch {
      // Try the next.
    }
  }
  return null;
}

/** Metadata for a new file whose contents cannot be shown in Review. */
function notShown(file: string, why: string): string {
  return `diff --git a/${file} b/${file}\nnew file mode 100644\nPreview omitted: ${why}\n`;
}

/** `git diff --no-index` exits 1 on a difference; this keeps its output and skips files Git cannot read. */
function diffNoIndex(root: string, file: string): Promise<string | null> {
  return new Promise((resolve, reject) => {
    if (gitToolsMissing()) return resolve(null);
    void driverOverrides(root).then((drivers) => {
      const program = gitProgram();
      if (!program) return resolve(null);
      runProgram(program, hardenedArgs(["diff", ...UNSTAGED_DIFF_FLAGS, "--no-index", "--", "/dev/null", file], drivers), { cwd: root, env: gitEnv(), maxBuffer: MAX_OUTPUT, encoding: "latin1" },
        (error, stdout) => {
          if (error && error.code !== 1) resolve(null);
          else resolve(patchText(Buffer.from(stdout, "latin1")));
        });
    }).catch(reject);
  });
}

export interface DiffAnswer {
  omittedUntracked?: number;
  scope: Scope;
  diff: string;
  /** What the diff is against, in words: the base branch, the commit. */
  against: string | null;
}

/** Capture the bytes Review will compare, including the identity of a file too large to display. */
async function untrackedPatch(root: string, file: string): Promise<string | null> {
  const place = path.join(root, file);
  const stat = await userFs.lstatOrNull(place);
  if (stat?.isSymbolicLink()) {
    // Read the link itself. Its destination may be a directory, missing, or outside the worktree.
    const target = await userFs.linkTarget(place);
    return notShown(file, `symbolic link to ${JSON.stringify(patchText(target))}`);
  }
  if (!stat?.isFile()) return null;
  if (stat.size > 1024 * 1024) {
    const hash = await git(root, ["hash-object", "--no-filters", "--", file]);
    return notShown(file, `larger than 1 MB, ${stat.size} bytes, blob ${hash.trim()}`);
  }
  return diffNoIndex(root, file);
}

async function unstagedDiff(root: string): Promise<{ diff: string; omittedUntracked: number }> {
  const added: string[] = [];
  const untracked = (await status(root)).files.filter((file) => file.unstaged === "?");
  const preview = untracked.slice(0, 200);
  for (const { path: file } of preview) {
    const patch = await untrackedPatch(root, file).catch(() => null);
    if (patch) added.push(patch);
  }
  const tracked = patchText(await gitPatch(root, ["diff", ...UNSTAGED_DIFF_FLAGS]));
  return { diff: tracked + added.join(""), omittedUntracked: untracked.length - preview.length };
}

/** The diff of one scope (Last turn is the server's, `turn/diff/updated`). */
export async function diff(root: string, scope: Scope, commit?: string | null): Promise<DiffAnswer> {
  switch (scope) {
    case "unstaged":
      return { scope, ...(await unstagedDiff(root)), against: "the index" };
    case "staged":
      return { scope, diff: patchText(await gitPatch(root, ["diff", "--cached", ...DIFF_FLAGS, "--find-renames"])), against: "HEAD" };
    case "commit": {
      const sha = typeof commit === "string" && /^[0-9a-fA-F]{4,64}$/.test(commit) ? commit : "HEAD";
      return { scope, diff: patchText(await gitPatch(root, ["show", "--format=", "--diff-merges=first-parent", ...DIFF_FLAGS, sha, "--"])), against: sha };
    }
    case "branch": {
      const base = await baseBranch(root);
      if (!base) return { scope, diff: "", against: null };
      const mergeBase = (await git(root, ["merge-base", base, "HEAD"]).catch(async (error: unknown) => {
        if ((await git(root, ["rev-parse", "--is-shallow-repository"])).trim() !== "true") throw error;
        throw new GitError(`This is a shallow clone: its history does not reach the commit where this branch left ${base}, so the two cannot be compared. Run "git fetch --unshallow" in the repository, then open Branch review again.`);
      })).trim();
      return { scope, diff: patchText(await gitPatch(root, ["diff", ...DIFF_FLAGS, mergeBase])), against: base };
    }
  }
}

export interface Commit {
  sha: string;
  subject: string;
  author: string;
  time: number;
}

export async function log(root: string, count = 30): Promise<Commit[]> {
  let text: string;
  try {
    text = await git(root, ["log", `-n${Math.max(1, Math.min(200, count))}`, "--format=%H%x1f%s%x1f%an%x1f%at%x1e"]);
  } catch {
    return [];
  }
  return text.split("\x1e").map((record) => record.trim()).filter(Boolean).map((record) => {
    const [sha, subject, author, time] = record.split("\x1f");
    return { sha, subject, author, time: Number(time) };
  });
}

/** A file the page names is that file: `[ab].txt` or `c*.txt` is not a pattern that also takes `b.txt` or `cd.txt`. */
const LITERAL = { GIT_LITERAL_PATHSPECS: "1" };

export async function stage(root: string, files: unknown): Promise<void> {
  const list = paths(root, files);
  const unmerged = await git(root, ["ls-files", "--unmerged", "--", ...list], undefined, undefined, LITERAL);
  if (unmerged) throw new GitError("Review cannot stage files with an unresolved conflict. Resolve and stage them in Git.");
  await git(root, ["add", "--", ...list], undefined, undefined, LITERAL);
}
export async function unstage(root: string, files: unknown): Promise<void> {
  const list = paths(root, files);
  const command = (await status(root)).head
    ? ["restore", "--staged"]
    : ["rm", "--cached", "--force", "-r", "--ignore-unmatch"];
  await git(root, [...command, "--", ...list], undefined, undefined, LITERAL);
}

function checkReviewDiff(expected: unknown, current: string): void {
  if (typeof expected !== "string" || expected !== current) {
    throw new GitError("The diff changed since Review loaded. Check the refreshed diff and try again.");
  }
}

/** Group whole Git patches by their raw header, including both halves of a type change. */
function reviewPatches(text: string): Map<string, string> {
  const patches = new Map<string, string>();
  for (const patch of text.split(/(?=^diff --git )/m)) {
    if (!patch) continue;
    const header = patch.slice(0, patch.indexOf("\n"));
    patches.set(header, (patches.get(header) ?? "") + patch);
  }
  return patches;
}

async function checkUnstaged(root: string, list: string[], expectedDiff: unknown) {
  const changed = () => new GitError("The diff changed since Review loaded. Check the refreshed diff and try again.");
  if (typeof expectedDiff !== "string" || !list.length) throw changed();
  const shown = reviewPatches(expectedDiff);
  const state = new Map((await status(root)).files.map((file) => [file.path, file.unstaged]));
  const tracked: string[] = [];
  const gone: string[] = [];
  for (const file of new Set(list.map((name) => name.split(path.sep).join("/")))) {
    const kind = state.get(file);
    if (!kind || kind === ".") throw changed();
    if (kind === "?") gone.push(file);
    else tracked.push(file);
  }

  for (const file of gone) {
    const patch = await untrackedPatch(root, file);
    if (!patch || shown.get(patch.slice(0, patch.indexOf("\n"))) !== patch) throw changed();
  }
  // The tracked diff is the last read: a save made while the untracked files were read is in it.
  if (tracked.length) {
    const bytes = await git(root, ["diff", ...UNSTAGED_DIFF_FLAGS, "--", ...tracked], undefined, undefined, LITERAL, "latin1");
    const current = reviewPatches(patchText(Buffer.from(bytes, "latin1")));
    if (current.size !== tracked.length) throw changed();
    for (const [header, patch] of current) {
      if (shown.get(header) !== patch) throw changed();
    }
  }
  return { tracked, gone };
}

/** Git can track spellings that the worktree filesystem resolves to one entry. */
async function refuseTrackedCaseAliases(root: string, selected: string[]): Promise<void> {
  const fold = (file: string) => file.normalize("NFD").toUpperCase();
  const names = new Map<string, Set<string>>();
  for (const file of selected) names.set(fold(file), new Set());
  const indexed = await git(root, ["ls-files", "-z"]);
  for (const file of indexed.split("\0").filter(Boolean).map((file) => path.normalize(file))) {
    names.get(fold(file))?.add(file);
  }
  for (const file of selected) {
    const others = names.get(fold(file))!;
    if (others.size < 2) continue;
    const target = path.join(root, file);
    const entry = await userFs.lstatOrNull(target);
    if (!entry) continue;
    for (const other of others) {
      if (other === file) continue;
      const alternate = path.join(root, other);
      const alias = await userFs.lstatOrNull(alternate);
      if (!alias || alias.dev !== entry.dev || alias.ino !== entry.ino) continue;
      // Separate hard links on a case-sensitive filesystem have the same inode.
      if (entry.nlink > 1 && await userFs.realPath(target) !== await userFs.realPath(alternate)) continue;
      throw new GitError(`cannot discard ${file}: it shares a worktree entry with ${other}`);
    }
  }
}

/** Throws away the unstaged changes shown in Review; an untracked file is deleted. */
export async function discard(root: string, files: unknown, expectedDiff: unknown): Promise<void> {
  const list = paths(root, files);
  // Before the diff check, which has to stay the last read.
  await refuseTrackedCaseAliases(root, list);
  const { tracked, gone } = await checkUnstaged(root, list, expectedDiff);
  if (tracked.length) await git(root, ["restore", "--worktree", "--", ...tracked], undefined, undefined, LITERAL);
  if (gone.length) await git(root, ["clean", "-f", "-q", "--", ...gone], undefined, undefined, LITERAL);
}

/**
 * The files a patch touches, both names of a rename or a copy, as `git apply` reads them: a hunk line may look like a
 * header, and Git quotes some names. The counts name the file a patch writes, and with --reverse the one it came from.
 */
async function patchPaths(root: string, patch: string): Promise<string[]> {
  const args = ["apply", "--whitespace=nowarn", "--recount", "--numstat", "-z"];
  const counts = await git(root, [...args, "-"], patchBytes(patch)) + await git(root, [...args, "--reverse", "-"], patchBytes(patch));
  // Each record is "added TAB removed TAB path".
  return counts.split("\0").filter(Boolean).map((record) => record.split("\t").slice(2).join("\t"));
}

/**
 * Applies a Git patch or a patch the page built from one hunk: to the index (stage), reversed to the index
 * (unstage), reversed to the work tree (revert), or reversed to both (revert a staged hunk). `checkIndex`
 * refuses a revert whose changes would stay staged, or in a commit made after `since` (Unix seconds).
 */
export async function apply(root: string, patch: unknown, options: { cached?: boolean; reverse?: boolean; index?: boolean; zeroContext?: boolean; checkIndex?: boolean; since?: number | null; expectedDiff?: unknown; beforeWrite?: () => void }): Promise<void> {
  if (typeof patch !== "string" || patch.length > MAX_OUTPUT || !/^(?:diff --git |@@ )/m.test(patch)) throw new GitError("not a patch");
  // Git reads the stand-in of a file Review does not show (`notShown`) as a new empty file.
  if (/^new file mode \d+\nPreview omitted: /m.test(patch)) throw new GitError("not a patch");
  const files = await patchPaths(root, patch);
  for (const file of files) insidePath(root, file);
  const args = ["apply", "--whitespace=nowarn", "--recount"];
  if (options.cached) args.push("--cached");
  else if (options.index) args.push("--index");
  if (options.reverse) args.push("--reverse");
  // An edit in the review pane whose change starts or ends at its hunk's edge (desktop/ui/src/diff.ts `zeroContext`).
  if (options.zeroContext) args.push("--unidiff-zero");
  if (options.expectedDiff !== undefined) {
    if (options.index) checkReviewDiff(options.expectedDiff, (await diff(root, "staged")).diff);
    else await checkUnstaged(root, files, options.expectedDiff);
  }
  const run = () => git(root, [...args, "-"], patchBytes(patch), 60_000, {}, "utf8", options.beforeWrite);
  if (!options.checkIndex || !options.reverse || options.cached || options.index) {
    await run();
    return;
  }
  // The index stays ours from the check to the revert: nothing is staged or committed between them.
  await holdingIndex(root, async () => {
    // A patch that does not fit the work tree is refused in git's own words.
    await git(root, [...args, "--check", "-"], patchBytes(patch));
    const held = await indexHoldsTurn(patch, options.since ?? null, {
      git: async (list, input) => patchText(Buffer.from(await git(root, list, input === undefined ? undefined : patchBytes(input), 60_000, LITERAL, "latin1"), "latin1")),
      read: async (file) => {
        const target = path.join(root, insidePath(root, file));
        const stat = await userFs.statOrNull(target);
        return stat?.isFile() && stat.size <= MAX_OUTPUT ? patchText(await userFs.readBytes(target)) : null;
      },
    });
    if (typeof held === "object") throw new GitError(`Ragon cannot tell whether the turn's changes to ${held.unknown} are staged or committed, so nothing was changed. Unstage the related changes, or undo their commit, and try Revert again.`);
    if (held) throw new GitError("Some of the turn's changes are staged or committed. Unstage the related changes, or undo their commit, and try Revert again.");
    await run();
  });
}

/** Runs `act` under Git's own index lock, which every command that stages or commits has to take. */
async function holdingIndex(root: string, act: () => Promise<void>): Promise<void> {
  const lock = path.resolve(root, printedPath(await git(root, ["rev-parse", "--git-path", "index.lock"])));
  try {
    await userFs.createNew(lock);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    throw new GitError(`Another Git process is using this repository. Try Revert again once it has finished; if none is running, remove ${lock}.`);
  }
  try {
    await act();
  } finally {
    await userFs.removeFile(lock);
  }
}

/** Commits what is staged, or everything first when `all` is set; resolves with the new commit's sha. */
export async function commit(root: string, message: unknown, all: boolean): Promise<string> {
  if (typeof message !== "string" || !message.trim()) throw new GitError("a commit needs a message");
  if (all) {
    if (await git(root, ["ls-files", "--unmerged", "-z"])) {
      throw new GitError("Resolve and stage the unmerged files before committing.");
    }
    await git(root, ["add", "-A"]);
  }
  try {
    await git(root, ["commit", "--quiet", "--file=-"], message.trim() + "\n");
  } catch (error) {
    if (!all || !(error instanceof GitError)) throw error;
    throw new GitError(
      `${error.message}\nInclude unstaged staged the working changes before the commit failed. Open Review → Staged to check what remains staged.`,
      error.exitCode,
    );
  }
  return (await git(root, ["rev-parse", "HEAD"])).trim();
}

/** Every value git has for a setting, in its order. */
async function configured(root: string, key: string): Promise<string[]> {
  try {
    return (await git(root, ["config", "--null", "--get-all", key])).split("\0").slice(0, -1);
  } catch (error) {
    if (error instanceof GitError && error.exitCode === 1) return [];
    throw error;
  }
}

/**
 * Where Push sends `branch`: to its upstream, or to its own name on the push remote when that is another remote or there is
 * no upstream yet. Settings that say anything else are refused, never followed: naming the target goes round git's own refusals.
 */
async function pushTarget(root: string, branch: string): Promise<{ remote: string; ref: string; first: boolean }> {
  const own = `refs/heads/${branch}`;
  const fields = "%(push:remotename)%00%(push:remoteref)%00%(upstream:track)";
  const [named, ruled, track] = (await git(root, ["for-each-ref", `--format=${fields}`, own])).trimEnd().split("\0");
  const followed = (await configured(root, `branch.${branch}.remote`)).at(-1);
  const remotes = (await git(root, ["remote"])).split("\n").filter(Boolean);
  const remote = named || (remotes.length === 1 ? remotes[0] : "origin");
  const apart = followed !== undefined && remote !== followed;
  const merges = apart ? [] : await configured(root, `branch.${branch}.merge`);
  const deleted = () => new GitError(`the upstream branch ${merges[0]} no longer exists on ${remote}: choose another upstream, or push from a terminal to create it again`);
  let upstream = merges.join(" and ");
  if (upstream && track === "[gone]") {
    // A clone of an empty repository names an upstream that never was: nothing of that remote is known then.
    if (await git(root, ["for-each-ref", "--count=1", `refs/remotes/${remote}/`])) throw deleted();
    upstream = "";
  }

  const mode = (await configured(root, "push.default")).at(-1) ?? "simple";
  const follows = mode === "upstream" || mode === "tracking";
  if (mode === "nothing") throw new GitError("push.default is nothing, so git pushes only what is named: push from a terminal, or change push.default");
  if (mode === "matching" && upstream !== own) {
    throw new GitError(`push.default is matching, but ${own} has no upstream of the same name on ${remote}: push from a terminal, or change push.default`);
  }
  if (follows && apart) {
    throw new GitError(`push.default is ${mode}, but ${own} goes to ${remote} and its upstream is on ${followed}: push from a terminal, or change push.default`);
  }
  if (upstream && upstream !== own && !(follows && merges.length === 1)) {
    // A branch started from origin/main must not land on main.
    throw new GitError(`${own} tracks ${remote} ${upstream}, not a branch of its own name: change its upstream, or push from a terminal`);
  }
  const ref = upstream || own;
  const rules = await configured(root, `remote.${remote}.push`);
  if (rules.length > 1 || (rules.length === 1 && ruled !== ref)) {
    throw new GitError(`the push rules of ${remote} (remote.${remote}.push) do not simply send ${own} to ${ref}: push from a terminal`);
  }

  // The branch may be deleted there since the last fetch; the push would create it again.
  if (upstream) {
    await git(root, ["ls-remote", "--exit-code", "--", remote, ref]).catch((error) => {
      throw error instanceof GitError && error.exitCode === 2 ? deleted() : error;
    });
  }
  return { remote, ref, first: !upstream && !apart };
}

/**
 * Pushes the current branch and nothing else, setting its upstream the first time; Force replaces that one branch, only while
 * it is as last seen. A click runs it, never a timer.
 */
export async function push(root: string, force: boolean): Promise<string> {
  const current = await status(root);
  if (!current.branch) throw new GitError("HEAD is detached: create a branch before pushing");
  if (!current.head) throw new GitError("Make an initial commit first");
  const { remote, ref, first } = await pushTarget(root, current.branch);
  const args = ["push", "--porcelain", "--no-follow-tags"];
  if (force) args.push(`--force-with-lease=${ref}`);
  if (first) args.push("--set-upstream");
  return (await git(root, [...args, "--", remote, `refs/heads/${current.branch}:${ref}`], undefined, 300_000)).trim();
}

/**
 * The forge's page for a new pull request from `branch` into `base`, prefilled, for the system's
 * browser: GitHub's compare page, GitLab's new merge request, or the repository's page. No API, no
 * token: the forge does the rest in the user's own browser session.
 */
export function pullRequestPage(remote: string, branch: string, base: string | null): string | null {
  let host: string;
  let repo: string;
  const ssh = remote.match(/^(?:[^@/]+@)?([^:/]+):(?!\/)(.+?)(?:\.git)?\/?$/);
  const url = remote.match(/^(?:https?|ssh|git):\/\/(?:[^@/]+@)?([^/:]+)(?::\d+)?\/(.+?)(?:\.git)?\/?$/);
  if (url) [host, repo] = [url[1], url[2]];
  else if (ssh) [host, repo] = [ssh[1], ssh[2]];
  else return null;
  const encode = (value: string) => value.split("/").map(encodeURIComponent).join("/");
  const target = base?.replace(/^origin\//, "") ?? null;
  if (host === "github.com" || host.startsWith("github.")) {
    return `https://${host}/${repo}/compare/${target ? `${encode(target)}...` : ""}${encode(branch)}?expand=1`;
  }
  if (host.includes("gitlab")) {
    const query = new URLSearchParams({ "merge_request[source_branch]": branch, ...(target ? { "merge_request[target_branch]": target } : {}) });
    return `https://${host}/${repo}/-/merge_requests/new?${query.toString()}`;
  }
  return `https://${host}/${repo}`;
}

/** The repository's `origin` remote, or null when it has none. */
export async function originUrl(root: string): Promise<string | null> {
  try {
    const remote = (await git(root, ["remote", "get-url", "origin"])).trim();
    return remote || null;
  } catch {
    return null;
  }
}

export async function pullRequestUrl(root: string): Promise<string> {
  const current = await status(root);
  if (!current.branch) throw new GitError("HEAD is detached: create a branch first");
  if (!current.head) throw new GitError("Make an initial commit first");
  let remote: string;
  try {
    remote = (await git(root, ["remote", "get-url", "origin"])).trim();
  } catch {
    throw new GitError("this repository has no remote named origin");
  }
  const page = pullRequestPage(remote, current.branch, await baseBranch(root));
  if (!page) throw new GitError(`no pull-request page is known for ${remote}`);
  return page;
}

/** A detached child for an editor: the window waits for its start only, and does not keep it. Rejects where it does not start. */
export function launch(command: string, args: string[], cwd: string): Promise<void> {
  const child = startProgram(command, args, { cwd, detached: true, stdio: "ignore", hold: "free" });
  child.unref();
  return new Promise((resolve, reject) => {
    child.once("spawn", resolve).on("error", reject);
  });
}

/** The local branches, the current one first, for a worktree's base. */
export async function branches(root: string): Promise<{ current: string | null; branches: string[] }> {
  const text = await git(root, ["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)", "refs/heads/"]);
  const current = (await status(root)).branch;
  const list = text.split("\n").map((line) => line.trim()).filter(Boolean).slice(0, 100);
  return { current, branches: current ? [current, ...list.filter((name) => name !== current)] : list };
}
