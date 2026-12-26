// The process half of the connection to `ragon app-server`, shared by the desktop app's main process
// (desktop/electron/src/server.ts) and the editor extension's host (ide/vscode/src/node.ts): spawn
// the child, frame its stdout as JSON lines, write JSON lines to its stdin, and, when asked, start
// it again after an unexpected exit. Nothing here knows Electron or an editor, and nothing here
// decides what may be sent: the policy filter (policy.ts) does that before `write`.

import { spawn, spawnSync, type ChildProcessWithoutNullStreams, type ExecFileException } from "node:child_process";
import readline from "node:readline";
import { StringDecoder } from "node:string_decoder";

import { lead, MAY_HAVE_RUN, NOT_HELD, type Outcome, type Ran } from "./leader";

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

export interface TimedOptions {
  timeout: number;
  shell: boolean;
  windowsHide?: boolean;
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  /** Bytes kept of each output (`execFile`'s own default); more ends the run with an error. */
  maxBuffer?: number;
  /** "ignore" gives the program an empty input. */
  stdin?: "pipe" | "ignore";
  /** A sentence that names what to look at where the command may have run without its result. */
  look?: string;
}

/** The `look` of a command that only reads. */
export const ONLY_READS = "It only reads, so it changed nothing.";

/** An error of `execTimed`; `ran` is set where the command's own end did not arrive, and says what is known of it. */
export type TimedError = ExecFileException & { ran?: Ran };

/** The code of the error where Windows did not hold the command up to its end. */
const LOST = { no: "ERR_NOT_HELD", maybe: "ERR_MAY_HAVE_RUN", yes: "ERR_LEFT_ENDED" } as const;

/**
 * What to tell the user of a call whose own end did not arrive, on one line; null where it did, and the
 * command's own words count. What it printed until then may read like a success, so only the last line
 * of its errors is passed on, after ours.
 */
export function resultLost(error: TimedError | null, stderr: string): string | null {
  if (!error?.ran) return null;
  const printed = stderr.trim().split("\n").pop()!.trim();
  return error.message + (printed ? ` It had printed: ${printed}` : "");
}

/**
 * `execFile` with a time limit that ends everything the program started too (ragon-tracker#3743), also
 * where the program itself, or the shell before it, has already ended and something behind it still
 * holds its output. Node's own `timeout` ends only the first process, and waits for the others.
 * A run past the limit always answers with an error that has `killed` set; a run that ends in time leaves
 * what it started alone. A program that left the group (`setsid`) or had a service start another is not
 * reached. Where Windows will not hold the program in a job, it is not started: the error has the code
 * `ERR_NOT_HELD` and says what to do. Where the hold is lost later, the code is another one, and the error
 * says what to look at (`look`), not to try again. Nothing is ever started a second time.
 */
export function execTimed(
  file: string,
  args: readonly string[],
  options: TimedOptions,
  callback: (error: TimedError | null, stdout: string, stderr: string) => void,
): void {
  const { timeout, maxBuffer = 1 << 20, stdin = "pipe", look = "Look at what it was meant to change.", shell, windowsHide, cwd, env } = options;
  const out = { stdout: "", stderr: "" };
  let endAll = (): void => undefined;
  let running = false;
  let failure: ExecFileException | null = null;
  let answered = false;

  const answer = (error: TimedError | null) => {
    if (answered) return;
    answered = true;
    clearTimeout(timer);
    callback(error, out.stdout, out.stderr);
  };
  /** The error of a run we ended ourselves, with what is known of the command by then. */
  const cut = (error: ExecFileException, ran: "no" | "maybe") => {
    error.message += ran === "no" ? ": the command had not started" : `: the command was ended, and may have done all of its work or only a part. ${look}`;
    answer(Object.assign(error, { ran }));
  };
  const giveUp = (error: ExecFileException) => {
    if (failure || answered) return;
    failure = error;
    clearTimeout(timer);
    endAll();
    if (!running) return cut(error, "no");
    // The leader's end answers. One that Windows or a stuck disk holds back must not delay the caller for ever.
    setTimeout(() => { if (!answered) cut(error, "maybe"); }, 5000).unref();
  };
  const timer = setTimeout(() => giveUp(Object.assign(new Error(`no answer within ${timeout} ms`), { killed: true })), timeout);
  const notStarted = (code: string) => answer(Object.assign(new Error(`spawn ${file} ${code}`), { code, syscall: `spawn ${file}`, path: file, ran: "no" as const }));
  const lose = (ran: Ran, why: string) => answer(Object.assign(new Error(ran === "no" ? why : `${why} ${look}`), { code: LOST[ran], path: file, ran }));
  const ended = ({ code, signal, failed, lost }: Outcome) => {
    if (lost) return lose(lost.ran, lost.why);
    if (failed) return notStarted(failed);
    if (code === 0 && signal === null) return answer(null);
    const command = [file, ...args].join(" ");
    answer(Object.assign(new Error(`Command failed: ${command}\n${out.stderr}`), { cmd: command, code: code ?? undefined, signal: signal ?? undefined, killed: false }));
  };

  const windows = process.platform === "win32";
  let led: ReturnType<typeof lead>;
  try {
    led = lead(file, args, { shell, windowsHide, cwd, env, stdin });
  } catch (error) {
    // Node throws where the system's refusal has no name of its own, such as a policy's.
    const refused = windows && (error as NodeJS.ErrnoException).code !== "ERR_INVALID_ARG_VALUE";
    return void setImmediate(() => (refused ? lose("no", NOT_HELD) : answer(error as ExecFileException)));
  }
  if (!led) return void setImmediate(notStarted, "ENOENT");
  const { child, release, end, outcome } = led;
  const outputs = { stdout: led.stdout, stderr: led.stderr };
  running = true;
  endAll = () => {
    end();
    // As Node does at its own limit: nothing that still holds a pipe delays the answer.
    outputs.stdout.destroy();
    outputs.stderr.destroy();
  };
  let open = 2;
  for (const name of ["stdout", "stderr"] as const) {
    let bytes = 0;
    outputs[name].setEncoding("utf8").on("data", (chunk: string) => {
      const room = maxBuffer - bytes;
      bytes += Buffer.byteLength(chunk);
      if (bytes <= maxBuffer) return void (out[name] += chunk);
      // Without the part of a character that the cut leaves.
      out[name] += new StringDecoder("utf8").write(Buffer.from(chunk).subarray(0, room));
      giveUp(Object.assign(new RangeError(`${name} maxBuffer length exceeded`), { code: "ERR_CHILD_PROCESS_STDIO_MAXBUFFER" }));
    }).on("end", () => {
      if (--open === 0 && !failure) release();
    });
  }
  child.once("error", (error: ExecFileException) => {
    running = false;
    // Node also says so where it cannot end the child: only one without a process id did not start.
    const ran = child.pid === undefined ? "no" : "maybe";
    if (answered) return;
    if (failure) return cut(failure, ran);
    // The program is known to be there: it is the leader that Windows does not start.
    if (windows) return lose(ran, ran === "no" ? NOT_HELD : MAY_HAVE_RUN);
    answer(error);
  });
  child.once("close", (code, signal) => {
    running = false;
    if (answered) return;
    const end = outcome(code, signal);
    if (failure) return cut(failure, end.failed || end.lost?.ran === "no" ? "no" : "maybe");
    ended(end);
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
