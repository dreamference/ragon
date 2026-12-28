// Check persisted writer locks and rollouts in the configured agent home, including terminal sessions.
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
  if (!text.endsWith("\n")) throw new Error("the rollout ends with an incomplete record");
  let running = false;
  let cwd: string | null = null;
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    let record: { type?: string; payload?: { type?: string; cwd?: unknown } } | null;
    try {
      record = JSON.parse(line);
    } catch {
      throw new Error("the rollout contains an invalid JSON record");
    }
    if (!record || typeof record.type !== "string") throw new Error("the rollout contains a record without a type");
    if (record.type === "event_msg") {
      if (STARTED.has(record.payload?.type ?? "")) running = true;
      else if (ENDED.has(record.payload?.type ?? "")) running = false;
    } else if ((record.type === "session_meta" || record.type === "turn_context") && typeof record.payload?.cwd === "string") {
      cwd = record.payload.cwd;
    }
  }
  return { running, cwd };
}

async function lockedThreads(home: string): Promise<Set<string>> {
  const threads = new Set<string>();
  for (const entry of await entries(path.join(home, "thread-writer-locks"))) {
    const thread = LOCK.exec(entry.name)?.[1];
    if (thread) threads.add(thread);
  }
  return threads;
}

/** A running writer in `checkout`, null if none is visible, or an error if a lock cannot be resolved. */
export async function turnRunningIn(home: string | null, checkout: string): Promise<string | null> {
  if (!home) throw new Error("there is no agent home to look for running turns in");
  const threads = await lockedThreads(home);
  const found: { thread: string; file: string }[] = [];
  if (threads.size) {
    for (const folder of ["sessions", "archived_sessions"]) await rollouts(path.join(home, folder), threads, found);
  }
  const root = await userFs.pathKey(checkout);
  const inside = (place: string) => place === root || place.startsWith(root + path.sep);
  const resolved = new Set<string>();
  for (const { thread, file } of found) {
    let turn: ReturnType<typeof turnOf>;
    try {
      turn = turnOf(await userFs.readText(file));
    } catch (error) {
      throw new Error(`the rollout for writer ${thread} cannot be read to its end (${(error as Error).message})`);
    }
    const { running, cwd } = turn;
    if (!cwd || !path.isAbsolute(cwd)) throw new Error(`the rollout for writer ${thread} does not name its working folder`);
    resolved.add(thread);
    if (!running) continue;
    const spelled = path.resolve(cwd);
    if (inside(process.platform === "win32" ? spelled.toLowerCase() : spelled)) return thread;
    // A symlink or an alternate spelling may have stopped resolving when removal moved the checkout aside.
    const real = await userFs.realPath(cwd);
    if (inside(process.platform === "win32" ? real.toLowerCase() : real)) return thread;
  }
  for (const thread of await lockedThreads(home)) {
    if (!resolved.has(thread)) throw new Error(`writer ${thread} has no readable rollout`);
  }
  return null;
}
