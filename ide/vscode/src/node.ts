/**
 * Finding `ragon` and running it for the extension (spec §3.2, §3.1).
 *
 * The finder tries, in order: the setting `ragon.executable`, `ragon` on the `PATH` of the extension
 * host (in a remote window, the remote machine's), then the places the installer puts it. Nothing
 * found is an answer too: the panel shows the install help. The child is `ragon -c
 * features.code_mode_host=true app-server`, the same command the desktop app runs, its stdout
 * framed as JSON lines by the shared `ChildProcess` and restarted after an unexpected exit.
 *
 * No editor API here: the setting, the environment and the file test arrive as arguments.
 */
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { askRoot, canonicalRoot, composePrompt } from "../../../desktop/electron/src/ask";
import { BusyTracker, busyMarker, codexHome, servedModel } from "../../../desktop/electron/src/bridge";
import { command, programFile, type Looking } from "../../../desktop/electron/src/platform";
import type { Requester } from "../../../desktop/shared/login";
import { ChildProcess, parseLine, type ChildEvents, type RestartPolicy, execTimed, resultLost } from "../../../desktop/shared/server";
import { EditorPrompts, FAILED, PolicyFilter, airgapThread, levelMatters, promptToCompose, STATE_LIMIT } from "./policy";
import { INSTALL_COMMANDS, stringsFor } from "./strings";

/** Which step of the finder answered: the panel shows it. */
export type FoundVia = "setting" | "path" | "install";
export type Found = { path: string; via: FoundVia };

/** The release page: the only link the panel offers when nothing is found (§3.2 step 4). */
export const RELEASE_PAGE = "https://github.com/dreamference/ragon/releases";
export const INSTALL_COMMAND = INSTALL_COMMANDS.posix;
export const WINDOWS_INSTALL_COMMAND = INSTALL_COMMANDS.windows;

export interface FinderInput extends Looking {
  /** The value of `ragon.executable`, "" or undefined when unset. */
  setting?: string;
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
  home?: string;
}

function runnableFile(candidate: string, platform: NodeJS.Platform = process.platform): boolean {
  try {
    const stat = fs.statSync(candidate);
    if (!stat.isFile()) return false;
    if (platform !== "win32") {
      fs.accessSync(candidate, fs.constants.X_OK);
      // Root passes access(X_OK) on some systems even without an execute bit; require one too.
      if ((stat.mode & 0o111) === 0) return false;
    }
    return true;
  } catch {
    return false;
  }
}

/** The installer's places for `ragon`, in the order tried (§3.2 step 3). */
export function installLocations(platform: NodeJS.Platform, env: NodeJS.ProcessEnv, home: string): string[] {
  if (platform === "win32") {
    const local = env.LOCALAPPDATA;
    const dir = env.RAGON_INSTALL_DIR;
    return [
      ...(dir && path.win32.isAbsolute(dir) ? [path.win32.join(dir, "ragon.exe")] : []),
      ...(local && path.win32.isAbsolute(local) ? [path.win32.join(local, "Programs", "Ragon", "bin", "ragon.exe")] : []),
    ];
  }
  const absoluteHome = Boolean(home) && path.posix.isAbsolute(home);
  const places = absoluteHome ? [path.posix.join(home, ".local", "bin", "ragon")] : [];
  if (platform === "darwin") {
    places.push("/Applications/Ragon.app/Contents/Resources/ragon");
    if (absoluteHome) {
      places.push(path.posix.join(home, "Applications", "Ragon.app", "Contents", "Resources", "ragon"));
    }
  }
  return places;
}

/** Steps 1 to 3 of §3.2; null is step 4 (nothing found). A setting that is not an absolute path or names no executable file does not fall through silently: it is returned as null so the panel can say so. */
export function findRagon(input: FinderInput = {}): Found | null {
  const env = input.env ?? process.env;
  const platform = input.platform ?? process.platform;
  const isFile = input.isFile ?? ((candidate) => runnableFile(candidate, platform));
  const windows = platform === "win32";
  const absolute = windows ? path.win32.isAbsolute : path.posix.isAbsolute;
  // The full name of the file that starts (`programFile`): `\tools` is absolute on Windows, but on the drive of whoever reads it.
  const program = (place: string, via: FoundVia): Found | null => {
    const found = programFile(place, platform, { from: input.from, isFile });
    return found === null ? null : { path: found, via };
  };
  const setting = input.setting?.trim();
  if (setting) {
    if (!absolute(setting)) return null;
    return program(setting, "setting");
  }
  const name = windows ? "ragon.exe" : "ragon";
  const join = windows ? path.win32.join : path.posix.join;
  // Only absolute entries: an empty or relative one would be read against the workspace folder.
  for (const dir of (env.PATH ?? env.Path ?? "").split(windows ? ";" : ":").filter(Boolean)) {
    if (!absolute(dir)) continue;
    const found = program(join(dir, name), "path");
    if (found) return found;
  }
  const home = input.home ?? env.HOME ?? env.USERPROFILE ?? "";
  for (const candidate of installLocations(platform, env, home)) {
    const found = program(candidate, "install");
    if (found) return found;
  }
  return null;
}

/** What the panel shows when `findRagon` answers null. */
export function notInstalled(
  setting?: string,
  platform: NodeJS.Platform = process.platform,
  language?: string,
): { message: string; command: string; link: string } {
  const named = setting?.trim();
  const absolute = platform === "win32" ? path.win32.isAbsolute : path.posix.isAbsolute;
  const text = stringsFor(language);
  let message: string = text.notInstalled;
  if (named) {
    message = absolute(named)
      ? `${text.executableNotRunnable}: ${named}`
      : `${text.executableMustBeAbsolute}: ${named}`;
  }
  return {
    message,
    command: platform === "win32" ? WINDOWS_INSTALL_COMMAND : INSTALL_COMMAND,
    link: RELEASE_PAGE,
  };
}

/** The arguments of the child, the same as the desktop app's (§3.1). */
export const APP_SERVER_ARGS = ["-c", "features.code_mode_host=true", "app-server"];

export const DEFAULT_RESTART: RestartPolicy = { max: 5, delayMs: 500, maxDelayMs: 8_000 };

/** The child's environment: log settings as the desktop app sets them. */
export function childEnvironment(env: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  return { ...env, LOG_FORMAT: "json", RUST_LOG: env.RUST_LOG ?? "warn" };
}

/** A `ragon app-server` child for a found binary: start it, write to it, hear its lines. */
export function appServer(found: Found, events: ChildEvents, options: { env?: NodeJS.ProcessEnv; cwd?: string; restart?: RestartPolicy | null } = {}): ChildProcess {
  return new ChildProcess(
    { file: found.path, args: APP_SERVER_ARGS, env: childEnvironment(options.env), cwd: options.cwd },
    events,
    {
      restart: options.restart === null ? undefined : (options.restart ?? DEFAULT_RESTART),
    },
  );
}

/** Prefix reserved for the extension host's own JSON-RPC request ids (`AppServer.request`). */
export const HOST_ID_PREFIX = "ide\u241f";

export type AirgapStatus = { level: "off" | "on"; source: string };

const UNKNOWN_AIRGAP: AirgapStatus = { level: "off", source: "unknown (ragon airgapped did not answer)" };

function parseAirgapAnswer(stdout: string | null, status: number | null): AirgapStatus | null {
  if (status !== 0 || stdout === null) return null;
  let answer: unknown;
  try {
    answer = JSON.parse(stdout);
  } catch {
    return null;
  }
  if (!isRecord(answer)) return null;
  const { level, source } = answer;
  if (level !== "off" && level !== "on") return null;
  return { level, source: typeof source === "string" ? source : "" };
}

export function countsAsAirgapOn(level: AirgapStatus): boolean {
  return level.level === "on" || level.source.startsWith("unknown");
}

function runAirgapStatus(
  ragon: string,
  args: string[],
  cwd: string | null,
  env: NodeJS.ProcessEnv,
  platform: NodeJS.Platform = process.platform,
): Promise<AirgapStatus | null> {
  return new Promise((resolve) => {
    const run = command(ragon, args, platform);
    execTimed(
      run.file,
      run.args,
      { timeout: 10_000, env, shell: run.shell, windowsHide: true, ...(cwd ? { cwd } : {}) },
      (error, stdout) => {
        const code = !error ? 0 : typeof error.code === "number" && !error.killed ? error.code : null;
        resolve(parseAirgapAnswer(String(stdout), code));
      },
    );
  });
}

function airgapThreadArgs(thread: string | null): string[] {
  return ["airgapped", "--json", ...(thread && /^[A-Za-z0-9-]+$/.test(thread) ? ["--thread", thread] : [])];
}

/** Reads `ragon airgapped --json` with the extension host's environment. */
export function readAirgapped(
  ragon: string,
  thread: string | null,
  env: NodeJS.ProcessEnv = process.env,
  cwd: string | null = null,
): Promise<AirgapStatus> {
  const place = cwd && fs.existsSync(cwd) ? cwd : null;
  return runAirgapStatus(ragon, airgapThreadArgs(thread), place, env).then((answer) => answer ?? UNKNOWN_AIRGAP);
}

/** Fails closed (`countsAsAirgapOn`) across both the extension host's folder and `cwd` when `cwd` exists. */
async function checkAirgappedOn(
  ragon: string,
  thread: string | null,
  cwd: string | null,
  env: NodeJS.ProcessEnv,
): Promise<boolean> {
  const args = airgapThreadArgs(thread);
  const places: (string | null)[] = [null];
  // A folder that is gone cannot be asked for its level, so it counts as on.
  if (cwd && !fs.existsSync(cwd)) return true;
  if (cwd) places.push(cwd);
  const answers = (await Promise.all(places.map((place) => runAirgapStatus(ragon, args, place, env)))).map(
    (answer): AirgapStatus => answer ?? UNKNOWN_AIRGAP,
  );
  return countsAsAirgapOn(answers.find(countsAsAirgapOn) ?? answers[answers.length - 1]);
}

/** Runs `ragon airgapped default <level>` with the extension host's environment. */
export function writeAirgappedDefault(
  ragon: string,
  level: "off" | "on",
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  if (level !== "off" && level !== "on") return Promise.reject(new Error("the level is off or on"));
  return new Promise((resolve, reject) => {
    const run = command(ragon, ["airgapped", "default", level]);
    execTimed(run.file, run.args, { timeout: 10_000, env, shell: run.shell, windowsHide: true, look: "Look at the air-gap level before you rely on it." }, (error, stdout, stderr) => {
      // The launcher prints why it did not save the default on stdout, and exits 1 (tracker #4629); a
      // warning on stderr beside it is not the reason. stderr speaks only when stdout is empty.
      if (error) reject(new Error(resultLost(error, stderr) ?? (String(stdout).trim() || String(stderr).trim() || error.message)));
      else resolve(String(stdout).trim());
    });
  });
}

export interface StartedServer {
  served_model: string | null;
  started: boolean;
  ask_root: string | null;
}

export interface AppServerEvents {
  message(payload: Record<string, unknown>): void;
  protocolError(line: string): void;
  stderr(line: string): void;
  exit(code: number | null): void;
  replaced?(): void;
}

export type ChildHandle = Pick<ChildProcess, "start" | "stop" | "write" | "running">;

export interface AppServerOptions {
  env?: NodeJS.ProcessEnv;
  cwd?: string;
  restart?: RestartPolicy | null;
  filter?: PolicyFilter;
  spawn?: (found: Found, events: ChildEvents, options: { env?: NodeJS.ProcessEnv; cwd?: string; restart?: RestartPolicy | null }) => ChildHandle;
  composePrompt?: (ragon: string, name: string, cwd: string, env: NodeJS.ProcessEnv) => Promise<string>;
  airgappedOn?: (ragon: string, thread: string | null, cwd: string | null, env: NodeJS.ProcessEnv) => Promise<boolean>;
  requestTimeoutMs?: number;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function askRootFor(home: string | null): string | null {
  if (!home) return null;
  try {
    return canonicalRoot(askRoot(home));
  } catch {
    return null;
  }
}

/**
 * One window's `ragon app-server` child, implementing `Requester` for `AccountGate` (`account.ts`)
 * and vetting every protocol frame both ways through `PolicyFilter` (`policy.ts`).
 */
export class AppServer implements Requester {
  private child: ChildHandle | null = null;
  private busy = new BusyTracker();
  private marker: string | null = null;
  private launch: { found: Found; env: NodeJS.ProcessEnv } | null = null;
  private readonly filter: PolicyFilter;
  private readonly instanceTag = randomBytes(8).toString("hex");
  private ownCount = 0;
  private sessionGeneration = 0;
  private readonly own = new Map<string, { resolve: (answer: unknown) => void; reject: (error: Error) => void; timer: ReturnType<typeof setTimeout> }>();

  constructor(
    private readonly events: AppServerEvents,
    private readonly options: AppServerOptions = {},
  ) {
    this.filter = options.filter ?? new PolicyFilter();
  }

  get running(): boolean {
    return Boolean(this.child?.running);
  }

  get ragonPath(): string | null {
    return this.launch?.found.path ?? null;
  }

  /** Starts the child if not already running on the same binary; returns what `work/start` answers. */
  start(found: Found): StartedServer {
    const env = this.options.env ?? process.env;
    const home = codexHome(env);
    if (this.child && this.child.running && this.launch?.found.path === found.path) {
      return { served_model: home ? servedModel(home) : null, started: false, ask_root: askRootFor(home) };
    }
    if (this.child) {
      const previous = this.child;
      this.child = null;
      this.launch = null;
      this.clearBusy();
      this.filter.reset();
      this.rejectOwn("the agent's server restarted");
      previous.stop();
      this.events.replaced?.();
    }
    this.filter.reset();
    this.rejectOwn("the agent's server restarted");
    const spawn = this.options.spawn ?? appServer;
    let current: ChildHandle | null = null;
    const child = spawn(
      found,
      {
        line: (line) => {
          if (this.child === current) this.incoming(line);
        },
        stderr: (line) => {
          if (this.child === current) this.events.stderr(line);
        },
        exit: (code) => {
          if (this.child === current) this.exited(code);
        },
        started: (pid) => {
          if (home && this.child === current) this.marker = busyMarker(home, pid);
        },
      },
      { env, cwd: this.options.cwd, restart: this.options.restart },
    );
    current = child;
    this.child = child;
    this.launch = { found, env };
    child.start();
    return { served_model: home ? servedModel(home) : null, started: true, ask_root: askRootFor(home) };
  }

  /**
   * One host-owned request (`AccountGate` sign-in and sign-out): never vetted as a panel message,
   * correlated by an unguessable host-only id, and never forwarded to the webview.
   */
  request(method: string, params: unknown, timeoutMs = this.options.requestTimeoutMs ?? 30_000): Promise<unknown> {
    const child = this.child;
    if (!child || !child.running) return Promise.reject(new Error("the agent's server is not running"));
    if (this.own.size >= 256) return Promise.reject(new Error("too many pending requests"));
    const id = `${HOST_ID_PREFIX}${this.instanceTag}\u241f${++this.ownCount}`;
    const key = JSON.stringify(id);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.own.delete(key);
        reject(new Error(`${method} did not answer`));
      }, timeoutMs);
      timer.unref?.();
      this.own.set(key, { resolve, reject, timer });
      if (!child.write({ id, method, params })) {
        clearTimeout(timer);
        this.own.delete(key);
        reject(new Error("the agent's server is not running"));
      }
    });
  }

  /** Vets one protocol frame from the panel through `PolicyFilter` and writes it to the running child. */
  async send(message: unknown): Promise<void> {
    if (isRecord(message) && typeof message.id === "string" && message.id.startsWith(HOST_ID_PREFIX)) {
      throw new Error("request id reserved for the extension host");
    }
    // The checks below await: a session stopped or replaced meanwhile must not get the message.
    const active = this.child;
    const generation = this.sessionGeneration;
    if (!active?.running) throw new Error("the agent's server is not running");
    const env = this.launch?.env ?? this.options.env ?? process.env;
    const ragon = this.launch?.found.path ?? null;
    const home = codexHome(env);
    const root = home ? askRoot(home) : "";
    const promptName = promptToCompose(message);
    let prompt: { name: string; text: string } | null = null;
    if (promptName !== null && ragon && home) {
      const { LOG_FORMAT: _format, RUST_LOG: _level, ...composeEnv } = env;
      const compose = this.options.composePrompt ?? composePrompt;
      prompt = { name: promptName, text: await compose(ragon, promptName, root, composeEnv) };
    }
    const hostAnswer = this.filter.hostAnswerThread(message);
    const thread = hostAnswer ?? airgapThread(message);
    const needsLevel = thread !== null || hostAnswer !== undefined || levelMatters(message);
    let on = true;
    if (!needsLevel) {
      on = false;
    } else if (ragon) {
      const check = this.options.airgappedOn ?? checkAirgappedOn;
      on = await check(ragon, thread, thread !== null ? this.filter.placeOf(thread) : (this.options.cwd ?? null), env);
    }
    if (this.child !== active || this.sessionGeneration !== generation) throw new Error("the session changed");
    const vetted = this.filter.fromPanel(message, new EditorPrompts({ prompt, airgapped: on, askRoot: root }));
    if ("refuse" in vetted) throw new Error(vetted.refuse[FAILED]);
    const child = this.child;
    if (!child || !child.running || !child.write(vetted.send)) {
      throw new Error("the agent's server is not running");
    }
  }

  /** Stops the child, rejects pending host-owned requests, and waits for the child to close. */
  stop(): Promise<void> {
    const child = this.child;
    if (!child) return Promise.resolve();
    this.filter.reset();
    this.rejectOwn("the agent's server is not running");
    this.clearBusy();
    const closed = child.stop();
    this.child = null;
    this.launch = null;
    return closed;
  }

  private incoming(line: string): void {
    if (line.trim() === "") return;
    const parsed = parseLine(line);
    if (
      isRecord(parsed) &&
      "id" in parsed &&
      typeof parsed.method !== "string" &&
      ("result" in parsed || "error" in parsed) &&
      typeof parsed.id === "string" &&
      parsed.id.startsWith(HOST_ID_PREFIX)
    ) {
      const key = JSON.stringify(parsed.id);
      const waiting = this.own.get(key);
      if (waiting) {
        this.own.delete(key);
        clearTimeout(waiting.timer);
        waiting.resolve(parsed);
      }
      return;
    }
    const filtered = this.filter.fromServer(line);
    if (filtered === null) return;
    if ("protocolError" in filtered) {
      this.events.protocolError(filtered.protocolError);
      return;
    }
    // A child past the state limit would have its requests dropped unanswered.
    if ("stateLimit" in filtered) {
      this.events.protocolError(STATE_LIMIT);
      this.stop();
      return;
    }
    const frame = filtered.deliver;
    if (this.marker && !("id" in frame) && typeof frame.method === "string" && this.busy.observe(frame.method, frame.params)) {
      this.syncBusyMarker();
    }
    this.events.message(frame);
  }

  private syncBusyMarker(): void {
    if (!this.marker) return;
    try {
      this.busy.syncMarker(this.marker);
    } catch {
      // An unavailable Night Shift directory must not stop the editor session.
    }
  }

  private clearBusy(): void {
    this.busy = new BusyTracker();
    this.syncBusyMarker();
    this.marker = null;
  }

  private exited(code: number | null): void {
    this.sessionGeneration += 1;
    this.clearBusy();
    this.filter.reset();
    this.rejectOwn("the agent's server exited");
    this.events.exit(code);
  }

  private rejectOwn(reason: string): void {
    for (const waiting of this.own.values()) {
      clearTimeout(waiting.timer);
      waiting.reject(new Error(reason));
    }
    this.own.clear();
  }
}
