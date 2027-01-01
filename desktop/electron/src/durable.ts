// Replacing a file so that a power loss leaves its old content or its new: the new content is written
// beside it and synced, takes the name, and then the folder is synced. A rename alone can reach the
// disk before the data does, and then the file comes back empty.
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

/** Starts the name of every staging file here; only a process that was killed leaves one behind. */
export const STAGING = ".ragon-write-";

const beside = (target: string) => path.join(path.dirname(target), `${STAGING}${randomUUID()}.tmp`);

/**
 * Puts a name that was just given on the disk. Windows has no such call in Node, and a folder that
 * cannot be synced costs no content: after a power loss the name may still hold the old one.
 */
export function syncFolderSync(folder: string): void {
  if (process.platform === "win32") return;
  try {
    const descriptor = fs.openSync(folder, "r");
    try {
      fs.fsyncSync(descriptor);
    } finally {
      fs.closeSync(descriptor);
    }
  } catch {
    // The file itself is saved.
  }
}

export async function syncFolder(folder: string): Promise<void> {
  if (process.platform === "win32") return;
  try {
    const handle = await fs.promises.open(folder, "r");
    try {
      await handle.sync();
    } finally {
      await handle.close();
    }
  } catch {
    // The file itself is saved.
  }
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
