// Every program of ours on Windows is started by the holder, which hands the system exactly that file (ragon-tracker#4181).
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ChildProcess, execTimed, type TimedError } from "../../shared/server";
import { startProgram } from "../../shared/leader";
import { systemProgram } from "../../shared/programs";
import { git, launch } from "./git";
import { installedVersion, startInstead } from "./installed-version";
import { runNow } from "./night";
import { windowsServiceCommand } from "./nodes";
import { command, programOnPath } from "./platform";
import { list as listPrs } from "./prs";
import { sshConfigDump } from "./ssh-connections";
import { SshProject } from "./ssh-project";
import { Tasks } from "./tasks";
import { nodeScript, runningHolder, shellStandIn, startedByCmd } from "./test-ragon";

// What Node itself is asked to start; a native test may change the holder's script.
// The holder built ahead (#4181) counts as the holder, and has no script to change: a changed one is not started.
const node = vi.hoisted(() => {
  const plain = (script: string) => script;
  // One started ahead and not yet told its order is ended with a change: the next start is its own.
  const ahead: { told: boolean; child: { kill(): boolean } }[] = [];
  let change = plain;
  return {
    files: [] as string[], plain, ahead,
    get change() { return change; },
    set change(to: (script: string) => string) { change = to; for (const one of ahead) if (!one.told) one.child.kill(); },
  };
});
vi.mock("node:child_process", async (original) => {
  const real = await original<Record<string, unknown>>();
  const seen = Object.fromEntries(["spawn", "spawnSync", "execFile", "execFileSync", "exec", "execSync", "fork"].map((name) => [name, (file: string, args: unknown, ...rest: unknown[]) => {
    if (/[\\/]ragon-holder\.exe$/i.test(file)) {
      if (node.change !== node.plain && Array.isArray(args) && !args.length) {
        const refused = Object.assign(new Error(`${name} ${file} UNKNOWN`), { code: "UNKNOWN" });
        // As Node says it: a start that waits gives the error back, the others throw it.
        if (name === "spawnSync") return { error: refused, pid: 0, status: null, signal: null, output: null, stdout: null, stderr: null };
        throw refused;
      }
      const child = (real[name] as (...all: unknown[]) => unknown)(file, args, ...rest) as { stdin?: { write: (...given: unknown[]) => boolean } | null; kill(): boolean };
      if (name === "spawn" && Array.isArray(args) && !args.length && child.stdin) {
        const one = { told: false, child };
        node.ahead.push(one);
        const write = child.stdin.write.bind(child.stdin);
        child.stdin.write = (...given: unknown[]) => { one.told = true; return write(...given); };
      }
      return child;
    }
    node.files.push(file);
    const words = Array.isArray(args) ? args.map((arg: string) => (arg.includes("RagonLeader") ? node.change(arg) : arg)) : args;
    return (real[name] as (...all: unknown[]) => unknown)(file, words, ...rest);
  }]));
  return { ...real, ...seen, default: { ...real, ...seen } };
});

// A place on PATH is joined by the rules of Windows, and names no file here: there a test names what is found.
const found = vi.hoisted(() => ({ folder: "" }));
vi.mock("./platform", async (original) => {
  const real = await original<typeof import("./platform")>();
  return { ...real, programOnPath: (...looked: Parameters<typeof real.programOnPath>) => (found.folder && !looked[0].includes("/") ? `${found.folder}/${looked[0]}.exe` : real.programOnPath(...looked)) };
});

const windows = process.platform === "win32";
let dir = "";
beforeEach(() => {
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-start-")));
  node.files = [];
  node.change = node.plain;
});
afterEach(() => {
  vi.unstubAllEnvs();
  fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
});
const until = async (done: () => boolean) => {
  for (let i = 0; i < 1500 && !done(); i++) await new Promise((resolve) => setTimeout(resolve, 20));
  expect(done()).toBe(true);
};

describe.skipIf(windows)("a start on Windows", () => {
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  let holder: ReturnType<typeof runningHolder>;
  let bin = "";
  let tool = "";
  beforeEach(() => {
    holder = runningHolder(dir);
    bin = path.join(dir, "bin");
    fs.mkdirSync(bin);
    // Full names by the rules of Windows, and here the same files.
    for (const name of ["git.exe", "ssh.exe", "tool.exe"]) nodeScript(bin, name, 'console.log(process.argv.slice(2).join(" "));\n');
    tool = `/${bin}/tool.exe`;
    vi.stubEnv("SystemRoot", holder.root);
    found.folder = `/${bin}`;
    Object.defineProperty(process, "platform", { ...real, value: "win32" });
  });
  afterEach(() => {
    found.folder = "";
    Object.defineProperty(process, "platform", real);
  });

  const nightRunner = () => `/${nodeScript(bin, "night.exe", `
    setTimeout(() => {
      const fs = require("node:fs");
      const result = process.env.RAGON_NIGHT_STARTUP_RESULT;
      fs.writeFileSync(result + ".tmp", "accepted");
      fs.renameSync(result + ".tmp", result);
    }, 350);
  `)}`;

  const quiet = { line: () => undefined, stderr: () => undefined, exit: () => undefined };
  const failed = (promise: Promise<unknown>) => promise.then(() => undefined, () => undefined);
  const starts: [what: string, start: () => unknown, program: () => string, hold: string, window?: string][] = [
    ["the app server", () => new ChildProcess({ file: tool, args: [] }, quiet).start(), () => tool, "server"],
    ["an SSH project", () => {
      fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nremote_sessions = true\n");
      return failed(new SshProject(dir, () => undefined, () => undefined).open(`/${bin}/ssh.exe`, "host", "/work"));
    }, () => `/${bin}/ssh.exe`, "server"],
    ["git", () => failed(git(dir, ["status"])), () => `/${bin}/git.exe`, "tree"],
    ["gh", () => { vi.stubEnv("RAGON_GH", tool); return failed(listPrs(dir, "open")); }, () => tool, "tree"],
    ["ssh -G", () => failed(sshConfigDump(["-G", "host"], dir)), () => `/${bin}/ssh.exe`, "alone"],
    ["an editor", () => launch(tool, ["x"], dir), () => tool, "free", "detached"],
    ["Night Shift's run now", () => runNow(nightRunner()), () => `/${bin}/night.exe`, "watched", "detached"],
    ["the installed version", () => startInstead([tool], ["x"]), () => tool, "watched", "detached"],
    ["the helper that names it", () => { try { installedVersion("own", { platform: "win32", state: dir, rescue: tool }); } catch { /* Its answer is no command. */ } }, () => tool, "tree"],
    ["a question to PowerShell", () => failed(windowsServiceCommand("ragon")), () => systemProgram("WindowsPowerShell\\v1.0\\powershell.exe"), "tree"],
  ];

  it.each(starts)("goes through the holder, by the file's full name: %s", async (_what, start, program, hold, window = "hidden") => {
    await start();
    await until(() => holder.told().length > 0);
    expect(holder.told()[0]).toMatchObject({ program: program(), hold, window, script: "" });
    expect(new Set(node.files)).toEqual(new Set([systemProgram("WindowsPowerShell\\v1.0\\powershell.exe")]));
  }, 20_000);

  it("waits for Night Shift admission after the Windows holder starts it (bug #5634)", async () => {
    await expect(runNow(nightRunner())).resolves.toBeUndefined();
  });

  it("hands a script to the system's own shell, and names it to the holder, whoever starts it", async () => {
    const shell = shellStandIn(dir, "tool", 'console.log("[]");\n');
    vi.stubEnv("ComSpec", tool);
    vi.stubEnv("RAGON_GH", shell.script);
    expect(await listPrs(dir, "open")).toEqual([]);
    await launch(shell.script, ["a b"], dir);
    const cmd = systemProgram("cmd.exe");
    expect(holder.told()).toMatchObject([{ program: cmd, script: shell.script, hold: "tree" }, { program: cmd, script: shell.script, hold: "free" }]);
    expect(holder.told()[1].line).toBe(`${cmd} /d /e:on /v:off /s /c ""${shell.script}" "a b""`);
  }, 20_000);

  // ragon-tracker#4174: a person may have command extensions switched off, and then `%cd:~,%` is no empty part.
  it("switches cmd.exe's command extensions on itself, so a script is given its percent signs", async () => {
    const shell = shellStandIn(dir, "tool", "");
    const args = ["C:\\my work\\", "C:\\my work\\\\", "100%", "%OS%", "a %PATH% b", "%cd:~,%"];
    // Quoted where the holder is told, and quoted by the app before it starts the script.
    await launch(shell.script, args, dir);
    const run = command(shell.script, args);
    await new Promise((done) => execTimed(run.file, run.args, { timeout: 10_000, shell: run.shell }, done));
    const lines = holder.told().map((told) => told.line);
    expect(lines).toHaveLength(2);
    for (const line of lines) {
      expect(startedByCmd(line, false)).toEqual(args);
      expect(startedByCmd(line.replace(" /e:on", ""), false)).not.toEqual(args);
    }
  }, 20_000);

  // cmd.exe reads its command line by rules of its own: after `/s /c` it takes off the quotes around the rest, nothing else.
  it("hands a task's command to its shell as that shell reads it (tracker #4181)", async () => {
    vi.stubEnv("ComSpec", "");
    const cmd = systemProgram("cmd.exe");
    fs.writeFileSync(`${path.join(dir, "Windows")}\\System32\\cmd.exe`, `#!${process.execPath}\n`, { mode: 0o755 });
    const script = `"${tool}" "a b"`;
    const tasks = new Tasks(() => undefined);
    tasks.run("t", script, dir);
    await until(() => holder.told().length > 0);
    tasks.stopAll();
    expect(holder.told()[0]).toMatchObject({ program: cmd, hold: "tree", window: "detached", script: "" });
    expect(holder.told()[0].line).toBe(`${cmd} /d /s /c "${script}"`);
    // Words it would read otherwise, outside such a command, start nothing.
    expect(() => startProgram(cmd, ["/d", "/c", "echo", "a b"], { cwd: dir })).toThrow(expect.objectContaining({ code: "ERR_INVALID_ARG_VALUE" }));
    expect(holder.told()).toHaveLength(1);
  }, 20_000);

  it("refuses a long Windows batch path before starting a command (bug #5648)", async () => {
    const longDir = path.join(dir, ...Array(5).fill("a".repeat(55)));
    fs.mkdirSync(longDir, { recursive: true });
    const batch = shellStandIn(longDir, "launcher", "process.exit(0);");
    expect(batch.script.length).toBeGreaterThanOrEqual(260);
    await expect(batch.within(() => launch(batch.script, [], dir))).rejects.toMatchObject({
      code: "ENAMETOOLONG",
      message: expect.stringContaining("batch launcher"),
    });
    expect(fs.existsSync(path.join(longDir, "told"))).toBe(false);
  });

  it("refuses a script selected through a directory link before starting its shell", async () => {
    const file = shellStandIn(dir, "checked", 'console.log("checked");\n').script;
    const link = path.join(dir, "linked");
    fs.symlinkSync(path.dirname(file), link, "dir");
    await expect(launch(`/${link}/${path.basename(file)}`, [], dir)).rejects.toMatchObject({ code: "ENOENT" });
    expect(holder.told()).toEqual([]);
  });

  it("runs a task in the user's shell, and ends it with all it started", async () => {
    nodeScript(bin, "shell.exe", 'console.log("runs " + process.pid); setInterval(() => {}, 1000);\n');
    vi.stubEnv("ComSpec", `/${bin}/shell.exe`);
    const events: { kind: string; data?: string }[] = [];
    const tasks = new Tasks((event) => events.push(event));
    const id = tasks.run("t", "dir", dir);
    await until(() => events.some(({ data }) => data?.includes("runs")));
    expect(holder.told()).toMatchObject([{ program: `/${bin}/shell.exe`, hold: "tree", window: "detached" }]);
    tasks.stop(id);
    // The stand-in holds no job: its program is ended here.
    process.kill(Number(/runs (\d+)/.exec(events.map(({ data }) => data ?? "").join(""))![1]), "SIGKILL");
    await until(() => tasks.count === 0);
  }, 20_000);

  it("carries both sides of a conversation, the process id and the exit status", async () => {
    nodeScript(bin, "echo.exe", 'process.stdin.on("data", (d) => { process.stdout.write(String(d)); process.stderr.write(process.pid + "\\n"); process.exitCode = 7; process.stdin.destroy(); });\n');
    const said: unknown[] = [];
    const server = new ChildProcess({ file: `/${bin}/echo.exe`, args: [] }, {
      line: (line) => said.push(line), stderr: (line) => said.push(`pid ${line}`), exit: (code) => said.push(`exit ${code}`), started: (pid) => said.push(`started ${pid}`),
    });
    server.start();
    expect(server.pid).toBeUndefined();
    expect(server.write({ a: "é" })).toBe(true);
    await until(() => said.length >= 4);
    const pid = String(said[0]).replace("started ", "");
    expect(said[0]).toMatch(/^started \d+$/);
    expect(said.slice(1).sort()).toEqual(['exit 7', `pid ${pid}`, '{"a":"é"}'].sort());
    expect(server.running).toBe(false);
  }, 20_000);

  // ragon-tracker#4174: only a script's command line ends at a line break.
  it("hands a program an argument of two lines", async () => {
    const child = startProgram(tool, ["one\ntwo"], { cwd: dir, stdio: "ignore" });
    const over = new Promise((done) => child.once("close", done));
    await until(() => holder.told().length === 1);
    expect(holder.told()[0]).toMatchObject({ program: tool, script: "", line: expect.stringContaining("one\ntwo") });
    // Its folder goes with this test: a program not started by then would fail with nobody listening.
    await over;
  }, 20_000);

  // ragon-tracker#4163: the shell of `ragon.cmd` may end, or be ended, and leave the server it started.
  it("ends what a script's shell left running, before the app server starts again and when it gives up", async () => {
    const log = path.join(dir, "servers");
    const shell = shellStandIn(dir, "ragon", `const fs = require("fs");
const child = require("child_process").spawn(process.execPath, ["-e", ${JSON.stringify("setInterval(() => {}, 1000)")}], { stdio: "inherit" });
fs.appendFileSync(${JSON.stringify(log)}, child.pid + "\\n");
setTimeout(() => process.exit(3), 100);
`);
    runningHolder(dir, { job: true });
    const servers = () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(Number) : []);
    const runs = (pid: number) => { try { return process.kill(pid, 0); } catch { return false; } };
    const exits: (number | null)[] = [];
    let left: number[] = [];
    const server = new ChildProcess({ file: shell.script, args: [] }, {
      ...quiet, exit: (code) => exits.push(code), restarting: () => { left = servers(); },
    }, { restart: { max: 1, delayMs: 1000, maxDelayMs: 1000 } });
    try {
      server.start();
      await until(() => left.length === 1);
      expect(exits).toEqual([3]);
      await until(() => servers().length === 2);
      expect(runs(left[0]), "the first server still runs beside the second").toBe(false);
      await until(() => exits.length === 2);
      expect(exits).toEqual([3, 3]);
      await vi.waitFor(() => expect(servers().filter(runs), "servers left running").toEqual([]), { timeout: 5000 });
    } finally {
      await server.stop();
      for (const pid of servers()) try { process.kill(pid, "SIGKILL"); } catch { /* Ended. */ }
    }
  }, 60_000);

  it("hands git what it reads, and gives its answer back", async () => {
    nodeScript(bin, "git.exe", 'if (process.argv.includes("config")) process.exit(0);\nlet n = ""; process.stdin.on("data", (d) => { n += d; }).on("end", () => process.stdout.write("read " + n));\n');
    expect(await git(dir, ["apply"], "a patch é")).toBe("read a patch é");
  }, 20_000);

  it("starts nothing where the file is gone, and says so", async () => {
    const gone = `/${bin}/gone.exe`;
    for (const beside of [".com", ".exe"]) nodeScript(bin, `gone.exe${beside}`, "");
    const errs: string[] = [];
    let exits = 0;
    new ChildProcess({ file: gone, args: [] }, { line: () => undefined, stderr: (line) => errs.push(line), exit: () => { exits++; } }).start();
    expect(exits).toBe(0);
    await until(() => exits === 1);
    expect(errs).toEqual([`could not start ${gone}: spawn ${gone} ENOENT`]);
    await expect(runNow(gone)).rejects.toMatchObject({ code: "ENOENT" });
    await expect(launch(gone, [], dir)).rejects.toMatchObject({ code: "ENOENT" });
    fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nremote_sessions = true\n");
    await expect(new SshProject(dir, () => undefined, () => undefined).open(gone, "host", "/work")).rejects.toThrow("ENOENT");
    vi.stubEnv("ComSpec", gone);
    const events: object[] = [];
    const tasks = new Tasks((event) => events.push(event));
    tasks.run("t", "dir", dir);
    await until(() => tasks.count === 0);
    expect(events.slice(1)).toEqual([{ id: "task-1", kind: "output", data: `spawn ${gone} ENOENT\n` }, { id: "task-1", kind: "exit", code: -1 }]);
    await expect(startInstead([gone], [])).rejects.toMatchObject({ code: "ENOENT" });
    expect(installedVersion("/own", { platform: "win32", state: dir, rescue: gone })).toBeNull();
    vi.stubEnv("RAGON_GH", gone);
    await expect(listPrs(dir, "open")).rejects.toThrow(`RAGON_GH names ${gone}`);
    expect([node.files, holder.told()]).toEqual([[], []]);
  }, 20_000);

  it("starts nothing where Windows does not let the holder start, and says what to do", async () => {
    vi.stubEnv("SystemRoot", `/${dir}/none`);
    const errs: string[] = [];
    new ChildProcess({ file: tool, args: [] }, { ...quiet, stderr: (line) => errs.push(line) }).start();
    await until(() => errs.length === 1);
    expect(errs[0]).toContain("so Ragon did not start it");
    await expect(runNow(tool)).rejects.toMatchObject({ code: "ERR_NOT_HELD" });
    await expect(launch(tool, [], dir)).rejects.toMatchObject({ code: "ERR_NOT_HELD" });
    expect(() => installedVersion("/own", { platform: "win32", state: dir, rescue: tool })).toThrow("so Ragon did not start it");
  }, 20_000);
});

it("is asked of Node in one place", () => {
  const root = path.join(__dirname, "..", "..", "..");
  const asks = /^import (?!type)[^;]*"(?:node:)?child_process"|(?:require|import)\(\s*["'`](?:node:)?child_process|node-pty|utilityProcess/m;
  const starters = ["desktop/electron/src", "desktop/shared", "ide/vscode/src"].flatMap((folder) => (fs.readdirSync(path.join(root, folder), { recursive: true }) as string[])
    .map((name) => `${folder}/${name.replaceAll(path.sep, "/")}`)
    .filter((name) => /\.[cm]?[jt]sx?$/.test(name) && !/\.(?:test|testkit)\.|\/test-[^/]*$/.test(name) && asks.test(fs.readFileSync(path.join(root, name), "utf8"))));
  // automations: the lock's helpers, chosen-file: cp, never on Windows, file-edit: cp on macOS only, git: xcode-select, office: bubblewrap, live-ragon: the tests' own launcher lookup, no part of the app, worktree-use: the lock's helpers on Linux, none of them on Windows; server: `execFile` elsewhere.
  expect(starters.sort()).toEqual(["desktop/electron/src/automations.ts", "desktop/electron/src/chosen-file.ts", "desktop/electron/src/file-edit.ts", "desktop/electron/src/git.ts", "desktop/electron/src/office.ts", "desktop/electron/src/worktree-use.ts", "desktop/shared/leader.ts", "desktop/shared/live-ragon.ts", "desktop/shared/server.ts"]);
});

/** Linux: the programs whose working folder is `folder`. */
const worksIn = (folder: string) => fs.readdirSync("/proc").filter((pid) => {
  try {
    return /^\d+$/.test(pid) && fs.readlinkSync(`/proc/${pid}/cwd`) === folder;
  } catch {
    return false;
  }
});

it("says so where an editor does not start, on every system", async () => {
  await expect(launch(path.join(dir, "gone"), [], dir)).rejects.toMatchObject({ code: "ENOENT" });
  await expect(launch(process.execPath, ["-e", "require('fs').writeFileSync('pid', String(process.pid))"], dir)).resolves.toBeUndefined();
  // Nobody waits for an editor. Windows removes no folder that a program still works in (ragon-tracker#4341).
  const pid = () => Number(fs.readFileSync(path.join(dir, "pid"), { encoding: "utf8", flag: "a+" }));
  await until(() => pid() > 0);
  await until(() => { try { return !process.kill(pid(), 0); } catch { return true; } });
  if (process.platform === "linux") expect(worksIn(dir)).toEqual([]);
}, 30_000);

// Windows itself: the holder's script is changed only to do something at one of its moments.
describe.runIf(windows)("a start on Windows itself", () => {
  /** What a program is known by here: `hostname` prints the computer's name, `whoami` another. */
  const program = (name: string, which = "hostname.exe") => {
    const file = path.join(dir, name);
    fs.copyFileSync(systemProgram(which), file);
    return file;
  };
  const slashes = (file: string) => file.replaceAll("\\", "/");
  const timed = (file: string, options: { cwd?: string; env?: NodeJS.ProcessEnv } = {}) => {
    const run = command(file, []);
    return new Promise<{ error: TimedError | null; stdout: string }>((resolve) =>
      execTimed(run.file, run.args, { timeout: 30_000, shell: run.shell, ...options }, (error, stdout) => resolve({ error, stdout: stdout.trim() })));
  };
  /** Starts `file` as the app server, and tells how that went. */
  const served = async (file: string) => {
    const said: string[] = [];
    let exits: (number | null)[] = [];
    const server = new ChildProcess({ file, args: [] }, { line: (line) => said.push(line), stderr: (line) => said.push(line), exit: (code) => { exits = [...exits, code]; } });
    server.start();
    await until(() => exits.length === 1);
    await new Promise((resolve) => setTimeout(resolve, 300));
    return said;
  };
  // It changes this user's own command processor setting and puts it back, so it runs only where asked for
  // (runs/4955.sh, by itself): another cmd.exe started meanwhile reads the same setting.
  it.runIf(process.env.RAGON_TEST_CMD_SETTING === "1")("gives a .cmd its percent signs where the person has command extensions switched off (ragon-tracker#4174)", async () => {
    const reg = systemProgram("reg.exe");
    const setting = ["HKCU\\Software\\Microsoft\\Command Processor", "/v", "EnableExtensions"];
    const before = /EnableExtensions\s+(REG_\w+)\s+(\S+)/.exec(spawnSync(reg, ["query", ...setting], { encoding: "utf8" }).stdout);
    const set = (type: string, value: string) => execFileSync(reg, ["add", ...setting, "/t", type, "/d", value, "/f"]);
    const script = nodeScript(dir, "ragon", "process.stdout.write(JSON.stringify(process.argv.slice(2)));\n");
    const args = ["C:\\my work\\", "C:\\my work\\\\", "100%", "%", "%OS%", "a %PATH% b", "%cd:~,%"];
    set("REG_DWORD", "0");
    try {
      // The setting is in force: a shell started without the switch leaves the text as it stands.
      expect(execFileSync(systemProgram("cmd.exe"), ["/d", "/c", "echo", "%cd:~,%"], { encoding: "utf8" }).trim()).toBe("%cd:~,%");
      const run = command(script, args);
      const said = await new Promise<unknown[]>((resolve) =>
        execTimed(run.file, run.args, { timeout: 30_000, shell: run.shell, windowsHide: true }, (error, stdout) => resolve([error, stdout])));
      expect(said).toEqual([null, JSON.stringify(args)]);
    } finally {
      if (before) set(before[1], before[2]);
      else execFileSync(reg, ["delete", ...setting, "/f"]);
    }
  }, 60_000);
  const BEFORE = "List<IntPtr> pins = new List<IntPtr>();";
  const HANDOFF = "if (!CreateProcessW";
  const at = (moment: string, act: string) => {
    let changed = 0;
    node.change = (script) => script.replace(moment, (text) => { changed++; return `${act} ${text}`; });
    return () => changed;
  };

  it("starts no file beside one that disappears at the start", async () => {
    const other = program("other.exe", "whoami.exe");
    for (const name of ["tool.exe", "tool.cmd"]) {
      const file = path.join(dir, name);
      for (const ending of [".com", ".exe"]) fs.copyFileSync(other, `${file}${ending}`);
      const changed = at(name === "tool.exe" ? HANDOFF : BEFORE, `File.Delete("${slashes(file)}");`);
      const make = () => (name === "tool.exe" ? void program(name) : fs.writeFileSync(file, "@hostname\r\n"));
      make();
      expect(await timed(file), name).toMatchObject({ error: { code: "ENOENT", ran: "no" }, stdout: "" });
      make();
      expect(await served(file), name).toEqual([`could not start ${file}: spawn ${file} ENOENT`]);
      expect(changed(), name).toBe(2);
      expect(fs.existsSync(file), name).toBe(false);
    }
  }, 120_000);

  // `none`: what each says where nothing started.
  const gone: [what: string, name: string, start: (file: string) => unknown, none: unknown][] = [
    ["the app server", "tool.exe", (file) => served(file).then(String), /ENOENT/],
    ["an SSH project", "tool.exe", (file) => {
      fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nremote_sessions = true\n");
      return new SshProject(dir, () => undefined, () => undefined).open(file, "host", "/work");
    }, /ENOENT/],
    // Its settings are asked for first: that start finds none, and the next lookup no git.
    ["git", "git.exe", () => { vi.stubEnv("PATH", dir); return git(dir, ["status"]); }, /git is not installed/],
    ["gh", "tool.exe", (file) => { vi.stubEnv("RAGON_GH", file); return listPrs(dir, "open"); }, /RAGON_GH names .*there is no such program/],
    ["ssh -G", "ssh.exe", () => { vi.stubEnv("PATH", dir); return sshConfigDump(["-G", "host"], dir); }, /ENOENT/],
    ["an editor", "tool.exe", (file) => launch(file, ["x"], dir), /ENOENT/],
    ["Night Shift's run now", "tool.exe", (file) => runNow(file), /ENOENT/],
    ["the installed version", "tool.exe", (file) => startInstead([file], ["x"]), /ENOENT/],
    ["the helper that names it", "tool.exe", (file) => String(installedVersion(path.join(dir, "own"), { platform: "win32", state: dir, rescue: file })), /^null$/],
    ["a task", "tool.exe", async (file) => {
      vi.stubEnv("ComSpec", file);
      const said: string[] = [];
      const tasks = new Tasks(({ data }) => said.push(data ?? ""));
      tasks.run("t", "dir", dir);
      await until(() => tasks.count === 0);
      return said.join("");
    }, /ENOENT/],
  ];
  it.each(gone)("starts nothing for a file that disappears at the start: %s", async (_what, name, start, none) => {
    const file = program(name);
    for (const ending of [".com", ".exe"]) fs.copyFileSync(systemProgram("whoami.exe"), `${file}${ending}`);
    const changed = at(HANDOFF, `File.Delete("${slashes(file)}");`);
    expect(await Promise.resolve().then(() => start(file)).then(String, (error: Error) => error.message)).toMatch(none as RegExp);
    expect(changed()).toBe(1);
    expect(fs.existsSync(file)).toBe(false);
    // Nothing but the holder was started, and it started nothing.
    expect(new Set(node.files)).toEqual(new Set([systemProgram("WindowsPowerShell\\v1.0\\powershell.exe")]));
  }, 60_000);

  it("lets nobody remove, rename or change a script from its check until its shell ends", async () => {
    const file = path.join(dir, "tool.cmd");
    const log = path.join(dir, "log");
    const [name, note] = [slashes(file), slashes(log)];
    const attempts = [`File.Delete("${name}")`, `File.Move("${name}", "${name}.away")`, `File.WriteAllText("${name}", "@echo changed")`]
      .map((act) => `try { ${act}; File.AppendAllText("${note}", "done "); } catch (IOException) { File.AppendAllText("${note}", "refused "); } catch (UnauthorizedAccessException) { File.AppendAllText("${note}", "refused "); }`).join(" ");
    fs.writeFileSync(file, "@echo first\r\n@ping -n 3 127.0.0.1 >nul\r\n@echo last\r\n");
    const changed = at(HANDOFF, attempts);
    const run = timed(file);
    await until(() => fs.existsSync(log));
    // And from outside, while it runs.
    await new Promise((resolve) => setTimeout(resolve, 700));
    expect(() => fs.unlinkSync(file)).toThrow();
    expect(await run).toEqual({ error: null, stdout: "first\r\nlast" });
    expect(changed()).toBe(1);
    expect(fs.readFileSync(log, "utf8")).toBe("refused refused refused ");
    fs.unlinkSync(file);
  }, 60_000);

  it("holds the script's parent directories through the shell's lookup", async () => {
    const parent = path.join(dir, "selected");
    const nested = path.join(parent, "bin");
    fs.mkdirSync(nested, { recursive: true });
    const file = path.join(nested, "checked.cmd");
    fs.writeFileSync(file, "@echo checked\r\n");
    const log = path.join(dir, "sharing");
    // Ask only for a handle that permits a rename. Nothing is renamed or replaced.
    const probes = [parent, nested].map((folder) =>
      `{ IntPtr probe = CreateFileW("${slashes(folder)}", 0x10000, 7, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero); int error = Marshal.GetLastWin32Error(); if (probe != (IntPtr)(-1)) CloseHandle(probe); File.AppendAllText("${slashes(log)}", probe == (IntPtr)(-1) ? error.ToString() + " " : "open "); }`
    ).join(" ");
    const reached = at(HANDOFF, probes);
    expect(await timed(file)).toEqual({ error: null, stdout: "checked" });
    expect(reached()).toBe(1);
    expect(fs.readFileSync(log, "utf8")).toBe("32 32 ");
    fs.renameSync(parent, path.join(dir, "released"));
  }, 60_000);

  it("lets others save their files in the folders of a script that runs", async () => {
    const folder = path.join(dir, "selected");
    fs.mkdirSync(folder);
    const file = path.join(folder, "tool.cmd");
    fs.writeFileSync(file, "@echo first\r\n@ping -n 5 127.0.0.1 >nul\r\n@echo last\r\n");
    const said: string[] = [];
    let code: number | null | undefined;
    const server = new ChildProcess({ file, args: [] }, { line: (line) => said.push(line), stderr: (line) => said.push(line), exit: (status) => { code = status; } });
    server.start();
    try {
      await until(() => said.length > 0);
      // As git and editors save: written beside, then renamed.
      for (const place of [folder, dir]) {
        fs.writeFileSync(path.join(place, "settings.new"), "saved");
        fs.renameSync(path.join(place, "settings.new"), path.join(place, "settings"));
        expect(fs.readFileSync(path.join(place, "settings"), "utf8")).toBe("saved");
      }
      expect(code).toBeUndefined();
      await until(() => code !== undefined);
      expect([said, code]).toEqual([["first", "last"], 0]);
    } finally {
      server.stop();
    }
  }, 60_000);

  it("refuses a script when its selected directory has moved before the shell starts", async () => {
    const parent = path.join(dir, "selected");
    const moved = path.join(dir, "moved");
    fs.mkdirSync(parent);
    const file = path.join(parent, "checked.cmd");
    fs.writeFileSync(file, "@echo checked\r\n");
    const reached = at(BEFORE, `Directory.Move("${slashes(parent)}", "${slashes(moved)}");`);
    expect(await timed(file)).toMatchObject({ error: { code: "ENOENT", ran: "no" }, stdout: "" });
    fs.renameSync(moved, parent);
    expect(await served(file)).toEqual([`could not start ${file}: spawn ${file} ENOENT`]);
    expect(reached()).toBe(2);
    expect(fs.existsSync(path.join(moved, "checked.cmd"))).toBe(true);
  }, 60_000);

  it("starts nothing for a script beneath a directory junction", async () => {
    const real = path.join(dir, "selected");
    const link = path.join(dir, "alias");
    fs.mkdirSync(real);
    fs.writeFileSync(path.join(real, "checked.cmd"), "@echo checked\r\n");
    fs.symlinkSync(real, link, "junction");
    const file = path.join(link, "checked.cmd");
    expect(await timed(file)).toMatchObject({ error: { code: "ENOENT", ran: "no" }, stdout: "" });
    expect(await served(file)).toEqual([`could not start ${file}: spawn ${file} ENOENT`]);
  }, 60_000);

  it("starts the file that was named, from a folder on another drive, by either lookup", async () => {
    const letter = [..."ZYXWVUTSRQPONM"].find((entry) => !fs.existsSync(`${entry}:\\`));
    expect(letter, "a free drive letter").toBeDefined();
    const [bin, other] = [path.join(dir, "bin"), path.join(dir, "other")];
    const rooted = bin.slice(2);
    fs.mkdirSync(bin);
    fs.mkdirSync(path.join(other, rooted), { recursive: true });
    fs.copyFileSync(systemProgram("hostname.exe"), path.join(bin, "sample-tool.exe"));
    fs.copyFileSync(systemProgram("whoami.exe"), path.join(other, rooted, "sample-tool.exe"));
    fs.copyFileSync(systemProgram("whoami.exe"), path.join(other, "sample-tool.exe"));
    expect(spawnSync(systemProgram("subst.exe"), [`${letter}:`, other], { windowsHide: true }).status).toBe(0);
    try {
      const cwd = `${letter}:\\`;
      const own = spawnSync(systemProgram("hostname.exe"), [], { encoding: "utf8", windowsHide: true }).stdout.trim();
      expect(await timed(path.join(bin, "sample-tool.exe"), { cwd })).toEqual({ error: null, stdout: own });
      expect(await timed("sample-tool", { cwd, env: { ...process.env, PATH: bin } })).toEqual({ error: null, stdout: own });
      // Without a drive the call's folder would give the other file; so would a folder of PATH.
      expect(await timed(path.join(rooted, "sample-tool.exe"), { cwd })).toMatchObject({ error: { code: "ENOENT", ran: "no" }, stdout: "" });
      expect(await timed("sample-tool", { cwd, env: { ...process.env, PATH: rooted } })).toMatchObject({ error: { code: "ENOENT", ran: "no" }, stdout: "" });
    } finally {
      spawnSync(systemProgram("subst.exe"), [`${letter}:`, "/d"], { windowsHide: true });
    }
  }, 120_000);

  it("runs a program and a script in folders with spaces, both ways of the conversation", async () => {
    const folder = path.join(dir, "Ragon Programs é");
    fs.mkdirSync(folder);
    const script = nodeScript(folder, "echo", 'process.stdin.on("data", (d) => { process.stdout.write(String(d)); process.exit(7); });\n');
    const js = script.replace(/\.cmd$/, ".js");
    const copy = path.join(folder, "node copy.exe");
    fs.copyFileSync(process.execPath, copy);
    for (const [file, args] of [[script, []], [copy, [js]]] as [string, string[]][]) {
      const said: string[] = [];
      let code: number | null | undefined;
      let pid = 0;
      const server = new ChildProcess({ file, args }, { line: (line) => said.push(line), stderr: (line) => said.push(line), exit: (status) => { code = status; }, started: (id) => { pid = id; } });
      server.start();
      server.write({ a: "é" });
      await until(() => code !== undefined && said.length > 0);
      expect([said, code], file).toEqual([['{"a":"é"}'], 7]);
      expect(pid).toBeGreaterThan(0);
    }
  }, 120_000);

  it("ends the app server with the app's word, and leaves what it had started", async () => {
    const [own, left] = [path.join(dir, "own"), path.join(dir, "left")];
    const js = path.join(dir, "server.js");
    fs.writeFileSync(js, `const child = require("child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { detached: true, stdio: "ignore", windowsHide: true });
      require("fs").writeFileSync(${JSON.stringify(left)}, String(child.pid)); require("fs").writeFileSync(${JSON.stringify(own)}, String(process.pid)); setInterval(() => {}, 1000);\n`);
    const running = (pid: number) => { try { process.kill(pid, 0); return true; } catch { return false; } };
    let pid = 0;
    const server = new ChildProcess({ file: process.execPath, args: [js] }, { line: () => undefined, stderr: () => undefined, exit: () => undefined, started: (id) => { pid = id; } });
    server.start();
    try {
      await until(() => fs.existsSync(own) && pid > 0);
      expect(Number(fs.readFileSync(own, "utf8"))).toBe(pid);
      server.stop();
      await until(() => !running(pid));
      expect(running(Number(fs.readFileSync(left, "utf8")))).toBe(true);
    } finally {
      server.stop();
      if (fs.existsSync(left)) try { process.kill(Number(fs.readFileSync(left, "utf8"))); } catch { /* Ended. */ }
    }
  }, 60_000);

  it("ends what a script's shell left running before the app server starts again (ragon-tracker#4163)", async () => {
    const log = path.join(dir, "servers");
    const script = path.join(dir, "ragon.cmd");
    fs.writeFileSync(path.join(dir, "server.cjs"), `require("fs").appendFileSync(${JSON.stringify(log)}, process.pid + "\\n"); setInterval(() => {}, 1000);\n`);
    // `start /b` does not wait: the shell ends while the server runs.
    fs.writeFileSync(script, `@start "" /b "${process.execPath}" "%~dp0server.cjs"\r\n@"${systemProgram("ping.exe")}" -n 3 127.0.0.1 >nul\r\n@exit /b 3\r\n`);
    const servers = () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").split("\n").slice(0, -1).map(Number) : []);
    const runs = (pid: number) => { try { return process.kill(pid, 0); } catch { return false; } };
    const exits: (number | null)[] = [];
    const server = new ChildProcess({ file: script, args: [] }, { line: () => undefined, stderr: () => undefined, exit: (code) => exits.push(code) },
      { restart: { max: 1, delayMs: 1000, maxDelayMs: 1000 } });
    try {
      server.start();
      await until(() => servers().length === 2);
      expect(exits).toEqual([3]);
      expect(runs(servers()[0])).toBe(false);
      await until(() => exits.length === 2);
      await vi.waitFor(() => expect(servers().filter(runs)).toEqual([]), { timeout: 5000 });
    } finally {
      await server.stop();
      for (const pid of servers()) try { process.kill(pid, "SIGKILL"); } catch { /* Ended. */ }
    }
  }, 90_000);

  it("starts what outlives the app, and stays with it no longer than its start", async () => {
    const [js, log] = [path.join(dir, "editor.js"), path.join(dir, "log")];
    // A detached editor holds its current directory open on Windows until the OS releases its process.
    // Use the fixture for its files and a separate working directory for its lifetime.
    fs.writeFileSync(js, `require("fs").writeFileSync(${JSON.stringify(log)}, process.pid + " " + process.ppid); setTimeout(() => {}, 20000);\n`);
    await launch(process.execPath, [js], os.tmpdir());
    await until(() => fs.existsSync(log) && fs.readFileSync(log, "utf8").includes(" "));
    const [pid, holder] = fs.readFileSync(log, "utf8").split(" ").map(Number);
    try {
      await until(() => { try { process.kill(holder, 0); return false; } catch { return true; } });
      expect(() => process.kill(pid, 0)).not.toThrow();
      expect(await startInstead([process.execPath, "-e", "process.exit(5)"], [], 30_000)).toBe(5);
    } finally {
      process.kill(pid);
      await until(() => {
        try { process.kill(pid, 0); } catch (error) {
          if ((error as NodeJS.ErrnoException).code === "ESRCH") return true;
          throw error;
        }
        return false;
      });
    }
  }, 90_000);

  it("ends a task with all it started, and answers a question to the system", async () => {
    const pidFile = path.join(dir, "pid");
    const js = path.join(dir, "hang.js");
    fs.writeFileSync(js, `require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000);\n`);
    const tasks = new Tasks(() => undefined);
    const id = tasks.run("t", `"${process.execPath}" "${js}"`, dir);
    await until(() => fs.existsSync(pidFile) && fs.readFileSync(pidFile, "utf8") !== "");
    tasks.stop(id);
    await until(() => { try { process.kill(Number(fs.readFileSync(pidFile, "utf8")), 0); return false; } catch { return true; } });
    await until(() => tasks.count === 0);
    expect(await windowsServiceCommand("Winmgmt")).toContain("svchost");
    const found = programOnPath("git");
    if (found) expect(await git(dir, ["--version"])).toContain("git version");
  }, 60_000);
});
