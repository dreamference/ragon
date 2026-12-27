// What differs on Windows for the main process (DESKTOP_PARITY Phase 3 item 12):
// comparing paths (git answers with forward slashes and long names, Node's temporary folder can be
// an 8.3 short name, and case does not matter), running a `.cmd` (a script stand-in, or a wrapper a
// user put on Path) where an `.exe` is usual, and the shell a project's task runs in. No Electron here.

import fs from "node:fs";
import path from "node:path";
import { bareNames, commandShell, FULL, hasEnding, isBatch, isExact, pathFolders, quoteForCmd } from "../../shared/programs";

const windows = (platform: NodeJS.Platform) => platform === "win32";

/** A path as the file system has it: links followed, short names expanded, separators the platform's. */
export function realPath(place: string): string {
  return path.resolve(fs.realpathSync.native(path.resolve(place)));
}

/** Whether two paths name the same place (case-insensitively on Windows). */
export function samePath(a: string, b: string, platform: NodeJS.Platform = process.platform): boolean {
  const left = realPath(a);
  const right = realPath(b);
  return windows(platform) ? left.toLowerCase() === right.toLowerCase() : left === right;
}

/** `realPath` for a place that exists, else the path resolved as it is. */
export function resolvedPath(place: string): string {
  return fs.existsSync(place) ? realPath(place) : path.resolve(place);
}

/** A path as `samePath` compares it: real, and folded to lower case on Windows. */
export function pathKey(place: string, platform: NodeJS.Platform = process.platform): string {
  const real = resolvedPath(place);
  return windows(platform) ? real.toLowerCase() : real;
}

/**
 * How to start `file` with `args`: as it is, or on Windows, for a `.cmd`/`.bat`, through cmd.exe
 * with each argument quoted (Node refuses to start those files without a shell). What this returns is for
 * `execTimed` and `startProgram` only: their line switches on what the quoting needs, and Node's own shell cannot.
 */
export function command(file: string, args: string[], platform: NodeJS.Platform = process.platform): { file: string; args: string[]; shell: boolean } {
  if (windows(platform) && isBatch(file)) return { file: quoteForCmd(file), args: args.map(quoteForCmd), shell: true };
  return { file, args, shell: false };
}

/** Where a program is looked for; tests replace both, to ask for another system's rules. */
export interface Looking {
  /** The folder a name that is not full is read in, as this process reads it. */
  from?: string;
  /** Whether a path is a file that can be run. */
  isFile?: (file: string) => boolean;
}

/**
 * `place` as a name that is read alike in every folder, or null where there is none. `\tools\git.exe` is
 * absolute to Node, but it is on the drive of whoever reads it, and a program is started in other folders
 * than this process's: a project on another drive would give its own file. So it is refused, wherever this
 * process stands. Whoever looks at a file to start it takes this name first, looks at it, and starts it unchanged.
 */
export function fullName(place: string, platform: NodeJS.Platform = process.platform, from: string = process.cwd()): string | null {
  if (!windows(platform)) return path.posix.isAbsolute(place) ? place : path.posix.resolve(from, place);
  if (FULL.test(place)) return place;
  if (!FULL.test(from) || /^[\\/]/.test(place)) return null;
  const full = path.win32.resolve(from, place);
  return FULL.test(full) ? full : null;
}

function runnable(file: string, platform: NodeJS.Platform): boolean {
  try {
    if (!fs.statSync(file).isFile()) return false;
    if (!windows(platform)) fs.accessSync(file, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/**
 * The full name of `place`, a program named with its folder, or null where there is no such file. Never a
 * file beside it with another ending. On Windows a name without an ending is no program's, so there is no
 * answer for one, nor for one that Windows reads as another (`isExact`).
 */
export function programFile(place: string, platform: NodeJS.Platform = process.platform, looking: Looking = {}): string | null {
  const full = fullName(place, platform, looking.from);
  if (full === null || (windows(platform) && !(hasEnding(full) && isExact(full)))) return null;
  const isFile = looking.isFile ?? ((file) => runnable(file, platform));
  return isFile(full) ? full : null;
}

/** The program a bare `name` stands for in `folder`, by its full name with its ending, or null. */
export function programIn(folder: string, name: string, platform: NodeJS.Platform = process.platform, looking: Looking = {}): string | null {
  const rules = windows(platform) ? path.win32 : path.posix;
  for (const each of windows(platform) ? bareNames(name) : [name]) {
    const found = programFile(rules.join(folder, each), platform, looking);
    if (found) return found;
  }
  return null;
}

/**
 * Where a program named without a folder is on PATH, by its full name (`programIn`), or null. Node on
 * Windows looks for such a name in the child's `cwd` before PATH, and a PATH entry that is empty or
 * relative is read against that `cwd` on every platform: a repository that ships its own `git.exe` would
 * be run by opening its review pane. Only full PATH entries count here. An absolute `name` is the user's own
 * choice: on Windows that file, where it says its drive, or none.
 */
export function programOnPath(name: string, platform: NodeJS.Platform = process.platform, pathEnv: string = process.env.PATH ?? "", looking: Looking = {}): string | null {
  const rules = windows(platform) ? path.win32 : path.posix;
  if (rules.isAbsolute(name)) return windows(platform) ? programFile(name, platform, looking) : name;
  for (const folder of windows(platform) ? pathFolders(pathEnv) : pathEnv.split(rules.delimiter).filter(rules.isAbsolute)) {
    const found = programIn(folder, name, platform, looking);
    if (found) return found;
  }
  return null;
}

/**
 * A copy of `env` with `folder` first on the program path, for a child process. `process.env` finds
 * `Path` by any spelling on Windows, but a plain copy of it does not, and of two spellings a child
 * gets only one: there the copy holds a single `PATH`, with the value of every spelling after
 * `folder`. That name because Codex's `shell_environment_policy.set.PATH` (a desk folder's) must
 * replace it, not stand beside it.
 */
export function withPathFirst(env: NodeJS.ProcessEnv, folder: string, platform: NodeJS.Platform = process.platform): NodeJS.ProcessEnv {
  if (!windows(platform)) return { ...env, PATH: `${folder}:${env.PATH ?? ""}` };
  const copy = { ...env };
  const values = new Set<string>();
  // Sorted, so `PATH` comes before `Path`, as Node picks between them.
  for (const name of Object.keys(env).sort()) {
    if (name.toUpperCase() !== "PATH") continue;
    if (env[name]) values.add(env[name]);
    delete copy[name];
  }
  copy.PATH = [folder, ...values].join(";");
  return copy;
}

/** The shell a project's task runs in, and how it is handed a script: the user's login shell, or cmd.exe on Windows. */
export function taskShell(script: string, platform: NodeJS.Platform = process.platform, env: NodeJS.ProcessEnv = process.env): { file: string; args: string[] } {
  if (windows(platform)) return { file: commandShell(env), args: ["/d", "/s", "/c", script] };
  return { file: env.SHELL || "/bin/bash", args: ["-l", "-c", script] };
}

/** A path relative to a folder, with forward slashes whatever the platform (for files the page shows and compares). */
export function slashed(relative: string): string {
  return relative.split(path.sep).join("/");
}
