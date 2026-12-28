// A program started so that everything it starts can be ended as one, whatever has ended in between
// (ragon-tracker#3743). Nothing is looked for by its process id, which the system gives to another program
// once its owner has ended: a process of ours that stays until it is released holds the programs together.
// On Windows that process starts every program of ours (ragon-tracker#4181): Node's own start looks a name up
// again and takes another file where that one is gone; the system's, which it calls, takes that file or none.

import { spawn, spawnSync, type ChildProcess, type SpawnOptions, type StdioOptions } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { PassThrough, type Readable, type Writable } from "node:stream";
import { findProgram, isBatch, quoteForCmd, systemProgram, systemRoot, unquoteForCmd } from "./programs";

/**
 * What ends with the holder of a Windows program: "tree", it and all it started; "alone", only it, as with
 * Node's own children; "free", nothing, and the holder ends once it runs; "watched", nothing, but its end is told.
 * "server" is "alone", and the holder ends it when told to, not by its own end: then it also ends what the program was
 * just starting, which nobody else would ever let run (ragon-tracker#6913). What did get going stays.
 */
export type Hold = "tree" | "alone" | "server" | "free" | "watched";

/**
 * How long the end of a "server" is waited for. A holder that has not ended it by then is ended itself, and the program
 * with it; one that has is left to what it still does, and the caller hears of the end.
 */
const STOP_MS = 5_000;

export interface LedOptions {
  shell: boolean;
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  /** "given": what is written to `input`. "pipe": an input that never ends. */
  stdin: "pipe" | "ignore" | "given";
  /** Windows only, as is the rest; "tree" by default. */
  hold?: Hold;
  /** Without a console, and in a group of its own, as Node's `detached`. */
  detached?: boolean;
  /** This process's own outputs, or none, in place of pipes. */
  outputs?: "inherit" | "ignore";
  /** All that the holder has said, each time it says more. */
  heard?(said: string): void;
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
  /** The program's input, where it is "given". */
  input?: Writable | null;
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
    shell: false, cwd: options.cwd, env: options.env, stdio: [options.stdin === "ignore" ? "ignore" : "pipe", "pipe", "pipe", "pipe"], detached: true,
  });
  const control = child.stdio[3] as import("node:net").Socket;
  let said = "";
  control.on("error", () => undefined).on("data", (chunk) => { said += String(chunk); });
  return {
    child,
    stdout: child.stdout!,
    stderr: child.stderr!,
    input: child.stdin,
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
 * The program is named apart from the command line and in full, so the system starts that file or none: it
 * looks nowhere else and adds no ending. A script is read by cmd.exe, by name, line for line: the script is held open
 * so that nobody can write, rename or remove it, and each folder above it so that nobody can rename or remove that,
 * until the shell ends. Under a volume path cmd.exe found no script at all, so the script keeps the name it was given,
 * after a check that this name leads to the held file. A path that cannot be held is refused. Not held is the drive
 * letter itself: a program of the same sign-in could give it another meaning while the script runs.
 * It gets the leader's own console, which has no window: one of its own took as long to make as a short program runs.
 * No single quote and no line comment may stand in here: it is one quoted word of a PowerShell line.
 */
const LEADER_CS = `
using System; using System.IO; using System.Text; using System.Collections.Generic; using System.Diagnostics; using System.Runtime.InteropServices;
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
  [DllImport("user32.dll")] static extern bool AllowSetForegroundWindow(int process);
  [DllImport(K, CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateFileW(string name, uint access, int share, IntPtr security, int how, int flags, IntPtr template);
  [DllImport(K, CharSet = CharSet.Unicode, SetLastError = true)] static extern uint GetFinalPathNameByHandleW(IntPtr handle, StringBuilder name, int size, int flags);
  [StructLayout(LayoutKind.Sequential)] struct FileInfo {
    public uint attributes, createdLow, createdHigh, accessedLow, accessedHigh, writtenLow, writtenHigh;
    public uint volume, sizeHigh, sizeLow, links, indexHigh, indexLow;
  }
  [DllImport(K, SetLastError = true)] static extern bool GetFileInformationByHandle(IntPtr handle, out FileInfo info);
  [DllImport(K, SetLastError = true)] static extern bool DuplicateHandle(IntPtr source, IntPtr handle, IntPtr target, out IntPtr copy, uint access, bool inherit, uint options);
  [DllImport(K, SetLastError = true)] static extern uint ResumeThread(IntPtr thread);
  [DllImport(K, CharSet = CharSet.Unicode)] static extern IntPtr CreateJobObjectW(IntPtr security, string name);
  [DllImport(K)] static extern bool SetInformationJobObject(IntPtr job, int kind, byte[] value, int size);
  [DllImport(K)] static extern bool InitializeProcThreadAttributeList(IntPtr list, int count, int flags, ref IntPtr size);
  [DllImport(K)] static extern bool UpdateProcThreadAttribute(IntPtr list, int flags, IntPtr which, IntPtr value, IntPtr size, IntPtr a, IntPtr b);
  [DllImport(K, CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string file, StringBuilder line, IntPtr a, IntPtr b, bool inherit, int flags, IntPtr env, string folder, ref Startup startup, out Started started);
  [DllImport(K)] static extern bool TerminateProcess(IntPtr process, uint code);
  [DllImport(K)] static extern int WaitForSingleObject(IntPtr handle, int time);
  [DllImport(K)] static extern bool GetExitCodeProcess(IntPtr process, out uint code);
  [DllImport(K)] static extern IntPtr GetCurrentProcess();
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct Listed {
    public int size, used, id; public IntPtr heap; public int module, threads, parent, priority, flags;
    [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string file;
  }
  [DllImport(K)] static extern IntPtr CreateToolhelp32Snapshot(int what, int process);
  [DllImport(K, CharSet = CharSet.Unicode)] static extern bool Process32FirstW(IntPtr list, ref Listed listed);
  [DllImport(K, CharSet = CharSet.Unicode)] static extern bool Process32NextW(IntPtr list, ref Listed listed);
  [DllImport("ntdll.dll")] static extern int NtQueryInformationProcess(IntPtr process, int kind, IntPtr[] value, int size, IntPtr written);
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
  /* 0x20: its programs end with the job. 0x10: what they start is not in it. */
  static bool Limit(IntPtr job, byte limit) {
    byte[] limits = new byte[IntPtr.Size == 8 ? 144 : 112];
    limits[17] = limit;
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
  /* What a program that has ended was just starting: made, but not yet let run, and nobody else can let it. So it is a
     child of that program, made since then, with one thread that is suspended and has used no time. Anything else has
     got going, or has somebody who lets it go on. Its handle is taken first, so that its number stays its own. A new
     thread is not suspended at once, and waits for other things before that: such a one is looked at again. */
  static void EndUnstarted(int parent, DateTime since) {
    bool again = true;
    for (int look = 0; again && look < 20; look++) {
      if (look > 0) System.Threading.Thread.Sleep(10);
      again = false;
      /* One list of all programs, with who made them: to ask each of them took seconds on a busy computer. */
      IntPtr list = CreateToolhelp32Snapshot(2, 0);
      if (list == (IntPtr)(-1)) { again = true; continue; }
      Listed listed = new Listed();
      listed.size = Marshal.SizeOf(typeof(Listed));
      for (bool more = Process32FirstW(list, ref listed); more; more = Process32NextW(list, ref listed)) {
        if (listed.parent != parent || listed.threads != 1) continue;
        try {
          using (Process one = Process.GetProcessById(listed.id)) {
            IntPtr held = one.Handle;
            IntPtr[] basic = new IntPtr[6];
            if (NtQueryInformationProcess(held, 0, basic, 6 * IntPtr.Size, IntPtr.Zero) != 0 || basic[5] != (IntPtr)parent) continue;
            if (one.StartTime.ToUniversalTime() < since || one.TotalProcessorTime != TimeSpan.Zero) continue;
            /* Looked for again until it is gone or has got going, whatever this look comes to. */
            again = true;
            ProcessThread only = one.Threads[0];
            if (one.Threads.Count == 1 && only.ThreadState == System.Diagnostics.ThreadState.Wait && only.WaitReason == ThreadWaitReason.Suspended) TerminateProcess(held, 1);
          }
        } catch (Exception) { /* Ended meanwhile, or not ours to end. */ }
      }
      CloseHandle(list);
    }
  }
  /* With its drive, or on a share; 92 and 47 are the two slashes, 58 the colon. */
  static bool Full(string file) {
    if (file.Length < 4) return false;
    bool second = file[1] == 92 || file[1] == 47;
    return second ? file[0] == 92 || file[0] == 47 : file[1] == 58 && (file[2] == 92 || file[2] == 47);
  }
  static IntPtr Output(int which) {
    IntPtr output = Descriptor(which);
    if (output != IntPtr.Zero && output != (IntPtr)(-1)) return output;
    output = CreateFileW("NUL", 0x40000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
    SetHandleInformation(output, 1, 1);
    return output;
  }
  static bool Is(FileInfo info, string selected) {
    ulong index = ((ulong)info.indexHigh << 32) | info.indexLow;
    return index != 0 && info.volume.ToString("x") + ":" + index.ToString("x") == selected;
  }
  /* The volume name fixes the root. Open each component as itself, from the root down;
     a reparse point cannot redirect the next open. Read sharing excludes write and delete. A folder
     shares writing too, else nobody could rename a file into it, as programs save; not delete, so it stays.
     Returns the name for the shell, which leads to the held file. */
  static string HoldScript(string file, string selected, List<IntPtr> pins) {
    char slash = (char)92;
    file = file.Replace((char)47, slash);
    if (file.Length < 4 || file[1] != 58 || file[2] != slash) Leave("failed 5");
    IntPtr root = CreateFileW(file.Substring(0, 3), 0x80, 7, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero);
    if (root == (IntPtr)(-1)) Leave("failed " + Marshal.GetLastWin32Error());
    pins.Add(root);
    StringBuilder volume = new StringBuilder(512);
    uint size = GetFinalPathNameByHandleW(root, volume, volume.Capacity, 0x2);
    if (size == 0 || size >= volume.Capacity) Leave("failed 5");
    string device = volume.ToString().TrimEnd(slash);
    string prefix = slash + "Device" + slash;
    if (!device.StartsWith(prefix, StringComparison.OrdinalIgnoreCase) || device.Length == prefix.Length || device.IndexOf(slash, prefix.Length) >= 0) Leave("failed 5");
    string held = new string(slash, 2) + "?" + slash + "GLOBALROOT" + device;
    string[] parts = file.Substring(3).Split(slash);
    for (int n = 0; n < parts.Length; n++) {
      string part = parts[n];
      if (part.Length == 0 || part.EndsWith(".") || part.EndsWith(" ") || part.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0) Leave("failed 5");
      bool leaf = n == parts.Length - 1;
      held += slash + part;
      IntPtr handle = CreateFileW(held, leaf ? 0x80000000u : 0x81u /* FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES */, leaf ? 1 : 3, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
      if (handle == (IntPtr)(-1)) Leave("failed " + Marshal.GetLastWin32Error());
      FileInfo info;
      if (!GetFileInformationByHandle(handle, out info)) Leave("failed " + Marshal.GetLastWin32Error());
      if ((info.attributes & 0x410) != (leaf ? 0u : 0x10u)) Leave("failed 5");
      if (leaf && !Is(info, selected)) Leave("failed 5");
      pins.Add(handle);
    }
    FileInfo named;
    IntPtr again = CreateFileW(file, 0x80, 7, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
    if (again == (IntPtr)(-1)) Leave("failed " + Marshal.GetLastWin32Error());
    if (!GetFileInformationByHandle(again, out named) || !Is(named, selected)) Leave("failed 5");
    CloseHandle(again);
    return file;
  }
  /* For the PowerShell that built it: holds the file as a script, and each folder above it, then compares it with
     what was built, before anybody runs it. Says which file it holds, and its sum. */
  public static void Keep(string file, byte[] made) {
    IntPtr handle = CreateFileW(file, 0x80, 7, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero);
    if (handle == (IntPtr)(-1)) Leave("failed " + Marshal.GetLastWin32Error());
    FileInfo info;
    if (!GetFileInformationByHandle(handle, out info)) Leave("failed " + Marshal.GetLastWin32Error());
    CloseHandle(handle);
    string selected = info.volume.ToString("x") + ":" + (((ulong)info.indexHigh << 32) | info.indexLow).ToString("x");
    HoldScript(file, selected, new List<IntPtr>());
    byte[] held = File.ReadAllBytes(file);
    if (held.Length != made.Length) Leave("failed 5");
    for (int n = 0; n < held.Length; n++) if (held[n] != made[n]) Leave("failed 5");
    byte[] sum = System.Security.Cryptography.SHA256.Create().ComputeHash(made);
    if (!Say("held " + selected + " " + BitConverter.ToString(sum).Replace("-", ""))) Leave("lost");
  }
  /* Until the caller lets go, or is gone: descriptor 6 ends then. */
  public static void Stay() {
    using (FileStream caller = new FileStream(new Microsoft.Win32.SafeHandles.SafeFileHandle(Descriptor(6), true), FileAccess.Read)) caller.ReadByte();
  }
  /* Built ahead as a program of its own: without words it holds as Run does. With "pin", its file and the volume
     selection, it holds its own file and each folder above it as it holds a script, says so, and stays until its input ends. */
  public static void Main(string[] args) {
    if (args.Length == 0) { Run(); return; }
    if (args.Length != 3 || args[0] != "pin") Leave("unheld");
    List<IntPtr> own = new List<IntPtr>();
    HoldScript(args[1], args[2], own);
    if (!Say("pinned")) Leave("lost");
    Stream control = Console.OpenStandardInput();
    while (control.ReadByte() >= 0) { }
  }
  public static void Run() {
    Stream control = Console.OpenStandardInput();
    /* The program is in this console too: what it sends to all that are in it does not end its holder. */
    Console.CancelKeyPress += delegate(object sender, ConsoleCancelEventArgs sent) { sent.Cancel = true; };
    /* In blocks: a call of the system for each byte took longer than the start. What follows the order at once is the word to end it. */
    StringBuilder text = new StringBuilder();
    byte[] block = new byte[65536];
    bool asked = false;
    for (int size = 1, end = -1; end < 0 && size > 0; ) {
      size = control.Read(block, 0, block.Length);
      end = Array.IndexOf(block, (byte)10, 0, size);
      asked = end >= 0 && size > end + 1;
      text.Append(Encoding.ASCII.GetString(block, 0, end < 0 ? size : end));
    }
    string[] said = text.ToString().Split((char)32);
    for (int n = 0; n < said.Length; n++) said[n] = Encoding.UTF8.GetString(Convert.FromBase64String(said[n]));
    if (said.Length != 10 || !Full(said[0]) || !(said[7] == "" || Full(said[7])) || asked) Leave("unheld");
    bool free = said[5] == "free" || said[5] == "watched", detached = said[6] == "detached";
    bool batch = said[7] != "", server = said[5] == "server";
    int flags = (batch ? 4 : 0) | 0x400 | (detached ? 0x208 : 0);
    Startup startup = new Startup();
    startup.size = Marshal.SizeOf(typeof(Startup));
    IntPtr job = IntPtr.Zero;
    if (free && !batch) startup.size -= IntPtr.Size;
    else {
      job = CreateJobObjectW(IntPtr.Zero, null);
      if (job == IntPtr.Zero || !Limit(job, (byte)(free || said[5] == "alone" || server ? 0x30 : 0x20))) Leave("unheld");
      startup.attributes = Inside(job);
      if (startup.attributes == IntPtr.Zero) Leave("unheld");
      flags |= 0x80000;
    }
    IntPtr input, unused;
    if (said[4] == "given") input = Descriptor(6);
    else if (said[4] == "pipe") CreatePipe(out input, out unused, IntPtr.Zero, 0);
    else input = CreateFileW("NUL", 0x80000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
    SetHandleInformation(input, 1, 1);
    SetHandleInformation(GetStdHandle(-10), 1, 0);
    if (!SetHandleInformation(Descriptor(5), 1, 0)) Leave("unheld");
    startup.flags = 0x100;
    startup.input = input; startup.output = Output(3); startup.error = Output(4);
    Started started;
    /* Said before the start: without this word there was none. */
    if (!Say("starting")) Leave("unheld");
    DateTime since = DateTime.UtcNow;
    List<IntPtr> pins = new List<IntPtr>();
    string line = said[1];
    if (batch) {
      string script = HoldScript(said[7], said[9], pins);
      string quote = ((char)34).ToString();
      line += quote + script.Replace("%", "%%cd:~,%") + quote + said[8];
    }
    if (!CreateProcessW(said[0], new StringBuilder(line), IntPtr.Zero, IntPtr.Zero, true, flags, Marshal.StringToHGlobalUni(said[3]), said[2], ref startup, out started))
      Leave("failed " + Marshal.GetLastWin32Error());
    if (batch) {
      /* Non-inheritable copies in the suspended shell survive holder loss without leaking to descendants.
         Until it is running, even a free shell belongs to a kill-on-close job. */
      foreach (IntPtr pin in pins) {
        IntPtr copy;
        if (!DuplicateHandle(GetCurrentProcess(), pin, started.process, out copy, 0, false, 2)) Leave("failed " + Marshal.GetLastWin32Error());
        CloseHandle(pin);
      }
      if (ResumeThread(started.thread) == UInt32.MaxValue) Leave("failed " + Marshal.GetLastWin32Error());
      if (free && !Limit(job, 0x10)) Leave("lost");
    }
    if (detached) AllowSetForegroundWindow(started.a);
    Say("started " + started.a);
    CloseHandle(input); CloseHandle(startup.output); CloseHandle(startup.error);
    if (said[5] == "free") Leave("released");
    System.Threading.Thread word = null;
    if (server) {
      word = new System.Threading.Thread(delegate() { control.ReadByte(); TerminateProcess(started.process, 1); });
      word.IsBackground = true;
      word.Start();
    }
    uint code;
    WaitForSingleObject(started.process, -1);
    if (!GetExitCodeProcess(started.process, out code)) Leave("lost");
    Say("exit " + code);
    if (server) { EndUnstarted(started.a, since); word.Join(); }
    else control.ReadByte();
    Leave(free || Limit(job, 0) ? "released" : "kept");
  }
}`;

// Only the system's own modules: a folder of the caller's PSModulePath must not take the place of Add-Type.
const LEADER_PS = `$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; $env:PSModulePath = $PSHOME + '\\Modules'; `
  + `Add-Type -TypeDefinition '${LEADER_CS.replace(/\s*\n\s*/g, " ")}'; [RagonLeader]::Run()`;

/** With the program's process id, or the shell's before a script. */
const STARTED = /^started(?: (\d+))?$/;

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
  if (!STARTED.test(second)) return lost("maybe", MAY_HAVE_RUN);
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

/** How a holder is started. Its own folder and environment are the system's: it must load nothing that the caller's name. */
function holding(): SpawnOptions {
  const root = systemRoot();
  const system = `${root}\\System32`;
  return { shell: false, windowsHide: true, cwd: system, env: { SystemRoot: root, PATH: system, TMP: process.env.TMP } };
}

const POWERSHELL = ["-NoProfile", "-NonInteractive", "-InputFormat", "None", "-Command"];

/** The holder as PowerShell compiles it for each program. */
function holder(): [file: string, args: string[], options: SpawnOptions] {
  return [systemProgram("WindowsPowerShell\\v1.0\\powershell.exe"), [...POWERSHELL, LEADER_PS], holding()];
}

/**
 * The holder built ahead (ragon-tracker#4181). PowerShell takes about a second to start and Add-Type most of another,
 * so each program took two seconds before it ran. The system's PowerShell builds the same holder once for this process,
 * as a program of its own in a new folder that only this user has rights in. Nothing in there is run before that PowerShell
 * holds the file and each folder above it, as a script's, and has compared it with what it built. Then the program itself
 * takes over the hold, for as long as this process runs, and only then PowerShell lets go. Until then, after a build that
 * failed, and where Windows does not start it, PowerShell holds as before.
 */
let built: string | null = null;
/** How long a build may take before it is ended. */
const BUILD_MS = 30_000;
let building = false;
/** Settles once the holder is built and held, or is not to be had; null before the first call and after that. */
let waiting: Promise<void> | null = null;

/**
 * What a call that can wait does so for: the holder that an earlier call has begun to build, which takes less time than
 * a PowerShell of its own. Null where there is nothing to wait for. The caller's own time limit goes on meanwhile.
 */
export function holderBuilding(): Promise<void> | null {
  return waiting;
}

function buildHolder(): void {
  building = true;
  let done = (): void => undefined;
  waiting = new Promise((resolve) => {
    done = () => {
      clearTimeout(late);
      waiting = null;
      resolve();
    };
    // A build that hangs holds up no call for longer than PowerShell's own start may.
    const late = setTimeout(done, HOLDER_MS);
    late.unref();
  });
  let folder = "";
  let builder: ChildProcess | null = null;
  let pin: ChildProcess | null = null;
  let hung: NodeJS.Timeout | undefined;
  const fail = (): void => {
    built = null;
    clearTimeout(hung);
    done();
    builder?.kill();
    pin?.kill();
    try { if (folder) fs.rmSync(folder, { recursive: true, force: true }); } catch { /* Still held: once its holder has ended, or by a later process. */ }
  };
  try {
    const temp = fs.realpathSync.native(os.tmpdir());
    folder = path.join(temp, `ragon-holder-${randomUUID()}`);
    const file = path.join(folder, "ragon-holder.exe");
    const how = holding();
    builder = spawn(systemProgram("WindowsPowerShell\\v1.0\\powershell.exe"), [...POWERSHELL, buildScript(temp, folder, file)],
      { ...how, stdio: ["pipe", "ignore", "ignore", "ignore", "ignore", "pipe", "pipe"] });
    const [, , , , , words, stay] = builder.stdio as unknown as (Readable & Writable)[];
    stay.on("error", () => undefined);
    hung = setTimeout(fail, BUILD_MS);
    hung.unref();
    let [said, ready] = ["", false];
    builder.on("error", fail);
    words.on("data", (chunk) => {
      said += String(chunk);
      const held = /^held ([0-9a-f]+:[0-9a-f]+) ([0-9A-F]{64})\n$/.exec(said);
      if (!held || ready) return;
      // Held by now, and not run yet: what is read here is what runs.
      try {
        if (scriptIdentity(file) !== held[1] || createHash("sha256").update(fs.readFileSync(file)).digest("hex").toUpperCase() !== held[2]) return fail();
        ready = true;
        pin = pinHolder(file, held[1], how, () => {
          clearTimeout(hung);
          built = file;
          done();
          stay.end();
        }, fail);
      } catch {
        fail();
      }
    }).on("error", () => undefined);
    builder.on("close", () => { if (built !== file) fail(); });
    // The source comes on the input, as one line without its end: no holder takes it for an order.
    builder.stdin!.on("error", () => undefined).end(LEADER_CS.replace(/\s*\n\s*/g, " ").trim());
    unrefAll(builder);
  } catch {
    fail();
  }
}

/**
 * What PowerShell does to build the holder. The folder is made with its rights, which are this user's and the system's alone,
 * and a file in it that stays open keeps it and each folder above it where they are; then it is looked at again, as another
 * could have been there first. The compiler's own files go in there too. The code that holds the result is loaded from
 * the bytes read there, never from the file. Last, what an earlier process left: a folder counts as one only with
 * these rights, this owner and nothing in it but a holder, and one that is still in use cannot be removed.
 */
function buildScript(temp: string, folder: string, file: string): string {
  const quoted = (text: string) => `'${text.replaceAll("'", "''")}'`;
  return `$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; $env:PSModulePath = $PSHOME + '\\Modules'; `
    + `$source = (New-Object IO.StreamReader([Console]::OpenStandardInput())).ReadToEnd(); `
    + `$sid = [Security.Principal.SecurityIdentifier]; $me = [Security.Principal.WindowsIdentity]::GetCurrent().User; $all = $me, (New-Object $sid 'S-1-5-18'); `
    + `function Own($folder) { $is = [IO.Directory]::GetAccessControl($folder); `
    + `$is.GetOwner($sid) -eq $me -and $is.AreAccessRulesProtected -and -not @($is.GetAccessRules($true, $true, $sid) | Where-Object { $all -notcontains $_.IdentityReference }) }; `
    + `$rights = New-Object Security.AccessControl.DirectorySecurity; $rights.SetOwner($me); $rights.SetAccessRuleProtection($true, $false); `
    + `foreach ($who in $all) { $rights.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($who, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))) }; `
    + `$folder = ${quoted(folder)}; $file = ${quoted(file)}; [void][IO.Directory]::CreateDirectory($folder, $rights); `
    + `$stay = New-Object IO.FileStream(($folder + '\\building'), [IO.FileMode]::CreateNew, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose); `
    + `if (-not (Own $folder) -or [IO.Directory]::GetFileSystemEntries($folder).Length -ne 1) { exit 1 }; `
    + `$env:TMP = $folder; $env:TEMP = $folder; Add-Type -TypeDefinition $source -OutputAssembly $file -OutputType ConsoleApplication; `
    + `$made = [IO.File]::ReadAllBytes($file); $holder = [Reflection.Assembly]::Load($made).GetExportedTypes()[0]; $holder::Keep($file, $made); `
    + `foreach ($old in [IO.Directory]::GetDirectories(${quoted(temp)}, 'ragon-holder-*')) { try { $one = $old + '\\ragon-holder.exe'; `
    + `if (([IO.File]::GetAttributes($old) -band 1024) -eq 0 -and (Own $old)) { $in = [IO.Directory]::GetFileSystemEntries($old); `
    + `if ($in.Length -eq 1 -and $in[0] -eq $one) { [IO.File]::Delete($one); [IO.Directory]::Delete($old) } } } catch { } }; `
    + `$holder::Stay()`;
}

/** The holder takes over the hold on its own file; `done` once it has it. */
function pinHolder(file: string, identity: string, how: SpawnOptions, done: () => void, fail: () => void): ChildProcess {
  const pin = spawn(file, ["pin", file, identity], { ...how, stdio: ["pipe", "ignore", "ignore", "ignore", "ignore", "pipe"] });
  pin.on("error", fail);
  if (pin.pid === undefined) return pin;
  let said = "";
  (pin.stdio as unknown as Readable[])[5].on("data", (chunk) => {
    said += String(chunk);
    if (said === "pinned\n") done();
  }).on("error", () => undefined);
  pin.on("exit", fail);
  pin.stdin!.on("error", () => undefined);
  unrefAll(pin);
  return pin;
}

function unrefAll(child: ChildProcess): void {
  child.unref();
  for (const stream of child.stdio) (stream as { unref?(): void } | null)?.unref?.();
}

/** Starts a holder: the one built ahead where Windows starts it, PowerShell's otherwise. */
function startHolder(stdio: StdioOptions): ChildProcess {
  if (!building) buildHolder();
  const file = built;
  if (file) {
    // A holder takes a twentieth of a second to start, as long as the most of git's commands: the next waits, started.
    const shape = Array.isArray(stdio) && stdio.every((one) => one === "pipe" || one === "ignore") ? stdio.join(" ") : null;
    const ready = shape === null ? undefined : spares.get(shape);
    if (shape !== null) spares.delete(shape);
    const child = ready && !ready.killed && ready.exitCode === null && ready.signalCode === null ? refAll(ready) : startBuilt(file, stdio);
    if (child) {
      const next = shape === null ? null : startBuilt(file, stdio);
      if (next && shape !== null) {
        spares.set(shape, next);
        // One that ends unused is not used.
        next.on("exit", () => { if (spares.get(shape) === next) spares.delete(shape); });
        next.stdin!.on("error", () => undefined);
        unrefAll(next);
      }
      return child;
    }
  }
  const [program, words, how] = holder();
  return spawn(program, words, { ...how, stdio });
}

/** Holders started for the next call, one for each way their outputs go: each waits for its order, and ends with this process. */
const spares = new Map<string, ChildProcess>();

function startBuilt(file: string, stdio: StdioOptions): ChildProcess | null {
  try {
    const child = spawn(file, [], { ...holding(), stdio });
    if (child.pid !== undefined) return child;
    child.on("error", () => undefined);
  } catch { /* As where it is not started: PowerShell holds. */ }
  return null;
}

function refAll(child: ChildProcess): ChildProcess {
  child.ref();
  for (const stream of child.stdio) (stream as { ref?(): void } | null)?.ref?.();
  return child;
}

/** The selected volume and file index, or null for a missing or indirect selection. The holder checks them under its locks. */
function scriptIdentity(file: string): string | null {
  try {
    const leaf = fs.lstatSync(file, { bigint: true });
    if (!leaf.isFile() || !leaf.ino) return null;
    for (let folder = path.dirname(file); ; ) {
      if (!fs.lstatSync(folder).isDirectory()) return null;
      const parent = path.dirname(folder);
      if (parent === folder) return `${leaf.dev.toString(16)}:${leaf.ino.toString(16)}`;
      folder = parent;
    }
  } catch {
    return null;
  }
}

/**
 * The command line of a program: its words as Windows programs read them back. cmd.exe reads its own by other rules:
 * after `/s /c` it takes off the quotes around the rest and runs that, so a command is handed over as it is, as Node's
 * `shell` does. Other words that cmd.exe would read otherwise than they were given are refused.
 */
export function commandLine(named: string, file: string, args: readonly string[]): string {
  const quoted = [file, ...args].map(quoteArgument);
  if (!/^cmd\.exe$/i.test(path.win32.basename(named))) return quoted.join(" ");
  const command = args.length - 1;
  const flags = args.slice(0, command).map((flag) => flag.toLowerCase());
  if (flags.at(-1) === "/c" && flags.includes("/s") && flags.every((flag) => /^\/[a-z]$/.test(flag))) {
    return `${[file, ...args.slice(0, command)].map(quoteArgument).join(" ")} "${args[command]}"`;
  }
  if (quoted.slice(1).some((word, at) => word !== args[at] || /[&|<>^%!()]/.test(word))) {
    throw Object.assign(new TypeError("cmd.exe would read these words otherwise than they were given"), { code: "ERR_INVALID_ARG_VALUE" });
  }
  return quoted.join(" ");
}

/** What the holder is told to start; null where there is no such program or folder. */
function order(file: string, args: readonly string[], options: LedOptions): string | null {
  const { cwd = process.cwd(), env = process.env } = options;
  const block = windowsEnvironment(env);
  const named = findProgram(options.shell ? unquoteForCmd(file) : file, (block.get("PATH") ?? "").replace(/^[^=]*=/, ""));
  if (named === null || (options.shell && !isBatch(named)) || !fs.statSync(cwd, { throwIfNoEntry: false })?.isDirectory()) return null;
  // The system would find a shell for a script by itself, and hand it the arguments unquoted.
  const script = isBatch(named) ? named : "";
  // The held walk uses extended paths, but cmd.exe must open the ordinary name it is given.
  // MAX_PATH includes the terminating NUL.
  if (script.length >= 260) throw notStarted(script, "ENAMETOOLONG");
  const identity = script ? scriptIdentity(script) : "";
  if (identity === null) return null;
  const program = script ? systemProgram("cmd.exe") : named;
  const words = options.shell || !script ? args : args.map(quoteForCmd);
  // The holder inserts its own pinned script name between these two pieces of the shell command. `/e:on`: the words
  // `quoteForCmd` wrote are read with command extensions on only, and a computer may have them off (ragon-tracker#4174).
  const line = script ? `${quoteArgument(program)} /d /e:on /v:off /s /c "` : commandLine(named, file, args);
  const tail = script ? (words.length ? " " + words.join(" ") : "") + '"' : "";
  const environment = `${[...block.keys()].sort().map((name) => block.get(name)).join("\0")}\0`;
  if ([line, tail, script, cwd, ...block.values()].some((text) => text.includes("\0"))) {
    throw Object.assign(new TypeError("a command, its folder or its environment holds a null byte"), { code: "ERR_INVALID_ARG_VALUE" });
  }
  const said = [program, line, path.resolve(cwd), environment, options.stdin, options.hold ?? "tree", options.detached ? "detached" : "hidden", script, tail, identity];
  return `${said.map((word) => Buffer.from(word).toString("base64")).join(" ")}\n`;
}

function leadJob(file: string, args: readonly string[], options: LedOptions): Led | null {
  const told = order(file, args, options);
  if (told === null) return null;
  const outputs: StdioOptions = options.outputs === "inherit" ? [1, 2] : options.outputs === "ignore" ? ["ignore", "ignore"] : ["pipe", "pipe"];
  const child = startHolder(["pipe", "ignore", "ignore", ...outputs, "pipe", ...(options.stdin === "given" ? ["pipe" as const] : [])]);
  const control = child.stdin!;
  control.on("error", () => undefined);
  const stdio = child.stdio as unknown as (Readable & Writable)[];
  let said = "";
  stdio[5].on("data", (chunk) => {
    said += String(chunk);
    options.heard?.(said);
  })
    // What it could not hand over is no silence.
    .on("error", () => { said += "?"; });
  control.write(told);
  return {
    child,
    stdout: stdio[3],
    stderr: stdio[4],
    input: stdio[6],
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

/** The error of a program that did not start: as Node gives it, or with what Windows did not allow. */
function notStarted(file: string, code: string): NodeJS.ErrnoException {
  if (code === "ERR_NOT_HELD") return Object.assign(new Error(NOT_HELD), { code, path: file });
  if (code === "ENAMETOOLONG") {
    return Object.assign(new Error("The Windows batch launcher path is too long. Use a shorter path."), { code, path: file });
  }
  return Object.assign(new Error(`spawn ${file} ${code}`), { code, syscall: `spawn ${file}`, path: file });
}

export interface StartOptions {
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  /** "ignore" and "inherit" are for all three. */
  stdio?: "ignore" | "inherit" | ["pipe" | "ignore", "pipe", "pipe"];
  detached?: boolean;
  /** The file and the arguments are quoted for cmd.exe already (`quoteForCmd`). */
  shell?: boolean | string;
  /** What ends with it on Windows; "alone" by default, and "tree" for a script, whose shell ends alone otherwise. */
  hold?: Hold;
  /**
   * Windows, with "tree": what the program left running ends with it, before its end is told. For a server whose
   * script's shell may end alone: another start would put a second server beside the first (ragon-tracker#4163).
   */
  endsRest?: boolean;
}

/** A program the holder started, for those who know Node's `ChildProcess`: its process id is told later, with `spawn`. */
class HeldProgram extends EventEmitter {
  stdin: Writable | null = null;
  stdout: Readable | null = null;
  stderr: Readable | null = null;
  pid: number | undefined;
  exitCode: number | null = null;
  signalCode: NodeJS.Signals | null = null;
  killed = false;
  private led: Led | null = null;
  private readonly server: boolean;
  private late: NodeJS.Timeout | undefined;
  /** The program has ended at the caller's word; its holder may still be there. */
  private stopped = false;
  private shut = false;
  /** Its exit code while the rest of what it started ends. */
  private ending: number | null = null;
  private readonly endsRest: boolean;

  constructor(private readonly file: string, args: readonly string[], options: StartOptions) {
    super();
    let code = "ENOENT";
    const [stdin, outputs] = Array.isArray(options.stdio) ? [options.stdio[0], undefined] : options.stdio ? ["ignore", options.stdio] as const : ["pipe", undefined];
    const hold = options.hold ?? (options.shell || isBatch(file) ? "tree" : "alone");
    this.server = hold === "server";
    this.endsRest = options.endsRest === true && hold === "tree";
    try {
      this.led = leadJob(file, args, {
        shell: Boolean(options.shell), cwd: options.cwd, env: options.env, detached: options.detached,
        stdin: stdin === "pipe" ? "given" : "ignore", outputs, hold, heard: (said) => this.heard(said),
      });
    } catch (error) {
      const failure = (error as NodeJS.ErrnoException).code;
      if (failure === "ERR_INVALID_ARG_VALUE") throw error;
      code = failure === "ENAMETOOLONG" ? failure : "ERR_NOT_HELD";
    }
    if (this.led) {
      const { child } = this.led;
      [this.stdin, this.stdout, this.stderr] = [this.led.input ?? null, this.led.stdout ?? null, this.led.stderr ?? null];
      child.once("error", () => { if (child.pid === undefined) this.refused("ERR_NOT_HELD"); });
      child.once("exit", () => {
        clearTimeout(this.late);
        if (this.ending !== null) this.end(this.ending, null);
        if (this.server && this.killed) this.settled();
      });
      child.once("close", () => { if (child.pid !== undefined) this.closed(); });
      return;
    }
    if (!outputs) [this.stdout, this.stderr] = [new PassThrough().end(), new PassThrough().end()];
    if (stdin === "pipe") this.stdin = new PassThrough();
    setImmediate(() => this.refused(code));
  }

  /** It did not start. As with Node, it is closed after that: whoever waits for its end hears of it. */
  private refused(code: string): void {
    this.exitCode = -1;
    this.emit("error", notStarted(this.file, code));
    this.emit("close", this.exitCode, null);
  }

  private heard(said: string): void {
    const [, second, third] = said.split("\n").slice(0, -1);
    const started = STARTED.exec(second ?? "");
    if (!started) return;
    if (this.pid === undefined && started[1]) {
      this.pid = Number(started[1]);
      this.emit("spawn");
    }
    const code = /^exit (\d+)$/.exec(third ?? "");
    if (!code || this.over || this.ending !== null) return;
    if (this.endsRest) {
      // The job goes with the holder, and all that is in it: this program's own children and nothing else.
      this.ending = Number(code[1]);
      return this.led!.end();
    }
    // Its end is told with its holder's, or once that takes too long.
    if (this.server && this.killed) return void (this.stopped = true);
    // What it left running stays, as after a program that Node started.
    this.led!.release();
    this.end(Number(code[1]), null);
  }

  private get over(): boolean {
    return this.exitCode !== null || this.signalCode !== null;
  }

  private end(code: number | null, signal: NodeJS.Signals | null): void {
    [this.exitCode, this.signalCode] = [code, signal];
    this.emit("exit", code, signal);
  }

  /**
   * The end of a "server" that was ended at the caller's word. What it left running may hold its outputs for as long as
   * it likes, and may go on writing: that is read, but not waited for.
   */
  private settled(): void {
    unrefAll(this.led!.child);
    this.closed();
  }

  /** The holder is gone, and so is what it held. */
  private closed(): void {
    if (this.shut) return;
    this.shut = true;
    if (!this.over) {
      const { failed, lost } = this.led!.outcome(null, null);
      if (!this.killed && (failed || lost?.ran === "no")) return this.refused(failed ?? "ERR_NOT_HELD");
      this.end(null, "SIGKILL");
    }
    this.emit("close", this.exitCode, this.signalCode);
  }

  /** Ends what is held (`Hold`), at once, whatever the signal, as on Windows. */
  kill(): boolean {
    if (!this.led || this.over) return false;
    if (!this.server) this.led.end();
    else if (!this.killed) {
      this.led.release();
      this.late = setTimeout(() => (this.stopped ? this.settled() : this.led!.end()), STOP_MS);
    }
    this.killed = true;
    return true;
  }

  unref(): void {
    this.led?.child.unref();
    for (const stream of this.led?.child.stdio ?? []) (stream as { unref?(): void } | null)?.unref?.();
  }
}

/**
 * Node's `spawn` for every program of ours. On Windows the holder starts it: exactly the file named in full, or for
 * a bare name the one found on PATH, or nothing, and then `error` says ENOENT. A script goes through cmd.exe.
 */
export function startProgram(file: string, args: readonly string[], options: StartOptions = {}): ChildProcess {
  const { hold: _, endsRest: __, ...node } = options;
  if (process.platform !== "win32") return spawn(file, args, node as SpawnOptions);
  return new HeldProgram(file, args, options) as unknown as ChildProcess;
}

/** The time the holder may take before a program it was told to start runs: its first start on a computer is slow. */
export const HOLDER_MS = 10_000;

/**
 * What `file` prints, waited for, without an input; started as by `startProgram`.
 * @throws the error of Node's `execFileSync`, with `stdout`, where the program does not start or fails
 */
export function readProgram(file: string, args: readonly string[], options: { timeout: number }): string {
  const { timeout } = options;
  const windows = process.platform === "win32";
  let run: ReturnType<typeof spawnSync>;
  let outcome: Outcome;
  if (windows) {
    const input = order(file, args, { shell: false, stdin: "ignore" });
    if (input === null) throw notStarted(file, "ENOENT");
    const told = { input, timeout: timeout + HOLDER_MS, killSignal: "SIGKILL", stdio: ["pipe", "ignore", "ignore", "pipe", "pipe", "pipe"] } as object;
    if (!building) buildHolder();
    const ready = built ? spawnSync(built, [], { ...holding(), ...told }) : null;
    const [program, words, how] = holder();
    run = ready && !(ready.error && !ready.pid) ? ready : spawnSync(program, words, { ...how, ...told });
    if (run.error && !run.pid) throw notStarted(file, "ERR_NOT_HELD");
    outcome = windowsOutcome(String(run.output?.[5] ?? ""));
  } else {
    run = spawnSync(file, args, { timeout, stdio: ["ignore", "pipe", "ignore"] });
    outcome = { code: run.status, signal: run.signal };
  }
  const stdout = String(run.output?.[windows ? 3 : 1] ?? "");
  if (run.error) throw Object.assign(run.error, { stdout });
  if (outcome.failed || outcome.lost?.ran === "no") throw notStarted(file, outcome.failed ?? "ERR_NOT_HELD");
  if (outcome.lost) throw Object.assign(new Error(outcome.lost.why), { stdout });
  if (outcome.code !== 0) throw Object.assign(new Error(`Command failed: ${[file, ...args].join(" ")}`), { status: outcome.code, signal: outcome.signal, stdout });
  return stdout;
}
