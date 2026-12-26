// The process half of the connection to `ragon app-server`, shared by the desktop app's main process
// (desktop/electron/src/server.ts) and the editor extension's host (ide/vscode/src/node.ts): spawn
// the child, frame its stdout as JSON lines, write JSON lines to its stdin, and, when asked, start
// it again after an unexpected exit. Nothing here knows Electron or an editor, and nothing here
// decides what may be sent: the policy filter (policy.ts) does that before `write`.

import { spawn, spawnSync, type ChildProcessWithoutNullStreams, execFile, type ExecFileException, type ExecFileOptions } from "node:child_process";
import readline from "node:readline";

/** How to start the file: the desktop app wraps a `.cmd` for Windows; the default runs it as it is. */
export type Launcher = (file: string, args: string[]) => { file: string; args: string[]; shell: boolean };

export interface ChildEvents {
  /** One line of the child's stdout (blank lines are dropped): the protocol, one JSON object. */
  line(line: string): void;
  /** One line of the child's stderr: the launcher's own messages (the wait for a model server). */
  stderr(line: string): void;
  /** The child is gone, by itself or by `stop`; `code` is null when it never started or was killed. */
  exit(code: number | null): void;
  /** A restart is about to happen (attempt counts from 1), after `delayMs`. */
  restarting?(attempt: number, delayMs: number): void;
}

export interface RestartPolicy {
  /** Restarts allowed in a row; a child that stays up for `stableMs` resets the count. */
  max: number;
  /** The wait before the first restart; it doubles each time up to `maxDelayMs`. */
  delayMs: number;
  maxDelayMs?: number;
  /** How long a child must stay up before the count is forgotten (default 30 s). */
  stableMs?: number;
}

export interface SpawnSpec {
  file: string;
  args: string[];
  env?: NodeJS.ProcessEnv;
  cwd?: string;
}

/** Splits JSON lines, `JSON.parse` for the value; `null` for a line that is not JSON. */
export function parseLine(line: string): unknown | null {
  try {
    return JSON.parse(line);
  } catch {
    return null;
  }
}

/** One message as the protocol carries it: JSON, one line, a newline after. */
export function encodeLine(message: unknown): string {
  return `${JSON.stringify(message)}\n`;
}

/** The wait before restart number `attempt` (1-based): `delayMs` doubled each time, capped. */
export function restartDelay(policy: RestartPolicy, attempt: number): number {
  const cap = policy.maxDelayMs ?? policy.delayMs * 16;
  return Math.min(cap, policy.delayMs * 2 ** Math.max(0, attempt - 1));
}

/**
 * Ends a Windows process and everything it started; false where that could not be done. Windows has
 * no process groups to signal. Waited for, so the tree is gone when `stop` returns, also as the app
 * quits. taskkill is named by its full path: Node looks in the working folder before PATH.
 */
export function taskkillTree(pid: number): boolean {
  const taskkill = `${process.env.SystemRoot ?? "C:\\Windows"}\\System32\\taskkill.exe`;
  return spawnSync(taskkill, ["/pid", String(pid), "/t", "/f"], { stdio: "ignore", windowsHide: true, timeout: 5000 }).status === 0;
}

/** Ends `child`; where it was started through a shell on Windows, with everything under that shell. */
export function endChild(child: { pid?: number; kill: (signal: NodeJS.Signals) => unknown }, shell: boolean, killTree: (pid: number) => boolean = taskkillTree): void {
  const tree = shell && process.platform === "win32" && child.pid !== undefined;
  if (!tree || !killTree(child.pid!)) child.kill("SIGKILL");
}

/**
 * `execFile` with a time limit that ends everything under a shell too (ragon-tracker#3743). Node's own
 * `timeout` ends only the shell, and its callback then waits for the program behind it to close its pipes.
 * A run past the limit always answers with an error that has `killed` set, also where the shell had
 * already ended with 0 and something it started still held its output.
 */
export function execTimed(
  file: string,
  args: readonly string[],
  options: ExecFileOptions & { timeout: number; shell: boolean },
  callback: (error: ExecFileException | null, stdout: string, stderr: string) => void,
  killTree?: (pid: number) => boolean,
): void {
  const { timeout, ...rest } = options;
  let late = false;
  let child: ReturnType<typeof execFile> | undefined;
  // Set first: the callback may answer before `execFile` returns, and must find the timer to end it.
  const timer = setTimeout(() => {
    late = true;
    if (!child) return;
    // A shell that has ended leaves only its process id, which may be another program's by now.
    if (child.exitCode === null && child.signalCode === null) endChild(child, options.shell, killTree);
    // As Node does at its own limit: nothing that still holds a pipe delays the answer.
    child.stdout?.destroy();
    child.stderr?.destroy();
  }, timeout);
  child = execFile(file, args, rest, (error, stdout, stderr) => {
    clearTimeout(timer);
    const failed = late ? Object.assign(error ?? new Error(`no answer within ${timeout} ms`), { killed: true }) : error;
    callback(failed, String(stdout), String(stderr));
  });
}

export class ChildProcess {
  private child: ChildProcessWithoutNullStreams | null = null;
  private generation = 0;
  private stopped = true;
  private attempts = 0;
  private shell = false;
  private startedAt = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    private readonly spec: SpawnSpec,
    private readonly events: ChildEvents,
    private readonly options: {
      restart?: RestartPolicy;
      launcher?: Launcher;
      now?: () => number;
      spawn?: typeof spawn;
      killTree?: (pid: number) => boolean;
    } = {},
  ) {}

  get running(): boolean {
    return this.child !== null;
  }

  get pid(): number | undefined {
    return this.child?.pid;
  }

  /** Starts the child if it is not running; a call while it runs does nothing. */
  start(): void {
    if (this.child) return;
    this.stopped = false;
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.spawnNow();
  }

  private spawnNow(): void {
    const generation = ++this.generation;
    const launch = (this.options.launcher ?? ((file, args) => ({ file, args, shell: false })))(this.spec.file, this.spec.args);
    const child = (this.options.spawn ?? spawn)(launch.file, launch.args, {
      env: this.spec.env ?? process.env,
      cwd: this.spec.cwd,
      stdio: ["pipe", "pipe", "pipe"],
      shell: launch.shell,
      windowsHide: true,
    });
    this.child = child;
    this.shell = launch.shell;
    this.startedAt = (this.options.now ?? Date.now)();
    // Guard by generation (bumped only on spawn and stop, never on natural exit) so trailing
    // lines flushed between `exit` and stdio `close` still arrive, while stopped or replaced
    // children stay silent.
    readline.createInterface({ input: child.stdout }).on("line", (line) => {
      if (this.generation === generation && line.trim() !== "") this.events.line(line);
    });
    readline.createInterface({ input: child.stderr }).on("line", (line) => {
      if (this.generation === generation) this.events.stderr(line);
    });
    // A child going down closes its input before it exits: a write then fails with EPIPE, which unheard would crash the host.
    child.stdin.on("error", () => undefined);
    child.once("exit", (code) => this.gone(child, code));
    child.once("error", (error) => {
      if (this.generation === generation) {
        this.events.stderr(`could not start ${this.spec.file}: ${error.message}`);
      }
      this.gone(child, null);
    });
  }

  private gone(child: ChildProcessWithoutNullStreams, code: number | null): void {
    if (this.child !== child) return;
    this.child = null;
    this.events.exit(code);
    const policy = this.options.restart;
    if (this.stopped || !policy) return;
    const now = (this.options.now ?? Date.now)();
    if (now - this.startedAt >= (policy.stableMs ?? 30_000)) this.attempts = 0;
    if (this.attempts >= policy.max) return;
    this.attempts += 1;
    const delay = restartDelay(policy, this.attempts);
    this.events.restarting?.(this.attempts, delay);
    this.timer = setTimeout(() => {
      this.timer = null;
      if (!this.stopped && !this.child) this.spawnNow();
    }, delay);
  }

  /** Writes one JSON line to the child's stdin; false when there is no child to take it. */
  write(message: unknown): boolean {
    const child = this.child;
    if (!child || !child.stdin.writable) return false;
    child.stdin.write(encodeLine(message));
    return true;
  }

  /** Kills the child and cancels a pending restart; `exit` is reported once. */
  stop(): void {
    this.stopped = true;
    this.generation += 1;
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    const child = this.child;
    if (!child) return;
    try {
      // A `.cmd` runs under cmd.exe: the tree is ended while the shell still holds it together.
      endChild(child, this.shell, this.options.killTree);
    } catch {
      // Already gone.
    }
    this.gone(child, null);
  }
}
