// Check persisted writer locks and rollouts in the configured agent home, including terminal sessions
// (tracker #5155). While a process has a thread open it holds a lock on
// `$CODEX_HOME/thread-writer-locks/<thread>.lock` (codex-rs/rollout `writer_lock.rs`), and it writes each
// turn's start and end into the thread's rollout. After a crash the file stays and the lock is gone, so a file
// counts only while its lock is held. A thread left open between turns does not count: the app-server keeps
// idle threads open.
import { spawn } from "node:child_process";
import fs from "node:fs";
import fsp from "node:fs/promises";
import path from "node:path";

import * as userFs from "./userfs";

const LOCK = /^([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\.lock$/;
/** `rollout-<time>-<thread>.jsonl`; a reverted thread goes on in `rollout-<time>-<thread>_<segment>.jsonl`. */
const ROLLOUT = /^rollout-(\d{4}-\d{2}-\d{2}T\d{2}-\d{2}-\d{2})-([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12})(?:_([0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}))?\.jsonl(\.zst)?$/;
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

interface Rollout {
  file: string;
  /** Orders a thread's segments as the agent does: by time, then by the segment's id; a plain file goes before its compressed copy. */
  order: string;
  compressed: boolean;
}

/** The newest rollout of each of `threads`, live or archived. */
async function newestRollouts(folder: string, threads: Set<string>, newest: Map<string, Rollout>): Promise<void> {
  for (const entry of await entries(folder)) {
    const file = path.join(folder, entry.name);
    if (entry.isDirectory()) {
      await newestRollouts(file, threads, newest);
      continue;
    }
    const name = ROLLOUT.exec(entry.name);
    if (!name || !threads.has(name[2])) continue;
    const [, time, thread, segment, zst] = name;
    const order = `${time} ${segment ?? thread} ${zst ? 0 : 1}`;
    const known = newest.get(thread);
    if (!known || order > known.order) newest.set(thread, { file, order, compressed: Boolean(zst) });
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

/** Asks the app's own server where a thread it has open works; null when it does not know the thread. */
type OpenThreads = (thread: string) => Promise<string | null>;
let openThreads: OpenThreads | null = null;

/** Sets how an open thread that has written no rollout yet is placed; null forgets it. */
export function setOpenThreads(lookup: OpenThreads | null): void {
  openThreads = lookup;
}

const HELD = new Set(["EAGAIN", "EWOULDBLOCK", "EBUSY"]);
/** `O_EXLOCK` of <fcntl.h> on macOS, which Node does not name: open(2) then takes the lock flock(2) takes. */
const MAC_O_EXLOCK = 0x20;
/** How long the agent may keep its coordination lock, which it holds for an instant. */
const COORDINATION_MS = 5_000;
/** flock(2) on file descriptor 3, without waiting: exit code 0 took it, 75 found it held, anything else says nothing. */
const PYTHON_FLOCK = "import fcntl, sys\ntry:\n    fcntl.flock(3, fcntl.LOCK_EX | fcntl.LOCK_NB)\nexcept BlockingIOError:\n    sys.exit(75)";
const PERL_FLOCK = 'open(my $f, "+<&=", 3) or exit 2; exit 0 if flock($f, 6); exit($!{EWOULDBLOCK} ? 75 : 2)';
const LINUX_FLOCK: [string, string[]][] = [
  ...["flock", "/usr/bin/flock"].map((name): [string, string[]] => [name, ["-x", "-n", "-E", "75", "3"]]),
  ...["python3", "/usr/bin/python3"].map((name): [string, string[]] => [name, ["-I", "-c", PYTHON_FLOCK]]),
  ...["perl", "/usr/bin/perl"].map((name): [string, string[]] => [name, ["-e", PERL_FLOCK]]),
];

/** The exit code of a helper that gets `fd` as its descriptor 3; null when it did not run to its end. */
function helper(command: string, args: string[], fd: number): Promise<number | null> {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["ignore", "ignore", "ignore", fd], timeout: 5_000, killSignal: "SIGKILL" });
    child.once("error", (error: NodeJS.ErrnoException) => (error.code === "ENOENT" || error.code === "EACCES" ? resolve(null) : reject(error)));
    child.once("exit", (code) => resolve(code));
  });
}

/** Takes the flock(2) lock the agent takes on a file, until the handle is closed; null while another process holds it. */
async function tryLock(file: string, create: boolean): Promise<fsp.FileHandle | null> {
  const flags = fs.constants.O_RDWR | (create ? fs.constants.O_CREAT : 0);
  if (process.platform === "darwin") {
    try {
      return await fsp.open(file, flags | fs.constants.O_NONBLOCK | MAC_O_EXLOCK);
    } catch (error) {
      if (HELD.has((error as NodeJS.ErrnoException).code ?? "")) return null;
      throw error;
    }
  }
  // Node has no flock(2). The lock belongs to the open file, which a helper shares, so it stays when the helper ends.
  const handle = await fsp.open(file, flags);
  let taken = false;
  try {
    for (const [command, args] of LINUX_FLOCK) {
      const code = await helper(command, args, handle.fd);
      if (code === 75) return null;
      if (code === 0) {
        taken = true;
        return handle;
      }
    }
    throw new Error("this computer has none of flock, python3 and perl to try the lock with");
  } finally {
    if (!taken) await handle.close();
  }
}

/** Whether a process has `thread` open, rather than having left its lock file behind. */
async function writerLives(home: string, thread: string): Promise<boolean> {
  const folder = path.join(home, "thread-writer-locks");
  const file = path.join(folder, `${thread}.lock`);
  try {
    if (process.platform === "win32") {
      // The agent locks the whole range with LockFileEx, and Windows then refuses every other handle's write.
      // The agent never reads the file, and this takes no lock an agent could run into.
      const handle = await fsp.open(file, "r+");
      try {
        await handle.write(Buffer.alloc(1), 0, 1, 0);
      } finally {
        await handle.close();
      }
      return false;
    }
    // Under the agent's coordination lock, as its own checks are: a session that opens the thread now waits instead of failing.
    const until = Date.now() + COORDINATION_MS;
    let coordination = await tryLock(path.join(folder, ".coordination.lock"), true);
    while (!coordination) {
      if (Date.now() > until) throw new Error("the agent's coordination lock stays held");
      await new Promise((resolve) => setTimeout(resolve, 50));
      coordination = await tryLock(path.join(folder, ".coordination.lock"), true);
    }
    try {
      const own = await tryLock(file, false);
      await own?.close();
      return own === null;
    } finally {
      await coordination.close();
    }
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code ?? "";
    // The agent removes the file when it closes the thread.
    if (code === "ENOENT") return false;
    if (HELD.has(code)) return true;
    throw new Error(`the lock of writer ${thread} cannot be tried (${(error as Error).message})`);
  }
}

/** Whether the turn a thread's newest rollout ends in runs `inside`, or an error when that cannot be told. */
async function runsInside(thread: string, rollout: Rollout, inside: (cwd: string) => Promise<boolean>): Promise<boolean> {
  let turn: ReturnType<typeof turnOf>;
  try {
    if (rollout.compressed) throw new Error("it is compressed");
    turn = turnOf(await userFs.readText(rollout.file));
  } catch (error) {
    throw new Error(`the rollout for writer ${thread} cannot be read to its end (${(error as Error).message})`);
  }
  const { running, cwd } = turn;
  if (!cwd || !path.isAbsolute(cwd)) throw new Error(`the rollout for writer ${thread} does not name its working folder`);
  return running && inside(cwd);
}

/** A thread opened and not written to yet: harmless when the app has it open in another folder, else an error. */
async function placeUnwritten(thread: string, inside: (cwd: string) => Promise<boolean>): Promise<void> {
  const cwd = await openThreads?.(thread).catch(() => null);
  if (!cwd || !path.isAbsolute(cwd)) throw new Error(`writer ${thread} has no readable rollout`);
  if (await inside(cwd)) throw new Error(`thread ${thread} is open there and has not written its session yet`);
}

/** A running writer in `checkout`, null if none is visible, or an error if a held lock cannot be resolved. */
export async function turnRunningIn(home: string | null, checkout: string): Promise<string | null> {
  if (!home) throw new Error("there is no agent home to look for running turns in");
  const root = await userFs.pathKey(checkout);
  const within = (place: string) => {
    const key = process.platform === "win32" ? place.toLowerCase() : place;
    return key === root || key.startsWith(root + path.sep);
  };
  // A symlink or an alternate spelling may have stopped resolving when removal moved the checkout aside.
  const inside = async (cwd: string) => within(path.resolve(cwd)) || within(await userFs.realPath(cwd));
  const looked = new Set<string>();
  // Again until no lock is new: a session may open while the rollouts are read.
  for (;;) {
    const threads = new Set([...await lockedThreads(home)].filter((thread) => !looked.has(thread)));
    if (!threads.size) return null;
    const newest = new Map<string, Rollout>();
    for (const folder of ["sessions", "archived_sessions"]) await newestRollouts(path.join(home, folder), threads, newest);
    for (const thread of threads) {
      looked.add(thread);
      const rollout = newest.get(thread);
      if (!rollout) {
        if (await writerLives(home, thread)) await placeUnwritten(thread, inside);
        continue;
      }
      // Only a writer that would keep the checkout is worth trying its lock.
      let unclear: unknown = null;
      try {
        if (!(await runsInside(thread, rollout, inside))) continue;
      } catch (error) {
        unclear = error;
      }
      if (!(await writerLives(home, thread))) continue;
      if (unclear) throw unclear;
      return thread;
    }
  }
}
