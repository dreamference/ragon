// The main process's reads of the user's folders (a thread's project, a repository, its worktrees),
// never on the main thread and never unbounded. On macOS the first access to a folder under
// ~/Documents, ~/Desktop or ~/Downloads waits on the system's "would like to access files" prompt
// until it is answered; a synchronous call there froze the whole app, its window and SIGTERM
// included (a Mac test, `repositories()` walking ~/Downloads). Here every call goes through
// `fs.promises`, which runs on libuv's thread pool, and gives up after `USER_FS_TIMEOUT_MS`, so an
// IPC reply comes back either way. No Electron here.

import type { Dirent, Stats } from "node:fs";
import fsp from "node:fs/promises";
import path from "node:path";

/** The calls this module makes, which a test can replace (`setUserFs`). */
export interface UserFsCalls {
  stat(place: string): Promise<Stats>;
  lstat(place: string): Promise<Stats>;
  readdir(place: string): Promise<Dirent[]>;
  realpath(place: string): Promise<string>;
  readFile(place: string): Promise<string>;
  readBytes(place: string): Promise<Buffer>;
  copyFile(from: string, to: string): Promise<void>;
  mkdir(place: string): Promise<void>;
  mkdirNew(place: string): Promise<void>;
  createNew(place: string): Promise<void>;
  writeFile(place: string, text: string): Promise<void>;
  link(from: string, to: string): Promise<void>;
  rename(from: string, to: string): Promise<void>;
  rm(place: string): Promise<void>;
  unlink(place: string): Promise<void>;
  rmdir(place: string): Promise<void>;
}

const REAL: UserFsCalls = {
  stat: (place) => fsp.stat(place),
  lstat: (place) => fsp.lstat(place),
  readdir: (place) => fsp.readdir(place, { withFileTypes: true }),
  realpath: (place) => fsp.realpath(place),
  readFile: (place) => fsp.readFile(place, "utf8"),
  readBytes: (place) => fsp.readFile(place),
  // Never over a file that is there.
  copyFile: (from, to) => fsp.copyFile(from, to, fsp.constants.COPYFILE_EXCL),
  mkdir: async (place) => {
    await fsp.mkdir(place, { recursive: true });
  },
  mkdirNew: (place) => fsp.mkdir(place),
  createNew: (place) => fsp.writeFile(place, "", { flag: "wx" }),
  writeFile: (place, text) => fsp.writeFile(place, text),
  link: (from, to) => fsp.link(from, to),
  rename: (from, to) => fsp.rename(from, to),
  rm: (place) => fsp.rm(place, { force: true }),
  unlink: (place) => fsp.unlink(place),
  rmdir: (place) => fsp.rmdir(place),
};

let calls: UserFsCalls = REAL;

/** Calls the file system has not answered yet, timed out or not (each still holds a libuv worker). */
let inFlight = 0;

/** How many reads of the user's folders are still with the file system (main.ts quits hard while any is). */
export function pendingCalls(): number {
  return inFlight;
}

/** How long one call may take before it is given up (a permission prompt nobody answers, a hung network share). */
export let USER_FS_TIMEOUT_MS = 10_000;

/** Replaces the calls and the time limit (tests); null puts the real ones back. */
export function setUserFs(replacement: Partial<UserFsCalls> | null, timeoutMs = 10_000): void {
  calls = replacement ? { ...REAL, ...replacement } : REAL;
  USER_FS_TIMEOUT_MS = timeoutMs;
}

export class UserFsTimeout extends Error {}

/** `call`, or a `UserFsTimeout` once the time limit passes (the call itself goes on in the pool). */
function bounded<T>(what: string, place: string, call: () => Promise<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(
      () => reject(new UserFsTimeout(`${place} did not answer within ${Math.round(USER_FS_TIMEOUT_MS / 1000)} s (${what}); on a Mac, answer the folder-access prompt`)),
      USER_FS_TIMEOUT_MS,
    );
    inFlight++;
    const settled = call();
    void settled.then(() => inFlight--, () => inFlight--);
    settled.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

/** The entry, or null when there is none (or it cannot be read); a timeout is thrown. */
export async function statOrNull(place: string): Promise<Stats | null> {
  try {
    return await bounded("stat", place, () => calls.stat(place));
  } catch (error) {
    if (error instanceof UserFsTimeout) throw error;
    return null;
  }
}

/** Raw target bytes distinguish links even when their names contain invalid UTF-8. */
export function linkTarget(place: string): Promise<Buffer> {
  return bounded("readlink", place, () => fsp.readlink(place, { encoding: "buffer" }));
}

/** Like `statOrNull`, without following a final link. */
export async function lstatOrNull(place: string): Promise<Stats | null> {
  try {
    return await bounded("lstat", place, () => calls.lstat(place));
  } catch (error) {
    if (error instanceof UserFsTimeout) throw error;
    return null;
  }
}

/** Whether there is an entry, "unknown" when the file system does not say (no answer in time, no access, an error). */
export async function present(place: string): Promise<boolean | "unknown"> {
  try {
    await bounded("lstat", place, () => calls.lstat(place));
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT" ? false : "unknown";
  }
}

export async function exists(place: string): Promise<boolean> {
  return (await statOrNull(place)) !== null;
}

export async function isDirectory(place: string): Promise<boolean> {
  return (await statOrNull(place))?.isDirectory() ?? false;
}

export function readdir(place: string): Promise<Dirent[]> {
  return bounded("readdir", place, () => calls.readdir(place));
}

export function readText(place: string): Promise<string> {
  return bounded("read", place, () => calls.readFile(place));
}

export function readBytes(place: string): Promise<Buffer> {
  return bounded("read", place, () => calls.readBytes(place));
}

export function copyFile(from: string, to: string): Promise<void> {
  return bounded("copy", from, () => calls.copyFile(from, to));
}

export function mkdir(place: string): Promise<void> {
  return bounded("mkdir", place, () => calls.mkdir(place));
}

/** A folder that must be new: `EEXIST` when there is an entry of that name. */
export function mkdirNew(place: string): Promise<void> {
  return bounded("mkdir", place, () => calls.mkdirNew(place));
}

/** Makes an empty file, and fails with `EEXIST` over one that is there. */
export function createNew(place: string): Promise<void> {
  return bounded("create", place, () => calls.createNew(place));
}

/** A second name for a file: `EEXIST` when the name is taken. */
export function link(from: string, to: string): Promise<void> {
  return bounded("link", to, () => calls.link(from, to));
}

/** Atomically replaces a file with another file in the same folder. */
export function replaceFile(from: string, to: string): Promise<void> {
  return bounded("rename", to, () => calls.rename(from, to));
}

/** Removes a file; none there is no error. */
export function removeFile(place: string): Promise<void> {
  return bounded("remove", place, () => calls.rm(place));
}

/**
 * Removes a link itself (a junction too), never what it points to. On Windows only a link to a folder: removed as a folder is,
 * so that a file which has taken its place, or a folder with something in it, is refused by the system.
 */
export function removeLink(place: string): Promise<void> {
  return bounded("unlink", place, () => (process.platform === "win32" ? calls.rmdir(place) : calls.unlink(place)));
}

/** Removes a folder that is empty. */
export function removeEmptyFolder(place: string): Promise<void> {
  return bounded("rmdir", place, () => calls.rmdir(place));
}

export function writeText(place: string, text: string): Promise<void> {
  return bounded("write", place, () => calls.writeFile(place, text));
}

/** A path as the file system has it: links followed, short names expanded (`platform.ts`'s `realPath`, off the main thread). */
export async function realPath(place: string): Promise<string> {
  return path.resolve(await bounded("realpath", place, () => calls.realpath(path.resolve(place))));
}

/** `realPath` for a place that exists, else the path resolved as it is. */
export async function resolvedPath(place: string): Promise<string> {
  try {
    return await realPath(place);
  } catch (error) {
    if (error instanceof UserFsTimeout) throw error;
    return path.resolve(place);
  }
}

/**
 * Which of `others` name the folder `dir` is, as the file system has it: a Windows folder may tell its names apart by case, so
 * their text does not say (tracker #2803). One that is gone, or that cannot be read, is not known to be the same.
 */
export async function sameFolders(dir: unknown, others: unknown): Promise<string[]> {
  if (typeof dir !== "string" || !path.isAbsolute(dir) || !Array.isArray(others)) return [];
  const real = await realPath(dir).catch(() => null);
  if (real === null) return [];
  const named = others.filter((other): other is string => typeof other === "string" && path.isAbsolute(other));
  const same = await Promise.all(named.map((other) => realPath(other).then((found) => found === real, () => false)));
  return named.filter((_other, index) => same[index]);
}

/** A path as `samePath` compares it: real, and folded to lower case on Windows. */
export async function pathKey(place: string, platform: NodeJS.Platform = process.platform): Promise<string> {
  const real = await resolvedPath(place);
  return platform === "win32" ? real.toLowerCase() : real;
}

/** Whether two paths name the same place (case-insensitively on Windows). */
export async function samePath(a: string, b: string, platform: NodeJS.Platform = process.platform): Promise<boolean> {
  return (await pathKey(a, platform)) === (await pathKey(b, platform));
}
