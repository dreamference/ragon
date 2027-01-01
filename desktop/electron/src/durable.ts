// Replacing a file so that a power loss leaves its old content or its new: the new content is written
// beside it and synced, takes the name, and then the folder is synced. A rename alone can reach the
// disk before the data does, and then the file comes back empty.
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

/** A staging file's name says which process writes it. */
const beside = (target: string) => path.join(path.dirname(target), `.ragon-write-${process.pid}.${randomUUID()}.tmp`);

const STAGED = /^\.ragon-write-(\d+)\..+\.tmp$/;
const HOUR = 3600 * 1000;

/**
 * Whether `file` is what a killed app left of a write: its process is gone, and it is over an hour
 * old, since a process of another computer that shares the folder cannot be seen from here.
 */
export function abandoned(file: string): boolean {
  const writer = STAGED.exec(path.basename(file))?.[1];
  if (!writer) return false;
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if (!stat || Date.now() - stat.mtimeMs < HOUR) return false;
  try {
    process.kill(Number(writer), 0);
    return false;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ESRCH";
  }
}

/** Windows flushes only what was opened for writing, and can open a folder so; elsewhere a folder opens only for reading. */
const folderAccess = () => process.platform === "win32" ? "r+" : "r";

/**
 * Some file systems cannot sync a folder, or refuse to open it: the file itself is saved then, and
 * that is all there is to have. A disk that fails is an error, as the new name may be lost.
 */
function unlessDiskFails(error: unknown): void {
  if (["EIO", "ENOSPC", "EDQUOT"].includes((error as NodeJS.ErrnoException).code ?? "")) throw error;
}

/** Puts the names in `folder` on the disk. */
export function syncFolderSync(folder: string): void {
  try {
    const descriptor = fs.openSync(folder, folderAccess());
    try {
      fs.fsyncSync(descriptor);
    } finally {
      fs.closeSync(descriptor);
    }
  } catch (error) {
    unlessDiskFails(error);
  }
}

export async function syncFolder(folder: string): Promise<void> {
  try {
    const handle = await fs.promises.open(folder, folderAccess());
    try {
      await handle.sync();
    } finally {
      await handle.close();
    }
  } catch (error) {
    unlessDiskFails(error);
  }
}

/** The folders that hold a new name once `mkdir` made `first` and everything below it down to `folder`. */
function above(folder: string, first: string | undefined): string[] {
  const holders: string[] = [];
  if (first === undefined) return holders;
  for (let at = path.resolve(folder); at !== path.dirname(at); at = path.dirname(at)) {
    holders.push(path.dirname(at));
    if (path.toNamespacedPath(at) === path.toNamespacedPath(first)) break;
  }
  return holders;
}

/** Makes `folder` and those above it that are missing, and puts their names on the disk. */
export function makeFolderSync(folder: string, mode?: number): void {
  for (const holder of above(folder, fs.mkdirSync(folder, { recursive: true, mode }))) syncFolderSync(holder);
}

export async function makeFolder(folder: string): Promise<void> {
  for (const holder of above(folder, await fs.promises.mkdir(folder, { recursive: true }))) await syncFolder(holder);
}

/** The file that writing to `file` in place writes: where its links lead, also when nothing is there yet. */
function written(file: string): string {
  let target = file;
  for (let hops = 0; hops < 40; hops += 1) {
    if (!fs.lstatSync(target, { throwIfNoEntry: false })?.isSymbolicLink()) return target;
    target = path.resolve(fs.realpathSync(path.dirname(target)), fs.readlinkSync(target));
  }
  throw Object.assign(new Error(`ELOOP: too many links at ${file}`), { code: "ELOOP" });
}

export interface ReplaceOptions {
  /** The file's access, whatever the umask; without it a new file's. */
  mode?: number;
  /** As writing in place did: through a link, keeping the owner and mode of a file that is there, and not over a read-only one. */
  through?: boolean;
  /** Asked last, right before the new content takes the name: `true` leaves the file as it is. */
  unless?: () => boolean;
  /** Only where nothing has the name yet; a file that came there meanwhile stays. */
  fresh?: boolean;
}

/** Windows can briefly refuse a replacement while another program has the old file open. */
const refusedForNow = (error: unknown, attempt: number) =>
  process.platform === "win32" && (error as NodeJS.ErrnoException).code === "EPERM" && attempt < 5;

function renameSync(staging: string, target: string): void {
  for (let attempt = 1; ; attempt++) {
    try {
      return fs.renameSync(staging, target);
    } catch (error) {
      if (!refusedForNow(error, attempt)) throw error;
      // A synchronous writer has nothing to wait on: 100 ms in all at the most.
      for (const until = performance.now() + 10 * attempt; performance.now() < until;);
    }
  }
}

/** Writes `data` as the whole of `file`; `false` when `unless` or `fresh` held it back. */
export function replaceFileSync(file: string, data: string, { mode, through = false, unless, fresh = false }: ReplaceOptions = {}): boolean {
  const target = through ? written(file) : file;
  const held = through ? fs.statSync(target, { throwIfNoEntry: false }) : undefined;
  if (held) {
    fs.accessSync(target, fs.constants.W_OK);
    mode = held.mode & 0o777;
  }
  const staging = beside(target);
  try {
    const descriptor = fs.openSync(staging, "wx", mode === undefined ? 0o666 : 0o600);
    try {
      const made = held && fs.fstatSync(descriptor);
      // Refused when the owner cannot be kept: the file would change hands.
      if (made && (made.uid !== held.uid || made.gid !== held.gid)) fs.fchownSync(descriptor, held.uid, held.gid);
      if (mode !== undefined) fs.fchmodSync(descriptor, mode);
      fs.writeFileSync(descriptor, data);
      fs.fsyncSync(descriptor);
    } finally {
      fs.closeSync(descriptor);
    }
    if (unless?.()) return false;
    if (fresh) fs.linkSync(staging, target);
    else renameSync(staging, target);
  } catch (error) {
    if (fresh && (error as NodeJS.ErrnoException).code === "EEXIST") return false;
    throw error;
  } finally {
    fs.rmSync(staging, { force: true });
  }
  syncFolderSync(path.dirname(target));
  return true;
}

/** Writes a new file and syncs it; the caller gives it its name. */
export async function stage(staging: string, data: string, mode?: number): Promise<void> {
  await fs.promises.writeFile(staging, data, { flag: "wx", mode, flush: true });
}

/** Gives a synced staging file the name of the file it replaces. */
export async function publish(staging: string, target: string): Promise<void> {
  for (let attempt = 1; ; attempt++) {
    try {
      await fs.promises.rename(staging, target);
      break;
    } catch (error) {
      if (!refusedForNow(error, attempt)) throw error;
      await new Promise((resolve) => setTimeout(resolve, 10 * attempt));
    }
  }
  await syncFolder(path.dirname(target));
}

export async function replaceFile(file: string, data: string, mode?: number): Promise<void> {
  const staging = beside(file);
  try {
    await stage(staging, data, mode);
    await publish(staging, file);
  } finally {
    await fs.promises.rm(staging, { force: true });
  }
}

/** `written` for a place that may be on a slow share. */
async function chosen(file: string): Promise<string> {
  let target = file;
  for (let hops = 0; hops < 40; hops += 1) {
    const link = await fs.promises.readlink(target).catch(() => null);
    if (link === null) return target;
    target = path.resolve(await fs.promises.realpath(path.dirname(target)), link);
  }
  throw new Error(`Too many links at ${file}.`);
}

/**
 * Writes a file the user named, such as an export. One that is there keeps its owner, mode and access
 * list (on Windows it takes its folder's); another name of it, a hard link, keeps the old content.
 */
export async function saveChosenFile(file: string, data: string): Promise<void> {
  const target = await chosen(file);
  const held = await fs.promises.stat(target).catch((error: NodeJS.ErrnoException) => {
    if (error.code === "ENOENT") return null;
    throw error;
  });
  if (held) await fs.promises.access(target, fs.constants.W_OK);
  if (!held || process.platform === "win32") return replaceFile(target, data);
  const staging = beside(target);
  try {
    // Node copies no access list; `cp -p` does.
    await new Promise<void>((resolve, reject) => {
      execFile("/bin/cp", ["-p", target, staging], (error) => error ? reject(error) : resolve());
    });
    const handle = await fs.promises.open(staging, "r+");
    try {
      const made = await handle.stat();
      if (made.uid !== held.uid || made.gid !== held.gid) {
        throw new Error(`${path.basename(target)} belongs to another account or group. Choose another name.`);
      }
      await handle.truncate();
      await handle.writeFile(data);
      await handle.sync();
    } finally {
      await handle.close();
    }
    await publish(staging, target);
  } finally {
    await fs.promises.rm(staging, { force: true });
  }
}
