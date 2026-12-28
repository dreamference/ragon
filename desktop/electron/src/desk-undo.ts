// "Undo this change" and "Undo the whole task" in the plain Work view (specs/DREAMFERENCE_RAGON_DESK_WORK.md
// §6.2, §6.3, §7.3): the window runs `ragon desk undo` itself, as it runs git, so `ragon-rs/web/policy.json`
// gains no entry. The folder must be an absolute, existing folder that is neither a filesystem root nor
// the user's home; the program is the resolved `ragon`, started with an argument list (never a shell
// string), a bounded time and `$CODEX_HOME` as the launcher reads it.
import { createHash } from "node:crypto";
import path from "node:path";

import { command } from "./platform";
import * as userFs from "./userfs";
import { parseToml } from "./toml";
import { execTimed, ONLY_READS, resultLost } from "../../shared/server";

/** One snapshot, as `ragon desk undo --list --json` writes it. */
export interface DeskSnapshotRecord {
  id: number;
  created_at: number;
  task_id: string;
  kind: "before_change" | "before_undo";
  task_start?: boolean;
  label?: string | null;
  /** Set on the state an "Undo this change" saved: the snapshot it went back to. */
  stepped_to?: number;
}

/** What the page gets back after an undo. */
export interface DeskUndoResult {
  restored: number;
  savedPresent: number | null;
  notes?: string[];
}

const TIMEOUT_MS = 60_000;
const MAX_BUFFER = 4 << 20;

/** Undo IPC requires the app user's own opt-in on every request. */
export async function requireDeskWork(configHome: string | null): Promise<void> {
  const enabled = configHome
    ? await userFs.readText(path.join(configHome, "config.toml")).then((text) => {
        const features = parseToml(text).features;
        return typeof features === "object" && features !== null && "desk_work" in features && features.desk_work === true;
      }).catch(() => false)
    : false;
  if (!enabled) throw new Error("Desk work is off");
}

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

/** The arguments of `ragon desk undo`: a list request or one server-selected snapshot. */
export function undoArguments(folder: string, snapshot?: unknown): string[] {
  const base = ["desk", "undo", "-C", folder];
  if (snapshot === undefined) return [...base, "--list", "--json"];
  if (typeof snapshot !== "number" || !Number.isSafeInteger(snapshot) || snapshot < 1) throw new Error("that change is not known");
  return [...base, "--change", String(snapshot), "--json"];
}

/** Restoring a folder must not roll back a newer task's snapshot. */
export function snapshotsForTask(records: DeskSnapshotRecord[], task: string): DeskSnapshotRecord[] {
  if (records.at(-1)?.task_id !== task) return [];
  return records.filter((record) => record.task_id === task);
}

async function run(ragon: string, folder: string, args: string[], env: NodeJS.ProcessEnv): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    const started = command(ragon, args);
    execTimed(started.file, started.args, { cwd: folder, env, timeout: TIMEOUT_MS, maxBuffer: MAX_BUFFER, shell: started.shell, windowsHide: true, look: args.includes("--list") ? ONLY_READS : "Look at the files in the folder: each may be as before the undo or after it." }, (error, stdout, stderr) => {
      const said = String(stderr).trim() || String(stdout).trim();
      if (error) {
        const lost = resultLost(error, stderr);
        // The page knows these first words, and does not say that the undo did not work (ui/src/desk-undo.ts).
        const unsure = !args.includes("--list") && (error.ran === "maybe" || error.ran === "yes") ? "It is not certain that the undo worked. " : "";
        return reject(new Error(lost ? unsure + lost : said.split("\n")[0] || "Undo did not work"));
      }
      resolve({ stdout: String(stdout), stderr: String(stderr) });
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
  const { stdout: text } = await run(ragon, folder, undoArguments(folder), env);
  if (!text.trim() || /^No snapshots/.test(text.trim())) return [];
  const parsed = JSON.parse(text) as unknown;
  if (!Array.isArray(parsed)) throw new Error("Undo gave no answer");
  return parsed.filter((entry): entry is DeskSnapshotRecord => typeof entry === "object" && entry !== null && typeof (entry as DeskSnapshotRecord).id === "number");
}

/**
 * One undo: "change" goes one change further back on every call, "task" to the task's start, "back" brings
 * back what the last "change" undid (only while nothing newer was recorded).
 */
export async function undo(ragon: string, dir: string, task: string, target: "change" | "task" | "back", home: string, env: NodeJS.ProcessEnv = process.env): Promise<DeskUndoResult> {
  const folder = await resolveFolder(dir, home, env);
  const records = snapshotsForTask(await listSnapshots(ragon, folder, home, env), task);
  const last = records.at(-1);
  if (target === "back" && last?.stepped_to === undefined) throw new Error("There is nothing to bring back");
  const snapshot = target === "task" ? records.find((record) => record.kind === "before_change" && record.task_start === true) : last;
  if (!snapshot) throw new Error("There is nothing to undo yet");
  const args = target !== "change"
    ? [...undoArguments(folder, snapshot.id), "--for-task", task]
    : ["desk", "undo", "-C", folder, "--latest-for-task", task, "--json"];
  const { stdout, stderr } = await run(ragon, folder, args, env);
  try {
    const outcome = JSON.parse(stdout) as { restored?: { id?: unknown }; saved_present?: { id?: unknown } };
    const restored = outcome.restored?.id;
    if (typeof restored !== "number") throw new Error("no restored snapshot");
    const savedPresent = typeof outcome.saved_present?.id === "number" ? outcome.saved_present.id : null;
    const notes = stderr.split(/\r?\n/).filter((line) => line.startsWith("Note: "));
    return notes.length ? { restored, savedPresent, notes } : { restored, savedPresent };
  } catch {
    throw new Error("Undo gave no answer");
  }
}
