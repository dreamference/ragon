// The process half of the connection to `ragon app-server`, shared by the desktop app's main process
// (desktop/electron/src/server.ts) and the editor extension's host (ide/vscode/src/node.ts): spawn
// the child, frame its stdout as JSON lines, write JSON lines to its stdin, and, when asked, start
// it again after an unexpected exit. Nothing here knows Electron or an editor, and nothing here
// decides what may be sent: the policy filter (policy.ts) does that before `write`.

import { execFile, type ChildProcess as NodeChild, type ChildProcessWithoutNullStreams, type ExecFileException } from "node:child_process";
import readline from "node:readline";
import { StringDecoder } from "node:string_decoder";

import { HOLDER_MS, holderBuilding, lead, MAY_HAVE_RUN, NOT_HELD, startProgram, type Outcome, type Ran, type StartOptions } from "./leader";

/** What to start in place of the file; by default it is started itself (`startProgram`). Throws where there is none. */
export type Launcher = (file: string, args: string[]) => { file: string; args: string[]; shell: boolean | string };

export interface ChildEvents {
  /** One line of the child's stdout (blank lines are dropped): the protocol, one JSON object. */
  line(line: string): void;
  /** One line of the child's stderr: the launcher's own messages (the wait for a model server). */
  stderr(line: string): void;
  /** The child runs; Windows tells its process id only now. */
  started?(pid: number): void;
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
  /** Windows: the time the holder has for the start; `timeout` then counts from there. */
  startTime?: number;
  /** Written to the program's input, which then ends. */
  input?: string | Uint8Array;
  /** A sentence that names what to look at where the command may have run without its result. */
  look?: string;
}

/** The `look` of a command that only reads. */
export const ONLY_READS = "It only reads, so it changed nothing.";

/** Node's error of a run. Newer type packages require `cmd` in it, which a run that never started does not have. */
type RunError = Omit<ExecFileException, "cmd"> & { cmd?: string };
/** An error of `execTimed`; `ran` is set where the command's own end did not arrive, and says what is known of it. */
export type TimedError = RunError & { ran?: Ran };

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
  execTimedInternal(file, args, options, false, (error, stdout, stderr) => callback(error, stdout as string, stderr));
}

export function execTimedBytes(
  file: string,
  args: readonly string[],
  options: TimedOptions,
  callback: (error: TimedError | null, stdout: Buffer, stderr: string) => void,
): void {
  execTimedInternal(file, args, options, true, (error, stdout, stderr) => callback(error, stdout as Buffer, stderr));
}

function execTimedInternal(
  file: string,
  args: readonly string[],
  options: TimedOptions,
  rawStdout: boolean,
  callback: (error: TimedError | null, stdout: string | Buffer, stderr: string) => void,
): void {
  const { timeout, startTime = 0, input, maxBuffer = 1 << 20, stdin = "pipe", look = "Look at what it was meant to change.", shell, cwd, env } = options;
  const out = { stdout: "", stderr: "" };
  const stdoutChunks: Buffer[] = [];
  let endAll = (): void => undefined;
  let running = false;
  let failure: RunError | null = null;
  let answered = false;

  const answer = (error: TimedError | null) => {
    if (answered) return;
    answered = true;
    clearTimeout(timer);
    callback(error, rawStdout ? Buffer.concat(stdoutChunks) : out.stdout, out.stderr);
  };
  /** The error of a run we ended ourselves, with what is known of the command by then. */
  const cut = (error: RunError, ran: "no" | "maybe") => {
    error.message += ran === "no" ? ": the command had not started" : `: the command was ended, and may have done all of its work or only a part. ${look}`;
    answer(Object.assign(error, { ran }));
  };
  const giveUp = (error: RunError) => {
    if (failure || answered) return;
    failure = error;
    clearTimeout(timer);
    endAll();
    if (!running) return cut(error, "no");
    // The leader's end answers. One that Windows or a stuck disk holds back must not delay the caller for ever.
    setTimeout(() => { if (!answered) cut(error, "maybe"); }, 5000).unref();
  };
  const limit = (ms: number) => setTimeout(() => giveUp(Object.assign(new Error(`no answer within ${timeout} ms`), { killed: true })), ms);
  let timer = limit(startTime + timeout);
  let started = startTime === 0;
  const heard = (said: string) => {
    if (started || failure || answered || !said.startsWith("starting\nstarted")) return;
    started = true;
    clearTimeout(timer);
    timer = limit(timeout);
  };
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
  const holder = windows ? holderBuilding() : null;
  // One that waits starts in the environment it was called in.
  const own = env ?? (holder ? { ...process.env } : undefined);
  const begin = (): void => {
    // Past its limit while it waited: it is not started.
    if (answered) return;
    let led: ReturnType<typeof lead>;
    try {
      led = lead(file, args, { shell, cwd, env: own, stdin: input === undefined ? stdin : "given", heard });
    } catch (error) {
      // Node throws where the system's refusal has no name of its own, such as a policy's.
      const refused = windows && (error as NodeJS.ErrnoException).code !== "ERR_INVALID_ARG_VALUE";
      return void setImmediate(() => (refused ? lose("no", NOT_HELD) : answer(error as RunError)));
    }
    if (!led) return void setImmediate(notStarted, "ENOENT");
    const { child, release, end, outcome } = led;
    const outputs = { stdout: led.stdout, stderr: led.stderr };
    // A program may end before it reads it all.
    if (input !== undefined) led.input?.on("error", () => undefined).end(input);
    running = true;
    endAll = () => {
      end();
      // As Node does at its own limit: nothing that still holds a pipe delays the answer.
      outputs.stdout.destroy();
      outputs.stderr.destroy();
    };
    let open = 2;
    const collectText = (name: "stdout" | "stderr") => {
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
    };
    if (rawStdout) {
      let bytes = 0;
      outputs.stdout.on("data", (chunk: Buffer | string) => {
        const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, "utf8");
        const room = maxBuffer - bytes;
        bytes += buf.length;
        if (bytes <= maxBuffer) return void stdoutChunks.push(buf);
        if (room > 0) stdoutChunks.push(buf.subarray(0, room));
        giveUp(Object.assign(new RangeError("stdout maxBuffer length exceeded"), { code: "ERR_CHILD_PROCESS_STDIO_MAXBUFFER" }));
      }).on("end", () => {
        if (--open === 0 && !failure) release();
      });
    } else {
      collectText("stdout");
    }
    collectText("stderr");
    child.once("error", (error: RunError) => {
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
  };
  if (holder) void holder.then(begin);
  else begin();
}

export interface RunOptions {
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  timeout?: number;
  maxBuffer: number;
  input?: string | Uint8Array;
}

/** Longer than anybody waits, and within what a timer takes. */
const NO_LIMIT = 0x7fff_ffff - HOLDER_MS;

/** Node's `execFile` for a program of ours, given as it is; on Windows started, and ended, as by `execTimed`. */
export function runProgram(file: string, args: readonly string[], options: RunOptions, callback: (error: TimedError | null, stdout: string, stderr: string) => void): void {
  const { input, timeout, ...rest } = options;
  if (process.platform === "win32") return execTimed(file, args, { ...rest, input, shell: false, timeout: timeout || NO_LIMIT, startTime: HOLDER_MS }, callback);
  const child = execFile(file, args, { ...rest, timeout, encoding: "utf8" }, callback);
  // The program may exit before it reads it all: its answer comes above; EPIPE here would crash the app.
  child.stdin?.on("error", () => undefined);
  if (input !== undefined) child.stdin?.end(input);
}

/** Like `runProgram`, keeping `stdout` as raw bytes so non-UTF-8 data is not decoded with replacement characters. */
export function runProgramBytes(file: string, args: readonly string[], options: RunOptions, callback: (error: TimedError | null, stdout: Buffer, stderr: string) => void): void {
  const { input, timeout, ...rest } = options;
  if (process.platform === "win32") return execTimedBytes(file, args, { ...rest, input, shell: false, timeout: timeout || NO_LIMIT, startTime: HOLDER_MS }, callback);
  const child = execFile(file, args, { ...rest, timeout, encoding: "buffer" }, (error, stdout, stderr) => {
    callback(
      error,
      Buffer.isBuffer(stdout) ? stdout : Buffer.from(stdout ?? "", "utf8"),
      Buffer.isBuffer(stderr) ? stderr.toString("utf8") : String(stderr ?? ""),
    );
  });
  child.stdin?.on("error", () => undefined);
  if (input !== undefined) child.stdin?.end(input);
}

export class ChildProcess {
  private child: ChildProcessWithoutNullStreams | null = null;
  private generation = 0;
  private stopped = true;
  private attempts = 0;
  private startedAt = 0;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    private readonly spec: SpawnSpec,
    private readonly events: ChildEvents,
    private readonly options: {
      restart?: RestartPolicy;
      launcher?: Launcher;
      now?: () => number;
      spawn?: (file: string, args: string[], options: StartOptions) => NodeChild;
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
    this.startedAt = (this.options.now ?? Date.now)();
    let launch: ReturnType<Launcher>;
    try {
      launch = (this.options.launcher ?? ((file, args) => ({ file, args, shell: false })))(this.spec.file, this.spec.args);
    } catch (error) {
      // Said later, as Node says it of a program it does not find.
      return void setImmediate(() => {
        if (this.generation !== generation) return;
        this.events.stderr(`could not start ${this.spec.file}: ${(error as Error).message}`);
        this.ended(null);
      });
    }
    const child = (this.options.spawn ?? startProgram)(launch.file, launch.args, {
      env: this.spec.env ?? process.env,
      cwd: this.spec.cwd,
      stdio: ["pipe", "pipe", "pipe"],
      shell: launch.shell,
    }) as ChildProcessWithoutNullStreams;
    this.child = child;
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
    child.once("spawn", () => {
      if (this.generation === generation) this.events.started?.(child.pid!);
    });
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
    this.ended(code);
  }

  private ended(code: number | null): void {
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

  /**
   * Kills the child and cancels a pending restart; `exit` is reported once, at once. Settles when the child has closed:
   * on Windows its holder, and with it what it held, such as the folders above a script, is gone only then.
   */
  stop(): Promise<void> {
    this.stopped = true;
    this.generation += 1;
    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    const child = this.child;
    if (!child) return Promise.resolve();
    const closed = new Promise<void>((done) => void child.once("close", () => done()));
    try {
      // On Windows a `.cmd` ends with everything its shell started (`Hold`).
      child.kill("SIGKILL");
    } catch {
      // Already gone.
    }
    this.gone(child, null);
    return closed;
  }
}
