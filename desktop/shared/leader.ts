// A program started so that everything it starts can be ended as one, whatever has ended in between
// (ragon-tracker#3743). Nothing is looked for by its process id, which the system gives to another program
// once its owner has ended: a leader that stays until it is released holds the programs together.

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

/** How the program ended; `failed` is the system's name for why it never started. */
export interface Outcome {
  code: number | null;
  signal: NodeJS.Signals | null;
  failed?: string;
  /** Windows would not hold the program; it was not started. */
  unheld?: boolean;
}

export interface Led {
  /** The leader. */
  child: ChildProcess;
  /** The program's outputs; they end with the last program that holds them. */
  stdout: Readable;
  stderr: Readable;
  /** Lets the leader end once the program has; what the program left running is then left alone. */
  release(): void;
  /** Ends the program and everything it started. Does nothing once the leader has ended. */
  end(): void;
  /** The program's own end, from the leader's (its `close` event). */
  outcome(code: number | null, signal: NodeJS.Signals | null): Outcome;
}

/**
 * Linux and macOS: the leader's process group. It says on descriptor 3 how the program ended, closes its
 * own copies of the outputs, and waits there.
 */
const LEADER_SH = `failed=
case $1 in
  */*) if [ ! -e "$1" ]; then failed=ENOENT; elif [ -d "$1" ] || [ ! -x "$1" ]; then failed=EACCES; fi ;;
  *) command -v "$1" >/dev/null 2>&1 || failed=ENOENT ;;
esac
if [ "$failed" ]; then
  echo "$failed" >&3
else
  "$@" 3<&-
  echo $? >&3
fi
exec <&- >&- 2>&-
read -r _ <&3`;

const SIGNALS: Record<number, NodeJS.Signals> = { 1: "SIGHUP", 2: "SIGINT", 3: "SIGQUIT", 6: "SIGABRT", 9: "SIGKILL", 11: "SIGSEGV", 13: "SIGPIPE", 14: "SIGALRM", 15: "SIGTERM" };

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
    release: () => control.end("\n"),
    end: () => {
      // Until Node has seen the leader end, its process id, and so the group's, is no other program's.
      if (child.pid === undefined || child.exitCode !== null || child.signalCode !== null) return;
      // Twice: macOS can miss a program that is being started just then.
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
      if (/^E[A-Z]+$/.test(word)) return { code: null, signal: null, failed: word };
      // The leader was ended before the program: nothing is known of that one.
      if (!/^\d+$/.test(word)) return { code: code || null, signal: signal ?? "SIGKILL" };
      // A shell gives a program that a signal ended 128 and the signal's number.
      const status = Number(word);
      const by = status > 128 ? SIGNALS[status - 128] : undefined;
      return by ? { code: null, signal: by } : { code: status, signal: null };
    },
  };
}

/** The leader's exit code where it could not hold the program, and, with Windows' error added, where the program did not start. */
const UNHELD = 0x5248_0000;
const NOT_STARTED = 0x5247_0000;

/**
 * Windows: a job object, which every program started inside belongs to. The program is put into it before
 * its first instruction. The job ends its programs when its only handle closes, so when the leader ends,
 * unless the leader has taken that limit off, which it does once it is released.
 * The program's outputs are the leader's descriptors 3 and 4: PowerShell keeps a copy of its own output
 * open for as long as it runs, so the outputs would never end.
 * No single quote and no line comment may stand in here: it is one quoted word of a PowerShell line.
 */
const LEADER_CS = `
using System; using System.IO; using System.Text; using System.Runtime.InteropServices;
public static class RagonLeader {
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
  struct Startup { public int size; public string a, b, c; public int d, e, f, g, h, i, j, flags; public short k, l; public IntPtr m, input, output, error; }
  [StructLayout(LayoutKind.Sequential)] struct Started { public IntPtr process, thread; public int a, b; }
  const string K = "kernel32.dll";
  [DllImport(K)] static extern IntPtr GetStdHandle(int which);
  [DllImport(K)] static extern bool SetHandleInformation(IntPtr handle, int mask, int flags);
  [DllImport(K)] static extern bool CloseHandle(IntPtr handle);
  [DllImport(K)] static extern bool CreatePipe(out IntPtr read, out IntPtr write, IntPtr security, int size);
  [DllImport(K, CharSet = CharSet.Unicode)] static extern IntPtr CreateFileW(string name, uint access, int share, IntPtr security, int how, int flags, IntPtr template);
  [DllImport(K, CharSet = CharSet.Unicode)] static extern IntPtr CreateJobObjectW(IntPtr security, string name);
  [DllImport(K)] static extern bool SetInformationJobObject(IntPtr job, int kind, byte[] value, int size);
  [DllImport(K)] static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
  [DllImport(K, CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string file, StringBuilder line, IntPtr a, IntPtr b, bool inherit, int flags, IntPtr env, string folder, ref Startup startup, out Started started);
  [DllImport(K)] static extern bool TerminateProcess(IntPtr process, uint code);
  [DllImport(K)] static extern int ResumeThread(IntPtr thread);
  [DllImport(K)] static extern int WaitForSingleObject(IntPtr handle, int time);
  [DllImport(K)] static extern bool GetExitCodeProcess(IntPtr process, out uint code);
  [DllImport(K)] static extern IntPtr GetCurrentProcess();
  static void Exit(uint code) { TerminateProcess(GetCurrentProcess(), code); }
  [DllImport(K)] static extern void GetStartupInfoW(IntPtr info);
  /* Node hands descriptors over as the C runtime does: their number, a byte for each, then the handles. */
  static IntPtr Descriptor(int which) {
    IntPtr info = Marshal.AllocHGlobal(256);
    GetStartupInfoW(info);
    IntPtr list = Marshal.ReadIntPtr(info, IntPtr.Size == 8 ? 72 : 52);
    return Marshal.ReadIntPtr(list, 4 + Marshal.ReadInt32(list) + which * IntPtr.Size);
  }
  static bool Limit(IntPtr job, bool on) {
    byte[] limits = new byte[IntPtr.Size == 8 ? 144 : 112];
    if (on) limits[17] = 0x20;
    return SetInformationJobObject(job, 9, limits, limits.Length);
  }
  public static void Run() {
    Stream control = Console.OpenStandardInput();
    StringBuilder text = new StringBuilder();
    for (int c = control.ReadByte(); c > 10; c = control.ReadByte()) text.Append((char)c);
    string[] said = text.ToString().Split((char)32);
    for (int n = 0; n < said.Length; n++) said[n] = Encoding.UTF8.GetString(Convert.FromBase64String(said[n]));
    IntPtr job = CreateJobObjectW(IntPtr.Zero, null);
    if (said.Length != 5 || job == IntPtr.Zero || !Limit(job, true)) Exit(${UNHELD});
    IntPtr input, unused;
    if (said[4] == "pipe") CreatePipe(out input, out unused, IntPtr.Zero, 0);
    else input = CreateFileW("NUL", 0x80000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
    SetHandleInformation(input, 1, 1);
    SetHandleInformation(GetStdHandle(-10), 1, 0);
    Startup startup = new Startup();
    startup.size = Marshal.SizeOf(typeof(Startup));
    startup.flags = 0x100;
    startup.input = input; startup.output = Descriptor(3); startup.error = Descriptor(4);
    Environment.SetEnvironmentVariable("PSModulePath", said[3] == "" ? null : said[3]);
    Started started;
    if (!CreateProcessW(said[0], new StringBuilder(said[1]), IntPtr.Zero, IntPtr.Zero, true, 0x08000004, IntPtr.Zero, said[2], ref startup, out started))
      Exit(${NOT_STARTED} | (uint)(Marshal.GetLastWin32Error() & 0xffff));
    if (!AssignProcessToJobObject(job, started.process)) { TerminateProcess(started.process, 1); Exit(${UNHELD}); }
    ResumeThread(started.thread);
    CloseHandle(input); CloseHandle(startup.output); CloseHandle(startup.error);
    uint code;
    WaitForSingleObject(started.process, -1);
    GetExitCodeProcess(started.process, out code);
    control.ReadByte();
    Limit(job, false);
    Exit(code);
  }
}`;

const LEADER_PS = `$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; `
  + `try { Add-Type -TypeDefinition '${LEADER_CS.replace(/\s*\n\s*/g, " ")}'; [RagonLeader]::Run() } catch { exit ${UNHELD} }`;

/** One argument as Windows programs read it back from their command line. */
export function quoteArgument(arg: string): string {
  if (arg !== "" && !/[\s"]/.test(arg)) return arg;
  return `"${arg.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\+)$/, "$1$1")}"`;
}

const valueOf = (env: NodeJS.ProcessEnv, name: string) => env[Object.keys(env).sort().find((key) => key.toUpperCase() === name) ?? name];

/** The program `file` names, looked for as Node does, but never in `cwd` for a name without a folder. */
function windowsProgram(file: string, cwd: string, env: NodeJS.ProcessEnv): string | null {
  const folders = /[\\/]/.test(file) ? [cwd] : (valueOf(env, "PATH") ?? "").split(";").filter((folder) => path.isAbsolute(folder));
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
  const program = options.shell ? process.env.ComSpec ?? `${process.env.SystemRoot ?? "C:\\Windows"}\\System32\\cmd.exe` : windowsProgram(file, cwd, env);
  if (program === null || !fs.statSync(cwd, { throwIfNoEntry: false })?.isDirectory()) return null;
  const line = options.shell ? `${quoteArgument(program)} /d /s /c "${[file, ...args].join(" ")}"` : [file, ...args].map(quoteArgument).join(" ");
  const system = `${process.env.SystemRoot ?? "C:\\Windows"}\\System32`;
  // Its own folder is the system's: PowerShell must load nothing from the program's.
  const child = spawn(`${system}\\WindowsPowerShell\\v1.0\\powershell.exe`, ["-NoProfile", "-NonInteractive", "-InputFormat", "None", "-Command", LEADER_PS], {
    shell: false, windowsHide: options.windowsHide, cwd: process.env.SystemRoot ? system : undefined, env, stdio: ["pipe", "ignore", "ignore", "pipe", "pipe"],
  });
  const control = child.stdin!;
  control.on("error", () => undefined);
  // PowerShell changes PSModulePath for itself; the program gets the caller's.
  const words = [program, line, path.resolve(cwd), valueOf(env, "PSMODULEPATH") ?? "", options.stdin];
  control.write(`${words.map((word) => Buffer.from(word).toString("base64")).join(" ")}\n`);
  return {
    child,
    stdout: child.stdio[3] as Readable,
    stderr: child.stdio[4] as Readable,
    release: () => control.end("\n"),
    // By the handle Node holds of the leader, not by a process id.
    end: () => void child.kill("SIGKILL"),
    outcome: (code, signal) => {
      if (code === UNHELD) return { code: null, signal: null, unheld: true };
      if (code === null || (code & 0xffff_0000) !== NOT_STARTED) return { code, signal };
      const error = code & 0xffff;
      return { code: null, signal: null, failed: [2, 3, 267].includes(error) ? "ENOENT" : error === 5 ? "EACCES" : "UNKNOWN" };
    },
  };
}

/** Starts `file` under a leader; null where there is no such program or folder. */
export function lead(file: string, args: readonly string[], options: LedOptions): Led | null {
  return process.platform === "win32" ? leadJob(file, args, options) : leadGroup(file, args, options);
}
