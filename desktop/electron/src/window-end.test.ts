// What is left of the app server's programs on Windows once its window has ended (ragon-tracker#6913).

import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { systemProgram } from "../../shared/programs";
import { AppServer } from "./server";

/**
 * A `ragon.exe` whose `app-server` leaves three programs running, as a chat's command does with a server or an editor:
 * one plain, one that asks to leave the job at its start, and one that has the server's own outputs open. It writes
 * their process ids down. With RAGON_TEST_BUSY it has first made one program that it never lets run, as its end in the
 * middle of a start leaves one, and then starts programs without a pause from four threads, so that its end does find
 * some half made. The plain one then does the same: it makes one that only it could let run, starts programs all the
 * time, and notes each that another ended. What stays ends by itself after four minutes, whatever becomes of the test.
 */
const RAGON_CS = `
using System; using System.IO; using System.Runtime.InteropServices; using System.Text; using System.Threading;
public static class FakeRagon {
  [StructLayout(LayoutKind.Sequential)] struct Startup { public int size; public IntPtr a, b, c; public int d, e, f, g, h, i, j, flags; public short k, l; public IntPtr m, input, output, error; }
  [StructLayout(LayoutKind.Sequential)] struct Started { public IntPtr process, thread; public int id, threadId; }
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcessW(string file, StringBuilder line, IntPtr a, IntPtr b, bool inherit, int flags, IntPtr env, string folder, ref Startup startup, out Started started);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
  [DllImport("kernel32.dll")] static extern int WaitForSingleObject(IntPtr handle, int time);
  [DllImport("kernel32.dll")] static extern bool GetExitCodeProcess(IntPtr process, out int code);
  static readonly string Own = System.Reflection.Assembly.GetExecutingAssembly().Location;
  static int Start(string word, bool inherit, int flags, bool wait) {
    Startup startup = new Startup(); startup.size = Marshal.SizeOf(typeof(Startup));
    Started started;
    if (!CreateProcessW(Own, new StringBuilder("ragon " + word), IntPtr.Zero, IntPtr.Zero, inherit, flags | 0x08000000, IntPtr.Zero, null, ref startup, out started)) return -Marshal.GetLastWin32Error();
    int code = 0;
    if (wait) { WaitForSingleObject(started.process, -1); GetExitCodeProcess(started.process, out code); }
    CloseHandle(started.process); CloseHandle(started.thread);
    return wait ? code : started.id;
  }
  public static void Main(string[] args) {
    string file = Environment.GetEnvironmentVariable("RAGON_TEST_STARTED");
    if (args.Length == 1) {
      if (args[0] == "stay") Thread.Sleep(240000);
      if (args[0] == "work") File.WriteAllText(file + ".made", "" + Start("held", false, 4, false));
      if (args[0] == "work") for (DateTime end = DateTime.UtcNow.AddMinutes(4); DateTime.UtcNow < end; ) if (Start("quick", false, 0, true) != 0) File.AppendAllText(file + ".ended", "x");
      return;
    }
    bool busy = Environment.GetEnvironmentVariable("RAGON_TEST_BUSY") != null;
    File.WriteAllText(file + ".tmp", Start(busy ? "work" : "stay", false, 0, false) + " " + Start("stay", false, 0x01000000, false) + " " + (busy ? Start("quick", false, 4, false) : Start("stay", true, 0, false)));
    while (busy && !File.Exists(file + ".made")) Thread.Sleep(5);
    File.Move(file + ".tmp", file);
    for (int n = 0; busy && n < 4; n++) new Thread(delegate() { while (true) Start("quick", false, 0, false); }).Start();
    Thread.Sleep(240000);
  }
}`;

const powershell = (command: string) =>
  execFileSync(systemProgram("WindowsPowerShell\\v1.0\\powershell.exe"), ["-NoProfile", "-NonInteractive", "-Command", `$ErrorActionPreference = 'Stop'; ${command}`], { encoding: "utf8" });
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
/** How long a window's end may take: more than the holder's own limit, and far less than what it left running stays. */
const END_MS = 15_000;
const ended = (server: AppServer) => Promise.race([server.stop().then(() => "ended"), pause(END_MS).then(() => "still waiting")]);

describe.runIf(process.platform === "win32")("the end of a window on Windows (bug #6913)", () => {
  let dir = "";
  let ragon = "";
  /**
   * The programs of this test that exist, found by a name that no other has: of one that was never let run Windows tells
   * no path. Such a one has used no processor time.
   */
  const alive = () => {
    const found = powershell(`ConvertTo-Json -Compress @(Get-CimInstance Win32_Process -Filter "Name = '${path.basename(ragon)}'" | ForEach-Object { @{ pid = $_.ProcessId; word = ($_.CommandLine -split ' ')[-1]; ran = ($_.KernelModeTime + $_.UserModeTime) -gt 0 } })`);
    return JSON.parse(found.trim() || "[]") as { pid: number; word: string; ran: boolean }[];
  };
  const server = () => new AppServer(null, { deliver: () => undefined, busyChanged: () => undefined });
  /** What the server left running, once it runs. */
  const left = async (file: string) => {
    for (let i = 0; i < 1500 && !fs.existsSync(file); i++) await pause(20);
    return fs.readFileSync(file, "utf8").split(" ").map(Number);
  };
  beforeEach(() => {
    dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-window-end-")));
    ragon = path.join(dir, `ragon-${randomUUID()}.exe`);
    fs.writeFileSync(path.join(dir, "ragon.cs"), RAGON_CS);
    powershell(`Add-Type -TypeDefinition ([IO.File]::ReadAllText('${path.join(dir, "ragon.cs")}')) -OutputAssembly '${ragon}' -OutputType ConsoleApplication`);
    vi.stubEnv("RAGON_BIN", ragon);
    vi.stubEnv("CODEX_HOME", path.join(dir, "home"));
  }, 60_000);
  afterEach(async () => {
    vi.unstubAllEnvs();
    // Only this test's own programs have this name. One that was never let run would stay for ever.
    for (let look = 0, rest = alive(); rest.length && look < 20; look++, rest = alive()) {
      for (const { pid } of rest) try { process.kill(pid, "SIGKILL"); } catch { /* Ended. */ }
      await pause(250);
    }
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  }, 60_000);

  it("leaves no program that was never let run, and every one that was", async () => {
    vi.stubEnv("RAGON_TEST_BUSY", "1");
    const stay: number[] = [];
    const half: number[] = [];
    const files: string[] = [];
    const took: number[] = [];
    for (let round = 0; round < 12; round++) {
      const file = path.join(dir, `started-${round}`);
      files.push(file);
      vi.stubEnv("RAGON_TEST_STARTED", file);
      const one = server();
      try {
        one.start();
        const [plain, asked, made] = await left(file);
        stay.push(plain, asked, Number(fs.readFileSync(`${file}.made`, "utf8")));
        half.push(made);
        // Another moment of the starts each time.
        await pause(100 + 7 * round);
      } finally {
        const from = Date.now();
        expect(await ended(one)).toBe("ended");
        took.push(Date.now() - from);
      }
    }
    // What a survivor is just starting is let run within this time; what is left after it never will be.
    await pause(5000);
    const now = alive();
    const never = now.filter(({ word, ran }) => word === "quick" && !ran);
    await pause(1000);
    const still = alive().filter(({ pid }) => never.some((one) => one.pid === pid));
    console.log(`after 12 windows: ${still.length} never let run, ${still.filter(({ pid }) => half.includes(pid)).length} of them made so; ${stay.filter((pid) => now.some((one) => one.pid === pid)).length} of ${stay.length} left running stay; ends took ${took.join(" ")} ms; left from round ${still.map(({ pid }) => half.indexOf(pid)).join(" ")}`);
    expect(Math.min(...stay, ...half)).toBeGreaterThan(0);
    expect(still).toEqual([]);
    expect(stay.filter((pid) => !now.some((one) => one.pid === pid))).toEqual([]);
    expect(files.filter((file) => fs.existsSync(`${file}.ended`))).toEqual([]);
  }, 300_000);

  it("is told in time, whatever a program that stays has open", async () => {
    const file = path.join(dir, "started");
    vi.stubEnv("RAGON_TEST_STARTED", file);
    const one = server();
    one.start();
    const stay = await left(file);
    const from = Date.now();
    const said = await ended(one);
    console.log(`the end: ${said} after ${Date.now() - from} ms`);
    expect(said).toBe("ended");
    expect(Math.min(...stay)).toBeGreaterThan(0);
    await pause(1000);
    expect(alive().map(({ pid }) => pid).sort()).toEqual([...stay].sort());
  }, 90_000);
});
