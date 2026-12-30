import { spawn } from "node:child_process";
import { constants, type BigIntStats } from "node:fs";
import fs, { type FileHandle } from "node:fs/promises";
import path from "node:path";

import * as userFs from "./userfs";
import { parseToml } from "./toml";

export const FILE_EDIT_LIMIT = 1024 * 1024;
const decoder = new TextDecoder("utf-8", { fatal: true });
const WINDOWS_DRIVE = /^[a-z]:[\\/]/i;
const WINDOWS_SHARE = /^(?:[\\/]{2}(?![?.][\\/])|[\\/]{2}\?[\\/]UNC[\\/])/i;
const SHARE_REFUSAL = "Editing files on a network share is not supported here.";

/** Only user settings can enable desktop file editing. */
export async function desktopFileEdit(config: string): Promise<boolean> {
  try {
    const data = parseToml(await userFs.readText(config)) as { features?: { desktop_file_edit?: unknown } };
    return data.features?.desktop_file_edit === true;
  } catch {
    return false;
  }
}

function normalFile(place: unknown): place is string {
  const paths = process.platform === "win32" ? path.win32 : path;
  if (typeof place !== "string" || !paths.isAbsolute(place) || place.includes("\0")) return false;
  if (process.platform === "win32" && !WINDOWS_DRIVE.test(place)) return false;
  const rest = place.slice(paths.parse(place).root.length);
  const parts = rest.split(process.platform === "win32" ? /[\\/]/ : "/");
  return !parts.some((part) => part.toLowerCase() === ".git" ||
    (process.platform === "win32" && (part.includes(":") || /[ .]$/.test(part))));
}

function regular(stat: BigIntStats): boolean {
  return stat.isFile() && stat.nlink === 1n && stat.size <= BigInt(FILE_EDIT_LIMIT);
}

function sameFile(a: BigIntStats, b: BigIntStats): boolean {
  return a.dev === b.dev && a.ino === b.ino;
}

function sameVersion(a: BigIntStats, b: BigIntStats): boolean {
  return sameFile(a, b) && a.size === b.size && a.mtimeNs === b.mtimeNs && a.ctimeNs === b.ctimeNs;
}

async function scopedFile(place: unknown, roots: string[]): Promise<string> {
  const windows = process.platform === "win32";
  if (windows && typeof place === "string" && WINDOWS_SHARE.test(place)) throw new Error(SHARE_REFUSAL);
  if (!normalFile(place)) throw new Error("Choose a file outside Git metadata.");
  // A mapped drive resolves to its share.
  const found = await userFs.realPath(place);
  if (windows && WINDOWS_SHARE.test(found)) throw new Error(SHARE_REFUSAL);
  if (!normalFile(found)) throw new Error("Choose a file outside Git metadata.");
  for (const root of roots) {
    if (!normalFile(root)) continue;
    const directory = await userFs.realPath(root).catch(() => null);
    if (!directory || !normalFile(directory)) continue;
    const prefix = directory.endsWith(path.sep) ? directory : directory + path.sep;
    if (found.startsWith(prefix) && found !== directory) return found;
  }
  throw new Error("Choose a file inside this task's folder or an open project.");
}

function textBytes(bytes: Buffer): void {
  if (bytes.includes(0)) throw new Error("Only UTF-8 text files can be edited.");
  decoder.decode(bytes);
}

async function readBytes(handle: FileHandle): Promise<Buffer> {
  const data = Buffer.alloc(FILE_EDIT_LIMIT + 1);
  let length = 0;
  while (length < data.length) {
    const { bytesRead } = await handle.read(data, length, data.length - length, length);
    if (bytesRead === 0) return data.subarray(0, length);
    length += bytesRead;
  }
  throw new Error("This file exceeds the 1 MiB editing limit.");
}

/** macOS cp carries extended attributes from the already-validated open file. */
function copyMacFile(source: FileHandle, target: string): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn("/bin/cp", ["/dev/fd/3", target], {
      stdio: ["ignore", "ignore", "ignore", source.fd],
    });
    child.once("error", reject);
    child.once("close", (code) => {
      if (code === 0) resolve();
      else reject(new Error("Could not preserve the file's extended attributes."));
    });
  });
}

export type FileSave = { saved: true } | { saved: false; current: string };

export class FileEdits {
  private readonly saving = new Set<string>();

  async canEdit(place: unknown, roots: string[]): Promise<boolean> {
    try {
      return regular(await fs.lstat(await scopedFile(place, roots), { bigint: true }));
    } catch {
      return false;
    }
  }

  async save(place: unknown, roots: string[], expected: unknown, text: unknown): Promise<FileSave> {
    if (typeof expected !== "string" || expected.length > Math.ceil(FILE_EDIT_LIMIT / 3) * 4 ||
      typeof text !== "string" || Buffer.byteLength(text) > FILE_EDIT_LIMIT) {
      throw new Error("File edits are limited to 1 MiB of text.");
    }
    const before = Buffer.from(expected, "base64");
    const replacement = Buffer.from(text);
    if (before.toString("base64") !== expected) throw new Error("Read the file again before saving.");
    textBytes(replacement);
    const file = await scopedFile(place, roots);
    if (this.saving.has(file)) throw new Error("A save is already in progress for this file.");
    this.saving.add(file);
    let staging: string | undefined;
    try {
      const entry = await fs.lstat(file, { bigint: true });
      if (!regular(entry)) throw new Error("Choose an existing, regular text file under 1 MiB.");
      // Open the existing inode without creating or truncating it. Validate the handle before writing.
      const flags = constants.O_RDWR | (process.platform === "win32" ? 0 : constants.O_NOFOLLOW | constants.O_NONBLOCK);
      const handle = await fs.open(file, flags);
      let opened: BigIntStats;
      try {
        opened = await handle.stat({ bigint: true });
        if (!regular(opened) || !sameFile(entry, opened)) throw new Error("The file was replaced. Open it again.");
        const current = await readBytes(handle);
        const stillScoped = await scopedFile(place, roots);
        const linked = await fs.lstat(file, { bigint: true });
        const latest = await handle.stat({ bigint: true });
        if (stillScoped !== file || !regular(linked) || !regular(latest) ||
          !sameVersion(opened, linked) || !sameVersion(opened, latest)) {
          throw new Error("The file changed while saving. Try again to see the new version.");
        }
        if (!before.equals(current)) return { saved: false, current: current.toString("base64") };
        textBytes(current);
        staging = await fs.mkdtemp(path.join(path.dirname(file), ".ragon-save-"));
        if (process.platform === "darwin") {
          await copyMacFile(handle, path.join(staging, "replacement"));
        }
      } finally {
        await handle.close();
      }

      const temporary = path.join(staging, "replacement");
      const mac = process.platform === "darwin";
      const output = await fs.open(temporary, mac ? constants.O_WRONLY | constants.O_NOFOLLOW : "wx", 0o600);
      try {
        await output.writeFile(replacement);
        if (mac) await output.truncate(replacement.length);
        if (process.platform !== "win32") {
          const owner = await output.stat({ bigint: true });
          if (owner.uid !== opened.uid || owner.gid !== opened.gid) {
            await output.chown(Number(opened.uid), Number(opened.gid));
          }
        }
        await output.chmod(Number(opened.mode & 0o777n));
        await output.sync();
      } finally {
        await output.close();
      }
      const stillScoped = await scopedFile(place, roots);
      const linked = await fs.lstat(file, { bigint: true });
      if (stillScoped !== file || !regular(linked) || !sameVersion(opened, linked)) {
        throw new Error("The file changed while saving. Try again to see the new version.");
      }
      await fs.rename(temporary, file);
      return { saved: true };
    } finally {
      try {
        if (staging) await fs.rm(staging, { recursive: true, force: true });
      } finally {
        this.saving.delete(file);
      }
    }
  }
}
