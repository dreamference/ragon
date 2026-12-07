// "Undo this change" and "Undo the whole task" in the plain Work view (specs/DREAMFERENCE_RAGON_DESK_WORK.md
// §6.2, §6.3, §7.3): the window runs `ragon desk undo` itself, as it runs git, so `ragon-rs/web/policy.json`
// gains no entry. The folder must be an absolute, existing folder that is neither a filesystem root nor
// the user's home; the program is the resolved `ragon`, started with an argument list (never a shell
// string), a bounded time and `$CODEX_HOME` as the launcher reads it.
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import path from "node:path";

import { command } from "./platform";
import * as userFs from "./userfs";

/** One snapshot, as `ragon desk undo --list --json` writes it. */
export interface DeskSnapshotRecord {
  id: number;
  created_at: number;
  task_id: string;
  kind: "before_change" | "before_undo";
  task_start?: boolean;
  label?: string | null;
}

/** What the page asks for: the snapshots, one change undone, or the whole task. */
export type DeskUndoRequest =
  | { dir: unknown; action: "list" }
  | { dir: unknown; action: "change"; change?: unknown }
  | { dir: unknown; action: "task" };

/** What the page gets back after an undo. */
export interface DeskUndoResult {
  restored: number;
  savedPresent: number | null;
}

const TIMEOUT_MS = 60_000;
const MAX_BUFFER = 4 << 20;
const MAX_ID = Number.MAX_SAFE_INTEGER;

/** The folder a request names, or why it is refused (the same words reach the page). */
export function vetFolder(dir: unknown, home: string): string {
  if (typeof dir !== "string" || dir.length === 0 || dir.length > 4096 || dir.includes("\0")) throw new Error("name the folder by its full path");
  if (!path.isAbsolute(dir)) throw new Error("name the folder by its full path");
  const folder = path.resolve(dir);
  const parsed = path.parse(folder);
  if (folder === parsed.root) throw new Error("Undo does not work on a whole disk");
  if (home && folder === path.resolve(home)) throw new Error("Undo works in a task folder, not in your whole home folder");
  return folder;
}

/** The arguments of `ragon desk undo` for a request: fixed words and a number, nothing the page typed as text. */
export function undoArguments(folder: string, request: DeskUndoRequest): string[] {
  const base = ["desk", "undo", "-C", folder];
  if (request.action === "list") return [...base, "--list", "--json"];
  if (request.action === "task") return [...base, "--task", "--json"];
  if (request.action === "change") {
    // No number: `ragon desk undo` restores the newest snapshot, so a second press brings the change back.
    if (request.change === undefined) return [...base, "--json"];
    const id = request.change;
    if (typeof id !== "number" || !Number.isSafeInteger(id) || id < 1 || id > MAX_ID) throw new Error("that change is not known");
    return [...base, "--change", String(id), "--json"];
  }
  throw new Error("unknown undo request");
}

async function run(ragon: string, folder: string, args: string[], env: NodeJS.ProcessEnv): Promise<string> {
  return new Promise((resolve, reject) => {
    const started = command(ragon, args);
    execFile(started.file, started.args, { cwd: folder, env, timeout: TIMEOUT_MS, maxBuffer: MAX_BUFFER, shell: started.shell, windowsHide: true }, (error, stdout, stderr) => {
      const said = String(stderr).trim() || String(stdout).trim();
      if (error) return reject(new Error(said.split("\n")[0] || "Undo did not work"));
      resolve(String(stdout));
    });
  });
}

/** `$CODEX_HOME` as the launcher reads it: the environment's, else `~/.ragon`. */
function ragonHome(home: string, env: NodeJS.ProcessEnv): string {
  return env.CODEX_HOME ? path.resolve(env.CODEX_HOME) : path.join(home, ".ragon");
}

/** Whether `inner` is `outer` or lies under it (case-folded on Windows, as `samePath` does). */
function within(outer: string, inner: string): boolean {
  const fold = (value: string) => (process.platform === "win32" ? value.toLowerCase() : value);
  const relative = path.relative(fold(outer), fold(inner));
  return relative === "" || (!relative.startsWith("..") && !path.isAbsolute(relative));
}

/**
 * The folder as the file system has it (links followed): it must exist, be a folder, and be neither a
 * disk root, the user's home, nor `$CODEX_HOME` or anything above or inside it (the stores live there).
 */
export async function resolveFolder(dir: unknown, home: string, env: NodeJS.ProcessEnv = process.env): Promise<string> {
  const lexical = vetFolder(dir, home);
  let real: string;
  try {
    real = await userFs.realPath(lexical);
    if (!(await userFs.statOrNull(real))?.isDirectory()) throw new Error("not a folder");
  } catch {
    throw new Error("that folder is not there");
  }
  if (real === path.parse(real).root) throw new Error("Undo does not work on a whole disk");
  if (home && (await userFs.samePath(real, home))) throw new Error("Undo works in a task folder, not in your whole home folder");
  const store = await userFs.resolvedPath(ragonHome(home, env));
  if (within(store, real) || within(real, store)) throw new Error("Undo does not work on Ragon's own folder");
  return real;
}

/** Whether `dir` is one of the folders the app's threads and windows work in (same place, links followed). */
export async function isWorkingFolder(known: readonly string[], dir: unknown): Promise<boolean> {
  if (typeof dir !== "string") return false;
  for (const folder of known) if (await userFs.samePath(folder, dir).catch(() => false)) return true;
  return false;
}

/** Where the store of a (real) folder keeps its list; the folder id is the SHA-256 of its path, as `ragon desk undo` makes it. */
function snapshotsFile(storeHome: string, realFolder: string): string {
  return path.join(storeHome, "desk", "undo", createHash("sha256").update(realFolder).digest("hex"), "snapshots.json");
}

/**
 * The snapshots of a folder, oldest first, as the store keeps them. A folder with no store yet answers
 * with none and starts nothing: `ragon desk undo --list` would create the store's folders on disk.
 */
export async function listSnapshots(ragon: string, dir: unknown, home: string, env: NodeJS.ProcessEnv = process.env): Promise<DeskSnapshotRecord[]> {
  const folder = await resolveFolder(dir, home, env);
  const store = await userFs.resolvedPath(ragonHome(home, env));
  if (!(await userFs.statOrNull(snapshotsFile(store, folder)))?.isFile()) return [];
  const text = await run(ragon, folder, undoArguments(folder, { dir, action: "list" }), env);
  if (!text.trim() || /^No snapshots/.test(text.trim())) return [];
  const parsed = JSON.parse(text) as unknown;
  if (!Array.isArray(parsed)) throw new Error("Undo gave no answer");
  return parsed.filter((entry): entry is DeskSnapshotRecord => typeof entry === "object" && entry !== null && typeof (entry as DeskSnapshotRecord).id === "number");
}

/**
 * Undo the newest change (or the one `change` names) or the whole task. A folder with no snapshot in
 * the store is refused first: Undo works only in a folder Ragon has worked in. The store takes a snapshot
 * of the present before it restores, so an undo can be undone.
 */
export async function undo(ragon: string, request: DeskUndoRequest, home: string, env: NodeJS.ProcessEnv = process.env): Promise<DeskUndoResult> {
  const folder = await resolveFolder(request.dir, home, env);
  if ((await listSnapshots(ragon, folder, home, env)).length === 0) throw new Error("There is nothing to undo yet");
  const text = await run(ragon, folder, undoArguments(folder, request), env);
  try {
    const outcome = JSON.parse(text) as { restored?: { id?: unknown }; saved_present?: { id?: unknown } };
    const restored = outcome.restored?.id;
    if (typeof restored !== "number") throw new Error("no restored snapshot");
    return { restored, savedPresent: typeof outcome.saved_present?.id === "number" ? outcome.saved_present.id : null };
  } catch {
    throw new Error("Undo gave no answer");
  }
}
