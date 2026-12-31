// Memories one by one (DESKTOP_PARITY_CLAUDE §2.7, DESKTOP §16 B17): the files the memory pipeline
// consolidates under `$CODEX_HOME/memories/` (Codex's README for `memories/`): `memory_summary.md`,
// the compact summary new threads start with, and `MEMORY.md`, the index the agent searches. Settings
// › Memories shows them and saves the user's edits; nothing else in that folder (the raw memories,
// the rollout summaries, the pipeline's git baseline) is read or written here. No Electron here.

import { createHash, randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

/** The files shown, in order, with what each is for. */
export const MEMORY_FILES = [
  { name: "memory_summary.md", about: "What every new chat starts with" },
  { name: "MEMORY.md", about: "The index the agent searches when a task needs it" },
] as const;

export type MemoryFileName = (typeof MEMORY_FILES)[number]["name"];

/** The largest file shown or saved. */
export const MEMORY_FILE_CAP = 256 * 1024;

const known = (name: unknown): name is MemoryFileName => MEMORY_FILES.some((file) => file.name === name);

/** Names the exact bytes of a file: two that read back as the same text are still two versions. */
export const versionOf = (bytes: Buffer) => createHash("sha256").update(bytes).digest("hex");

/** The memory files that exist, with their text (cut at the cap), its version and when they changed. */
export async function listMemoryFiles(codexHome: string): Promise<{ name: MemoryFileName; about: string; text: string; modified: number; cut: boolean; version: string }[]> {
  const root = path.join(codexHome, "memories");
  const found = [];
  for (const file of MEMORY_FILES) {
    const full = path.join(root, file.name);
    try {
      const stat = await fs.promises.lstat(full);
      if (!stat.isFile()) continue;
      const handle = await fs.promises.open(full, "r");
      try {
        const buffer = Buffer.alloc(Math.min(stat.size, MEMORY_FILE_CAP));
        await handle.read(buffer, 0, buffer.length, 0);
        found.push({ name: file.name, about: file.about, text: buffer.toString("utf8"), modified: stat.mtimeMs, cut: stat.size > MEMORY_FILE_CAP, version: versionOf(buffer) });
      } finally {
        await handle.close();
      }
    } catch {
      // Not made yet.
    }
  }
  return found;
}

/** Saves the user's edit of one memory file, replacing it whole (written beside it, then renamed). */
export async function writeMemoryFile(codexHome: string, name: unknown, text: unknown, version?: string): Promise<null | "changed"> {
  if (!known(name)) throw new Error("not a memory file");
  if (typeof text !== "string" || Buffer.byteLength(text) > MEMORY_FILE_CAP) throw new Error(`a memory file holds at most ${MEMORY_FILE_CAP >> 10} KB`);
  const root = path.join(codexHome, "memories");
  const full = path.join(root, name);
  const stat = await fs.promises.lstat(full).catch(() => null);
  if (!stat || !stat.isFile()) throw new Error("that memory file is not there any more");
  const temp = `${full}.ragon-${randomUUID()}.tmp`;
  const handle = await fs.promises.open(temp, "wx", 0o600);
  let published = false;
  try {
    try {
      await handle.writeFile(text);
    } finally {
      await handle.close();
    }
    if (version === undefined) {
      // Windows can briefly refuse a replacement while another save is renaming over the same file.
      for (let attempt = 1; ; attempt++) {
        try {
          await fs.promises.rename(temp, full);
          break;
        } catch (error) {
          if (process.platform !== "win32" || (error as NodeJS.ErrnoException).code !== "EPERM" || attempt >= 5) {
            throw error;
          }
          await new Promise((resolve) => setTimeout(resolve, 10 * attempt));
        }
      }
    } else {
      // Keep the comparison and publish together in this process, after the temporary file is ready. Nothing holds
      // another process off: the memory pipeline takes no lock on its files.
      const current = fs.lstatSync(full, { throwIfNoEntry: false });
      if (!current?.isFile() || current.size > MEMORY_FILE_CAP) return "changed";
      let bytes: Buffer;
      try {
        bytes = fs.readFileSync(full);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") return "changed";
        throw error;
      }
      if (versionOf(bytes) !== version) return "changed";
      fs.renameSync(temp, full);
    }
    published = true;
    return null;
  } finally {
    if (!published) await fs.promises.rm(temp, { force: true }).catch(() => undefined);
  }
}
