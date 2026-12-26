// A program started so that everything it starts can be ended as one, whatever has ended in between
// (ragon-tracker#3743). Nothing is looked for by its process id, which the system gives to another program
// once its owner has ended: a process of ours that stays until it is released holds the programs together.

import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import type { Readable } from "node:stream";

export interface LedOptions {
  shell: boolean;
  windowsHide?: boolean;
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  stdin: "pipe" | "ignore";
}

/** Whether a program ran whose result did not arrive: certainly not, it may have, or it ran and ended. */
export type Ran = "no" | "maybe" | "yes";

/** How the program ended; `failed` is the system's name for why it never started. */
export interface Outcome {
  code: number | null;
  signal: NodeJS.Signals | null;
  failed?: string;
  /** Windows: the result did not arrive. What is known of the program, and the words for the user. */
  lost?: { ran: Ran; why: string };
}

/** Said where Windows did not let the program into a job: it was not started. */
export const NOT_HELD = "Windows did not let Ragon control this command, so Ragon did not start it. "
  + "Allow Windows PowerShell to run with Add-Type on this computer, or ask your administrator to, and try again.";

// The other three do not advise to run the command again: what it did is not known, or it did its work.
/** Said where the leader was lost between its last word before the start and its first one after it. */
export const MAY_HAVE_RUN = "Ragon lost this command while Windows was starting it, so it may have run.";
/** Said where the program was started, but not seen to end. */
export const CUT_SHORT = "This command started, but Ragon lost it before it had the result, so it may have done all of its work or only a part.";
/** Said where the program ended by itself, but what it left running was not let go. */
export const LEFT_ENDED = "This command ran and ended, but Windows may have ended what it left running.";

export interface Led {
  /** Linux and macOS: the program. Windows: the leader. */
  child: ChildProcess;
  /** The program's outputs; they end with the last program that holds them. */
  stdout: Readable;
  stderr: Readable;
  /** Leaves alone, once the program has ended, what it left running. */
  release(): void;
  /** Ends the program and everything it started. Does nothing once nothing holds them together. */
  end(): void;
  /** The program's own end, from the child's `close` event. */
  outcome(code: number | null, signal: NodeJS.Signals | null): Outcome;
}

/**
 * Linux and macOS: the program leads a process group of its own and is Node's own child, so Node reads
 * how it ended from the system. A second shell waits in the group: it keeps the group's number from
 * being given to another program once the leader has ended, and ends the group when it is told to on
 * descriptor 3. It is not the program's child, which could wait for it.
 * The first signal is one it ignores: macOS can miss a program that is being started just then.
 * Descriptor 3 is closed by a line of its own: the bash of macOS gives a copy of it to the program otherwise.
 */
const LEADER_SH = `failed=
case $1 in
  */*) if [ ! -e "$1" ]; then failed=ENOENT; elif [ -d "$1" ] || [ ! -x "$1" ]; then failed=EACCES; fi ;;
  *) command -v "$1" >/dev/null 2>&1 || failed=ENOENT ;;
esac
if [ "$failed" ]; then
  echo "$failed" >&3
  exit 127
fi
( (
  trap '' HUP INT QUIT TERM USR1 USR2
  read -r word
  if [ "$word" = end ]; then kill -TERM 0; kill -KILL 0; fi
) <&3 3<&- >/dev/null 2>&1 & )
exec 3<&-
exec "$@"`;

function leadGroup(file: string, args: readonly string[], options: LedOptions): Led {
  const program = options.shell ? ["/bin/sh", "-c", [file, ...args].join(" ")] : [file, ...args];
  const child = spawn("/bin/sh", ["-c", LEADER_SH, "sh", ...program], {
    shell: false, cwd: options.cwd, env: options.env, stdio: [options.stdin, "pipe", "pipe", "pipe"], detached: true,
  });
  const control = child.stdio[3] as import("node:net").Socket;
  let said = "";
  control.on("error", () => undefined).on("data", (chunk) => { said += String(chunk); });
  return {
    child,
    stdout: child.stdout!,
    stderr: child.stderr!,
    release: () => control.end(),
    end: () => {
      if (child.pid === undefined) return;
      // Once Node has seen the leader end, no number is used: the shell in the group ends its own group.
      if (child.exitCode !== null || child.signalCode !== null) return void control.end("end\n");
      // Until then the leader's process id, and so the group's, is no other program's.
      // Twice, for the same reason as above.
      for (let i = 0; i < 2; i++) {
        try {
          process.kill(-child.pid, "SIGKILL");
        } catch {
          return;
        }
      }
    },
    outcome: (code, signal) => {
      const word = said.trim();
      return word ? { code: null, signal: null, failed: word } : { code, signal };
    },
  };
}

/**
 * Windows: a job object, which every program started inside belongs to. The program is created in it
 * (the job list of its start information), so there is no moment at which it runs, or only exists,
 * outside. The job ends its programs when its only handle closes, so when the leader ends, unless the
 * leader has taken that limit off, which it does once it is released. The leader does not join the job:
 * what a run in time leaves running would then stay in the job Node keeps its own children in, and end
 * with the app.
 * The program's outputs are the leader's descriptors 3 and 4: PowerShell keeps a copy of its own output
 * open for as long as it runs, so the outputs would never end. What happened is said on descriptor 5,
 * which the program does not get; the leader's exit status means nothing.
 * No single quote and no line comment may stand in here: it is one quoted word of a PowerShell line.
 */
const LEADER_CS = `
using System; using System.IO; using System.Text; using System.Runtime.InteropServices;
public static class RagonLeader {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct Startup { public int size; public string a, b, c; public int d, e, f, g, h, i, j, flags; public short k, l; public IntPtr m, input, output, error, attributes; }
  [StructLayout(LayoutKind.Sequential)] struct Started { public IntPtr process, thread; public int a, b; }
  const string K = "kernel32.dll";
  [DllImport(K)] static extern IntPtr GetStdHandle(int which);
  [DllImport(K)] static extern bool SetHandleInformation(IntPtr handle, int mask, int flags);
  [DllImport(K)] static extern bool CloseHandle(IntPtr handle);
  [DllImport(K)] static extern bool WriteFile(IntPtr handle, byte[] bytes, int size, out int written, IntPtr overlapped);
  [DllImport(K)] static extern bool CreatePipe(out IntPtr read, out IntPtr write, IntPtr security, int size);
  [DllImport(K, CharSet = CharSet.Unicode)] static extern IntPtr CreateFileW(string name, uint access, int share, IntPtr security, int how, int flags, IntPtr template);
  [DllImport(K, CharSet = CharSet.Unicode)] static extern IntPtr CreateJobObjectW(IntPtr security, string name);
  [DllImport(K)] static extern bool SetInformationJobObject(IntPtr job, int kind, byte[] value, int size);
  [DllImport(K)] static extern bool InitializeProcThreadAttributeList(IntPtr list, int count, int flags, ref IntPtr size);
  [DllImport(K)] static extern bool UpdateProcThreadAttribute(IntPtr list, int flags, IntPtr which, IntPtr value, IntPtr size, IntPtr a, IntPtr b);
  [DllImport(K, CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string file, StringBuilder line, IntPtr a, IntPtr b, bool inherit, int flags, IntPtr env, string folder, ref Startup startup, out Started started);
  [DllImport(K)] static extern bool TerminateProcess(IntPtr process, uint code);
  [DllImport(K)] static extern int WaitForSingleObject(IntPtr handle, int time);
  [DllImport(K)] static extern bool GetExitCodeProcess(IntPtr process, out uint code);
  [DllImport(K)] static extern IntPtr GetCurrentProcess();
  [DllImport(K)] static extern void GetStartupInfoW(IntPtr info);
  /* Node hands descriptors over as the C runtime does: their number, a byte for each, then the handles. */
  static IntPtr Descriptor(int which) {
    IntPtr info = Marshal.AllocHGlobal(256);
    GetStartupInfoW(info);
    IntPtr list = Marshal.ReadIntPtr(info, IntPtr.Size == 8 ? 72 : 52);
    return Marshal.ReadIntPtr(list, 4 + Marshal.ReadInt32(list) + which * IntPtr.Size);
  }
  static bool Say(string word) {
    byte[] bytes = Encoding.ASCII.GetBytes(word + (char)10);
    int written;
    return WriteFile(Descriptor(5), bytes, bytes.Length, out written, IntPtr.Zero) && written == bytes.Length;
  }
  static void Leave(string word) { Say(word); TerminateProcess(GetCurrentProcess(), 0); }
  static bool Limit(IntPtr job, bool on) {
    byte[] limits = new byte[IntPtr.Size == 8 ? 144 : 112];
    if (on) limits[17] = 0x20;
    return SetInformationJobObject(job, 9, limits, limits.Length);
  }
  static IntPtr Inside(IntPtr job) {
    IntPtr size = IntPtr.Zero;
    InitializeProcThreadAttributeList(IntPtr.Zero, 1, 0, ref size);
    IntPtr list = Marshal.AllocHGlobal(size), jobs = Marshal.AllocHGlobal(IntPtr.Size);
    Marshal.WriteIntPtr(jobs, job);
    if (!InitializeProcThreadAttributeList(list, 1, 0, ref size)) return IntPtr.Zero;
    return UpdateProcThreadAttribute(list, 0, (IntPtr)0x2000D, jobs, (IntPtr)IntPtr.Size, IntPtr.Zero, IntPtr.Zero) ? list : IntPtr.Zero;
  }
  public static void Run() {
    Stream control = Console.OpenStandardInput();
    StringBuilder text = new StringBuilder();
    for (int c = control.ReadByte(); c > 10; c = control.ReadByte()) text.Append((char)c);
    string[] said = text.ToString().Split((char)32);
    for (int n = 0; n < said.Length; n++) said[n] = Encoding.UTF8.GetString(Convert.FromBase64String(said[n]));
    IntPtr job = CreateJobObjectW(IntPtr.Zero, null);
    if (said.Length != 5 || job == IntPtr.Zero || !Limit(job, true)) Leave("unheld");
    Startup startup = new Startup();
    startup.size = Marshal.SizeOf(typeof(Startup));
    startup.attributes = Inside(job);
    if (startup.attributes == IntPtr.Zero) Leave("unheld");
    IntPtr input, unused;
    if (said[4] == "pipe") CreatePipe(out input, out unused, IntPtr.Zero, 0);
    else input = CreateFileW("NUL", 0x80000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
    SetHandleInformation(input, 1, 1);
    SetHandleInformation(GetStdHandle(-10), 1, 0);
    if (!SetHandleInformation(Descriptor(5), 1, 0)) Leave("unheld");
    startup.flags = 0x100;
    startup.input = input; startup.output = Descriptor(3); startup.error = Descriptor(4);
    Started started;
    /* Said before the start: without this word there was none. */
    if (!Say("starting")) Leave("unheld");
    if (!CreateProcessW(said[0], new StringBuilder(said[1]), IntPtr.Zero, IntPtr.Zero, true, 0x08080400, Marshal.StringToHGlobalUni(said[3]), said[2], ref startup, out started))
      Leave("failed " + Marshal.GetLastWin32Error());
    Say("started");
    CloseHandle(input); CloseHandle(startup.output); CloseHandle(startup.error);
    uint code;
    WaitForSingleObject(started.process, -1);
    if (!GetExitCodeProcess(started.process, out code)) Leave("lost");
    Say("exit " + code);
    control.ReadByte();
    Leave(Limit(job, false) ? "released" : "kept");
  }
}`;

// Only the system's own modules: a folder of the caller's PSModulePath must not take the place of Add-Type.
const LEADER_PS = `$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; $env:PSModulePath = $PSHOME + '\\Modules'; `
  + `Add-Type -TypeDefinition '${LEADER_CS.replace(/\s*\n\s*/g, " ")}'; [RagonLeader]::Run()`;

/**
 * What the leader said on its own descriptor, as the program's end. It can be lost at any moment, and each
 * word says how far it had come: only its silence, or its own refusal, means that the program did not start.
 */
export function windowsOutcome(said: string): Outcome {
  const none = { code: null, signal: null };
  const lost = (ran: Ran, why: string): Outcome => ({ ...none, lost: { ran, why } });
  if (said === "" || said === "unheld\n") return lost("no", NOT_HELD);
  // Whole lines only.
  const [first, second = "", exit = "", last] = said.split("\n").slice(0, -1);
  if (first !== "starting") return lost("maybe", MAY_HAVE_RUN);
  const failed = /^failed (\d+)$/.exec(second);
  if (failed) {
    const error = Number(failed[1]);
    // "Not supported" and "wrong parameter" are about the job: Windows does not know it at the start of a program.
    if (error === 50 || error === 87) return lost("no", NOT_HELD);
    return { ...none, failed: [2, 3, 267].includes(error) ? "ENOENT" : error === 5 ? "EACCES" : "UNKNOWN" };
  }
  if (second !== "started") return lost("maybe", MAY_HAVE_RUN);
  const code = /^exit (\d+)$/.exec(exit);
  if (!code) return lost("maybe", CUT_SHORT);
  return last === "released" ? { code: Number(code[1]), signal: null } : lost("yes", LEFT_ENDED);
}

/** One argument as Windows programs read it back from their command line. */
export function quoteArgument(arg: string): string {
  if (arg !== "" && !/[\s"]/.test(arg)) return arg;
  return `"${arg.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\+)$/, "$1$1")}"`;
}

/** The names libuv adds to every environment, from this process's. */
const REQUIRED = ["HOMEDRIVE", "HOMEPATH", "LOGONSERVER", "PATH", "SYSTEMDRIVE", "SYSTEMROOT", "TEMP", "USERDOMAIN", "USERNAME", "USERPROFILE", "WINDIR"];

/** `env` as Node hands it to a program: of two spellings of a name the first in order counts. */
function windowsEnvironment(env: NodeJS.ProcessEnv): Map<string, string> {
  const block = new Map<string, string>();
  const add = (name: string, value: string | undefined) => {
    if (value !== undefined && !block.has(name.toUpperCase())) block.set(name.toUpperCase(), `${name}=${value}`);
  };
  for (const name of Object.keys(env).sort()) add(name, env[name]);
  for (const name of REQUIRED) add(name, process.env[name]);
  return block;
}

/** The program `file` names, looked for as Node does, but never in `cwd` for a name without a folder. */
function windowsProgram(file: string, cwd: string, search: string): string | null {
  const folders = /[\\/]/.test(file) ? [cwd] : search.split(";").filter((folder) => path.isAbsolute(folder));
  for (const folder of folders) {
    const place = path.resolve(folder, file);
    for (const candidate of [place, `${place}.com`, `${place}.exe`]) {
      if (fs.statSync(candidate, { throwIfNoEntry: false })?.isFile()) return candidate;
    }
  }
  return null;
}

function leadJob(file: string, args: readonly string[], options: LedOptions): Led | null {
  const { cwd = process.cwd(), env = process.env } = options;
  const block = windowsEnvironment(env);
  const root = process.env.SystemRoot ?? "C:\\Windows";
  const system = `${root}\\System32`;
  const program = options.shell ? process.env.ComSpec ?? `${system}\\cmd.exe` : windowsProgram(file, cwd, (block.get("PATH") ?? "").replace(/^[^=]*=/, ""));
  if (program === null || !fs.statSync(cwd, { throwIfNoEntry: false })?.isDirectory()) return null;
  const line = options.shell ? `${quoteArgument(program)} /d /s /c "${[file, ...args].join(" ")}"` : [file, ...args].map(quoteArgument).join(" ");
  const environment = `${[...block.keys()].sort().map((name) => block.get(name)).join("\0")}\0`;
  if ([line, cwd, ...block.values()].some((text) => text.includes("\0"))) {
    throw Object.assign(new TypeError("a command, its folder or its environment holds a null byte"), { code: "ERR_INVALID_ARG_VALUE" });
  }
  // Its own folder and environment are the system's: PowerShell must load nothing that the caller's name.
  const child = spawn(`${system}\\WindowsPowerShell\\v1.0\\powershell.exe`, ["-NoProfile", "-NonInteractive", "-InputFormat", "None", "-Command", LEADER_PS], {
    shell: false, windowsHide: options.windowsHide, cwd: process.env.SystemRoot ? system : undefined,
    env: { SystemRoot: root, PATH: system, TMP: process.env.TMP }, stdio: ["pipe", "ignore", "ignore", "pipe", "pipe", "pipe"],
  });
  const control = child.stdin!;
  control.on("error", () => undefined);
  let said = "";
  (child.stdio as unknown as Readable[])[5].on("data", (chunk) => { said += String(chunk); })
    // What it could not hand over is no silence.
    .on("error", () => { said += "?"; });
  control.write(`${[program, line, path.resolve(cwd), environment, options.stdin].map((word) => Buffer.from(word).toString("base64")).join(" ")}\n`);
  return {
    child,
    stdout: child.stdio[3] as Readable,
    stderr: child.stdio[4] as Readable,
    release: () => control.end("\n"),
    // By the handle Node holds of the leader, not by a process id.
    end: () => void child.kill("SIGKILL"),
    outcome: () => windowsOutcome(said),
  };
}

/** Starts `file` so that it is held with all it starts; null where there is no such program or folder. */
export function lead(file: string, args: readonly string[], options: LedOptions): Led | null {
  return process.platform === "win32" ? leadJob(file, args, options) : leadGroup(file, args, options);
}
