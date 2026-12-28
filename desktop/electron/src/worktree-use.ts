// Whether any session works in a worktree now, wherever it runs: this window, another window or a terminal
// (tracker #5155). The agent keeps `$CODEX_HOME/thread-writer-locks/<thread>.lock` while a process has the
// thread open (codex-rs/rollout `writer_lock.rs`), and writes each turn's start and end into the thread's
// rollout. A thread left open between turns does not count: the app-server keeps idle threads open.
import path from "node:path";

import * as userFs from "./userfs";

const LOCK = /^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.lock$/;
const STARTED = new Set(["task_started", "turn_started"]);
const ENDED = new Set(["task_complete", "turn_complete", "turn_aborted"]);

/** A folder's entries; none when there is no such folder, and any other failure is thrown. */
async function entries(folder: string) {
  try {
    return await userFs.readdir(folder);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
    throw error;
  }
}

/** The rollouts of `threads`, live or archived. */
async function rollouts(folder: string, threads: Set<string>, found: { thread: string; file: string }[]): Promise<void> {
  for (const entry of await entries(folder)) {
    const place = path.join(folder, entry.name);
    if (entry.isDirectory()) {
      await rollouts(place, threads, found);
      continue;
    }
    const thread = entry.name.endsWith(".jsonl") ? entry.name.slice(0, -".jsonl".length).slice(-36) : "";
    if (threads.has(thread)) found.push({ thread, file: place });
  }
}

/** Whether a rollout ends inside a turn, and the folder that turn works in. */
function turnOf(text: string): { running: boolean; cwd: string | null } {
  let running = false;
  let cwd: string | null = null;
  for (const line of text.split("\n")) {
    if (!/"(session_meta|turn_context|event_msg)"/.test(line)) continue;
    let record: { type?: string; payload?: { type?: string; cwd?: unknown } };
    try {
      record = JSON.parse(line);
    } catch {
      continue; // A line still being written.
    }
    if (record.type === "event_msg") {
      if (STARTED.has(record.payload?.type ?? "")) running = true;
      else if (ENDED.has(record.payload?.type ?? "")) running = false;
    } else if ((record.type === "session_meta" || record.type === "turn_context") && typeof record.payload?.cwd === "string") {
      cwd = record.payload.cwd;
    }
  }
  return { running, cwd };
}

/**
 * The thread whose running turn works in `checkout`, null when there is none. Throws when that cannot be
 * told: no agent home, something in it that cannot be read, or a running turn that names no folder.
 */
export async function turnRunningIn(home: string | null, checkout: string): Promise<string | null> {
  if (!home) throw new Error("there is no agent home to look for running turns in");
  const threads = new Set<string>();
  for (const entry of await entries(path.join(home, "thread-writer-locks"))) {
    const thread = LOCK.exec(entry.name)?.[1];
    if (thread) threads.add(thread);
  }
  if (!threads.size) return null;
  const found: { thread: string; file: string }[] = [];
  for (const folder of ["sessions", "archived_sessions"]) await rollouts(path.join(home, folder), threads, found);
  const root = await userFs.pathKey(checkout);
  // A thread with no rollout has written no turn yet.
  for (const { thread, file } of found) {
    const { running, cwd } = turnOf(await userFs.readText(file));
    if (!running) continue;
    if (!cwd) throw new Error(`thread ${thread} has a turn running in a folder it does not name`);
    const folder = await userFs.pathKey(cwd);
    if (folder === root || folder.startsWith(root + path.sep)) return thread;
  }
  return null;
}
