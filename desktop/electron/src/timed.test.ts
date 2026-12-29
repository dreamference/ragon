// A time limit on a `ragon` call must end the program, not only the shell Windows starts a `.cmd` with (#3743).
import { execFile, execFileSync, spawn } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import ts from "typescript";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { undoErrorWords } from "../../ui/src/desk-undo";
import { CUT_SHORT, LEFT_ENDED, MAY_HAVE_RUN, NOT_HELD, quoteArgument, windowsOutcome } from "../../shared/leader";
import { execTimed, resultLost, type TimedError } from "../../shared/server";
import { runRagon } from "./account";
import { advise, advisorStatus } from "./advisor";
import { airgappedOn, setDefault } from "./airgapped";
import { composePrompt } from "./ask";
import { listSnapshots, undo } from "./desk-undo";
import { docsAdd, docsStatus } from "./docs";
import { addTask } from "./night";
import { Nodes } from "./nodes";
import { command } from "./platform";
import { holderStandIn, nodeScript } from "./test-ragon";

// The program that holds a Windows call, as it is started: a test may change its script, or refuse its start.
// The holder built ahead (#4181) has no script to change: a Windows that does not start it is stood in for then.
// One started ahead and not yet told its order is ended where a test changes or refuses the holder: the next call starts its own.
const holder = vi.hoisted(() => {
  const plain = (script: string) => script;
  const started: { at: number; ended: number; told: boolean; child: import("node:child_process").ChildProcess }[] = [];
  let [change, refuse] = [plain, false];
  const unused = () => { for (const one of started) if (!one.told) one.child.kill(); };
  return {
    plain, files: [] as string[], built: [] as string[], started,
    /** What is done with the built holder just before it is run for the first time, and the holders that keep it. */
    first: undefined as ((file: string) => void) | undefined, keepers: [] as import("node:child_process").ChildProcess[],
    /** What hangs: the PowerShell that builds the holder, or the holder that is to keep it; and those that build one. */
    hang: "" as "" | "build" | "keep",
    /** How many ms later than it is told to the PowerShell that builds the holder may end. */
    late: 0, builders: [] as import("node:child_process").ChildProcess[],
    get change() { return change; },
    set change(to: (script: string) => string) { change = to; unused(); },
    get refuse() { return refuse; },
    set refuse(to: boolean) { refuse = to; unused(); },
  };
});
vi.mock("node:child_process", async (original) => {
  const real = await original<typeof import("node:child_process")>();
  const start = (file: string, args: string[], options: object) => {
    const ahead = /[\\/]ragon-holder\.exe$/i.test(file) && !args?.length;
    if (ahead) {
      if (holder.refuse || holder.change !== holder.plain) throw Object.assign(new Error("spawn UNKNOWN"), { code: "UNKNOWN" });
      holder.built.push(file);
    }
    if (args?.some?.((arg) => arg.includes("RagonLeader"))) holder.files.push(file);
    const [keeps, builds] = [/[\\/]ragon-holder\.exe$/i.test(file) && args?.[0] === "pin", Boolean(args?.some?.((arg) => arg.includes("-OutputAssembly")))];
    if (keeps) holder.first?.(file);
    if (keeps && holder.hang === "keep") args = [];
    if (builds && holder.hang === "build") args = [...args.slice(0, -1), "Start-Sleep -Seconds 300"];
    const child = real.spawn(file, args?.map?.((arg) => (arg.includes("RagonLeader") ? holder.change(arg) : arg)) ?? args, options);
    if (keeps) holder.keepers.push(child);
    if (builds) holder.builders.push(child);
    if (builds && holder.late) {
      const [stay, late] = [(child.stdio as unknown as import("node:stream").Writable[])[6], holder.late];
      const end = stay.end.bind(stay) as () => typeof stay;
      stay.end = (() => {
        const timer = setTimeout(end, late);
        child.once("exit", () => clearTimeout(timer));
        return stay;
      }) as typeof stay.end;
    }
    if (ahead && child.stdin) {
      const one = { at: Date.now(), ended: 0, told: false, child };
      holder.started.push(one);
      child.on("exit", () => { one.ended = Date.now(); });
      const write = child.stdin.write.bind(child.stdin) as (...given: unknown[]) => boolean;
      child.stdin.write = ((...given: unknown[]) => { one.told = true; return write(...given); }) as typeof child.stdin.write;
    }
    return child;
  };
  return { ...real, spawn: start, default: { ...real, spawn: start } };
});
afterEach(() => { holder.change = holder.plain; holder.refuse = false; holder.first = undefined; holder.hang = ""; holder.late = 0; });

const ROOT = path.join(__dirname, "..", "..", "..");

/** Advice to run a command again: only where it certainly did not run. */
const AGAIN = /again|retry|repeat/i;

/** How far the holder of a Windows call had come when it was lost, and what is known of the program then (#4178). */
const LOST: [when: string, says: string, ran: "no" | "maybe" | "yes", code: string, why: string][] = [
  ["before it said anything", "", "no", "ERR_NOT_HELD", NOT_HELD],
  ["as it could not make the job", "unheld\n", "no", "ERR_NOT_HELD", NOT_HELD],
  ["as Windows did not know the job at the start", "starting\nfailed 87\n", "no", "ERR_NOT_HELD", NOT_HELD],
  ["between its word before the start and the one after it", "starting\n", "maybe", "ERR_MAY_HAVE_RUN", MAY_HAVE_RUN],
  ["in the middle of its first word", "star", "maybe", "ERR_MAY_HAVE_RUN", MAY_HAVE_RUN],
  ["while the program ran", "starting\nstarted\n", "maybe", "ERR_MAY_HAVE_RUN", CUT_SHORT],
  ["as Windows did not give the exit status", "starting\nstarted\nlost\n", "maybe", "ERR_MAY_HAVE_RUN", CUT_SHORT],
  ["after the program's end, before the release", "starting\nstarted\nexit 0\n", "yes", "ERR_LEFT_ENDED", LEFT_ENDED],
  ["as Windows did not release what was left", "starting\nstarted\nexit 0\nkept\n", "yes", "ERR_LEFT_ENDED", LEFT_ENDED],
];

const running = (pid: number) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};
/** Ends `pid` after a test; it may be ending by itself just then. */
const stop = (pid: number) => {
  try {
    if (pid > 0) process.kill(pid, "SIGKILL");
  } catch {
    // Gone.
  }
};
/** Whether `pid` is gone, waiting up to 5 s for the system to clear it away. */
const gone = async (pid: number) => {
  for (let i = 0; i < 250 && running(pid); i++) await new Promise((resolve) => setTimeout(resolve, 20));
  return !running(pid);
};
/** Whether `one` has ended, waiting up to `limit` ms for it. */
const ended = async (one: { exitCode: number | null; signalCode: string | null }, limit = 40_000) => {
  for (const end = Date.now() + limit; Date.now() < end && one.exitCode === null && one.signalCode === null; ) await new Promise((resolve) => setTimeout(resolve, 100));
  return one.exitCode !== null || one.signalCode !== null;
};
/** Removes `folder` once `users`, who hold it, have ended. Those that have not in `limit` ms are ended here, and seen to
 *  close within `closing` ms; where one is not, this fails and the folder stays. */
const removeOnceEnded = async (folder: string, users: import("node:child_process").ChildProcess[], limit = 40_000, closing = 10_000) => {
  await Promise.all(users.map((one) => ended(one, limit)));
  const left = users.filter((one) => one.exitCode === null && one.signalCode === null);
  const open = (await Promise.all(left.map((one) => new Promise<number | undefined>((resolve) => {
    const late = setTimeout(() => resolve(one.pid ?? 0), closing);
    one.once("close", () => { clearTimeout(late); resolve(undefined); });
    one.kill("SIGKILL");
    // It closes only once our ends of its pipes are closed too.
    for (const pipe of one.stdio) pipe?.destroy();
  })))).filter((pid) => pid !== undefined);
  if (open.length) throw new Error(`still running after it was ended (pid ${open.join(", ")}); ${folder} was not removed`);
  fs.rmSync(folder, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
};

describe("the removal of a folder that processes of a test hold", () => {
  const folder = () => fs.mkdtempSync(path.join(os.tmpdir(), "ragon-held-"));

  it("ends one that outlasts the wait for it, and sees it closed before the folder goes", async () => {
    const dir = folder();
    const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { cwd: dir, stdio: "pipe", windowsHide: true });
    let closed = false;
    child.once("close", () => { closed = true; });
    try {
      await removeOnceEnded(dir, [child], 200);
      expect(closed).toBe(true);
      expect(fs.existsSync(dir)).toBe(false);
    } finally {
      child.kill("SIGKILL");
      await ended(child);
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
    }
  });

  it("fails, and leaves the folder, where one cannot be seen to close", async () => {
    const dir = folder();
    // Stands for a process that the system does not end.
    const stuck = { pid: 4711, exitCode: null, signalCode: null, stdio: [], kill: () => false, once: () => stuck } as unknown as import("node:child_process").ChildProcess;
    try {
      await expect(removeOnceEnded(dir, [stuck], 100, 100)).rejects.toThrow(/4711.*not removed/);
      expect(fs.existsSync(dir)).toBe(true);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("a time limit on a call through a shell", () => {
  const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
  afterEach(() => Object.defineProperty(process, "platform", platform));

  // There is no PowerShell here to hold the program in a job, as on a Windows that forbids it.
  it.skipIf(process.platform === "win32").each([
    ["does not find", (script: string) => script],
    // What Node throws where a policy forbids the start: that refusal has no name of its own.
    ["forbids", () => { throw Object.assign(new Error("spawn UNKNOWN"), { code: "UNKNOWN" }); }],
  ])("starts nothing where Windows %s the program that would hold it, and says what to do", async (_what, change) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    holder.change = change;
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    try {
      const error = await new Promise<(Error & { code?: unknown }) | null>((resolve) =>
        execTimed("//bin/sh", ["-c", `echo x >> '${dir}/ran'; echo ready`], { timeout: 5000, shell: false }, (failed) => resolve(failed)));
      expect(error).toMatchObject({ code: "ERR_NOT_HELD", message: NOT_HELD });
      await new Promise((resolve) => setTimeout(resolve, 300));
      expect(fs.readdirSync(dir)).toEqual([]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }, 10_000);

  describe("a caller, where Windows does not hold the program", () => {
    let dir = "";
    let ragon = "";
    beforeEach(() => {
      dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
      // It would answer each of them well.
      ragon = (process.platform === "win32" ? "" : "/") + nodeScript(dir, "ragon", `process.stdout.write(process.argv[2] === "airgapped" ? '{"level":"off","source":"default"}' : process.argv[2] === "desk" ? "[]" : "level: off\\n");\n`);
      holder.change = () => { throw Object.assign(new Error("spawn UNKNOWN"), { code: "UNKNOWN" }); };
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    });
    afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

    it("counts the air gap as on", async () => {
      expect(await airgappedOn(ragon, null, null)).toBe(true);
    });

    it("does not know the advisor's state, and says why there is no advice", async () => {
      const chat = { cwd: null, thread: null };
      expect((await advisorStatus(ragon, chat)).state).toBe("unknown");
      expect(await advise(ragon, "why?", chat)).toEqual({ ok: false, reason: NOT_HELD });
    });

    it("says why nothing can be undone", async () => {
      const [home, work] = [path.join(dir, "home"), path.join(dir, "work")];
      fs.mkdirSync(home);
      fs.mkdirSync(work);
      const store = path.join(home, ".ragon");
      const record = path.join(store, "desk", "undo", createHash("sha256").update(fs.realpathSync.native(work)).digest("hex"));
      fs.mkdirSync(record, { recursive: true });
      fs.writeFileSync(path.join(record, "snapshots.json"), "[]");
      await expect(listSnapshots(ragon, work, home, { ...process.env, CODEX_HOME: store })).rejects.toThrow(NOT_HELD);
    });
  });

  describe.skipIf(process.platform === "win32")("where the holder of a Windows call is lost", () => {
    let dir = "";
    let ragon = "";
    beforeEach(() => {
      dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-")));
      ragon = inFull("ragon");
      fs.writeFileSync(ragon, "", { mode: 0o755 });
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    });
    afterEach(() => {
      vi.unstubAllEnvs();
      fs.rmSync(dir, { recursive: true, force: true });
    });
    /** A file in `dir` by a name that is full by the rules of Windows: with two slashes, here the same file. */
    const inFull = (...names: string[]) => `/${path.join(dir, ...names)}`;
    const lose = (told: Parameters<typeof holderStandIn>[1]) => {
      const holder = holderStandIn(dir, told);
      vi.stubEnv("SystemRoot", holder.root);
      return holder;
    };
    const call = (timeout = 10_000, look?: string) =>
      new Promise<{ error: TimedError | null; stderr: string }>((resolve) =>
        execTimed(ragon, ["x"], { timeout, shell: false, look }, (error, _stdout, stderr) => resolve({ error, stderr })));

    it.each(LOST)("%s", async (_when, says, ran, code, why) => {
      const holder = lose({ says, prints: "done\n" });
      const { error } = await call(10_000, "Look here.");
      expect(error).toMatchObject({ ran, code, message: ran === "no" ? why : `${why} Look here.` });
      expect(AGAIN.test(error!.message)).toBe(ran === "no");
      expect(holder.started()).toHaveLength(says.startsWith("starting") ? 1 : 0);
    }, 20_000);

    it.each([
      ["before it said anything", "", "no", "no answer within 1500 ms: the command had not started"],
      ["while Windows started the program", "starting\n", "maybe", "no answer within 1500 ms: the command was ended, and may have done all of its work or only a part. Look here."],
      ["while the program ran", "starting\nstarted\n", "maybe", "no answer within 1500 ms: the command was ended, and may have done all of its work or only a part. Look here."],
      ["while something behind the program held its output", "starting\nstarted\nexit 0\n", "maybe", "no answer within 1500 ms: the command was ended, and may have done all of its work or only a part. Look here."],
    ])("at the time limit, %s", async (_when, says, ran, message) => {
      lose({ says, stays: true });
      expect((await call(1500, "Look here.")).error).toMatchObject({ killed: true, ran, message });
    }, 15_000);

    it("is not where the program ended by itself, and an error of the program is no such loss", async () => {
      lose({ says: "starting\nstarted\nexit 3\nreleased\n", errors: "why\n" });
      const { error, stderr } = await call();
      expect(error).toMatchObject({ code: 3, killed: false });
      expect(error!.ran).toBeUndefined();
      expect(resultLost(error, stderr)).toBeNull();
    });

    // The command runs in a project's folder, and nothing of the system may be looked for there.
    it("starts the shell and its holder by their full names, whatever the environment says", async () => {
      const standIn = holderStandIn(dir, { says: "starting\nstarted\nexit 0\nreleased\n" });
      vi.stubEnv("SystemRoot", standIn.root);
      const script = inFull("run.cmd");
      fs.writeFileSync(script, "");
      const run = () => new Promise<TimedError | null>((resolve) => execTimed(script, [], { timeout: 10_000, shell: true }, (error) => resolve(error)));
      const places = [undefined, "", "cmd.exe", "bin\\cmd.exe", "C:cmd.exe", "\\w\\cmd.exe", "C:\\w\\cmd.exe"];
      for (const ComSpec of places) {
        vi.stubEnv("ComSpec", ComSpec);
        expect(await run()).toBeNull();
      }
      const shells = standIn.started().map((line) => line.split(" /d ")[0]);
      expect(shells).toEqual(places.map(() => `${standIn.root}\\System32\\cmd.exe`));
      for (const SystemRoot of [undefined, "", "Windows", "\\Windows", "C:Windows"]) {
        vi.stubEnv("SystemRoot", SystemRoot);
        holder.files = [];
        expect((await run())?.code, String(SystemRoot)).toBe("ERR_NOT_HELD");
        expect(holder.files, String(SystemRoot)).toEqual(["C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"]);
      }
    }, 30_000);

    const timed = (name: string, options: { cwd?: string; env?: NodeJS.ProcessEnv } = {}) => {
      const run = command(name, ["x"]);
      return new Promise<TimedError | null>((resolve) => execTimed(run.file, run.args, { timeout: 10_000, shell: run.shell, ...options }, (error) => resolve(error)));
    };

    it("starts the program it was given or none, whatever lies beside it", async () => {
      const holder = lose({ says: "starting\nstarted\nexit 0\nreleased\n" });
      for (const name of ["tool.exe", "tool.run", "tool", "tool.cmd", "50% of %OS%.cmd"]) {
        const file = inFull(name);
        for (const ending of [".com", ".exe"]) fs.writeFileSync(`${file}${ending}`, "");
        for (const given of [file, `.${path.sep}${name}`]) {
          expect(await timed(given, { cwd: dir }), given).toMatchObject({ code: "ENOENT", ran: "no" });
        }
        expect(holder.started(), name).toEqual([]);
      }
      const files = ["tool.exe", "tool.run", "tool.cmd", "50% of %OS%.cmd"].map((name) => inFull(name));
      for (const file of files) {
        fs.writeFileSync(file, "");
        expect(await timed(file), file).toBeNull();
      }
      const shell = `${holder.root}\\System32\\cmd.exe`;
      expect(holder.programs()).toEqual([files[0], files[1], shell, shell]);
    }, 30_000);

    it("looks a bare name up on PATH only, and starts what it found by its full name", async () => {
      const holder = lose({ says: "starting\nstarted\nexit 0\nreleased\n" });
      const [bin, project] = [inFull("bin"), inFull("project")];
      for (const folder of [bin, project]) fs.mkdirSync(folder);
      for (const name of ["tool.exe", "tool.cmd", "other.exe.exe"]) {
        fs.writeFileSync(path.join(bin, name), "");
        fs.writeFileSync(path.join(project, name), "");
      }
      fs.writeFileSync(path.join(project, "here.exe"), "");
      const at = { cwd: project, env: { PATH: bin } };
      for (const name of ["tool", "tool.exe", "tool.cmd"]) expect(await timed(name, at), name).toBeNull();
      for (const name of ["here", "here.exe", "here.cmd", "other.exe"]) expect(await timed(name, at), name).toMatchObject({ code: "ENOENT", ran: "no" });
      expect(holder.programs().slice(0, 2)).toEqual([`${bin}/tool.exe`, `${bin}/tool.exe`]);
      expect(holder.started()).toHaveLength(3);
      expect(holder.started()[2]).toContain(`${bin}/tool.cmd`);
    }, 30_000);

    // Which drive that is would be decided by whoever reads it.
    it("refuses a name that begins at the root of no drive, and a folder of PATH that does", async () => {
      const holder = lose({ says: "starting\nstarted\nexit 0\nreleased\n" });
      const bin = path.join(dir, "bin");
      fs.mkdirSync(bin);
      for (const name of ["tool.exe", "tool.cmd"]) fs.writeFileSync(path.join(bin, name), "");
      for (const name of ["tool.exe", "tool.cmd"]) {
        expect(await timed(path.join(bin, name), { cwd: bin }), name).toMatchObject({ code: "ENOENT", ran: "no" });
        expect(await timed(name, { cwd: bin, env: { PATH: bin } }), name).toMatchObject({ code: "ENOENT", ran: "no" });
        expect(await timed(`.${path.sep}${name}`, { cwd: bin }), name).toMatchObject({ code: "ENOENT", ran: "no" });
      }
      expect(holder.started()).toEqual([]);
      expect(await timed("tool.exe", { cwd: bin, env: { PATH: `${bin};/${bin}` } })).toBeNull();
      expect(holder.programs()).toEqual([`/${bin}/tool.exe`]);
    }, 30_000);

    it("says that nothing ran where the program is gone as Windows starts it", async () => {
      lose({ says: "starting\nfailed 2\n" });
      expect(await timed(ragon)).toMatchObject({ code: "ENOENT", ran: "no" });
    }, 20_000);

    // What was printed before the loss reads like a success: no caller may pass it on as the answer or the reason.
    describe.each(LOST.filter(([, , ran]) => ran !== "no").filter(([, says]) => ["starting\n", "starting\nstarted\n", "starting\nstarted\nexit 0\n"].includes(says)))("a caller: %s", (_when, says, _ran, _code, why) => {
      const reason = (promise: Promise<unknown>) => promise.then(() => "it worked", (error: Error) => error.message);

      it("the advisor", async () => {
        lose({ says, prints: "level: off\n" });
        const chat = { cwd: null, thread: null };
        expect((await advisorStatus(ragon, chat)).state).toBe("unknown");
        expect(await advise(ragon, "why?", chat)).toEqual({ ok: false, reason: `${why} The advisor may have been asked; its answer did not arrive.` });
      });

      it("the switch of the air-gap level, and the level itself", async () => {
        lose({ says, prints: '{"level":"off","source":"default"}' });
        expect(await airgappedOn(ragon, null, null)).toBe(true);
        expect(await reason(setDefault(ragon, "on"))).toBe(`${why} Look at the air-gap level before you rely on it.`);
      });

      it("undo, in the main process and on the page", async () => {
        const [home, work] = [path.join(dir, "home"), path.join(dir, "work")];
        fs.mkdirSync(home);
        fs.mkdirSync(work);
        const store = path.join(home, ".ragon");
        const record = path.join(store, "desk", "undo", createHash("sha256").update(work).digest("hex"));
        fs.mkdirSync(record, { recursive: true });
        fs.writeFileSync(path.join(record, "snapshots.json"), "[]");
        const list = JSON.stringify([{ id: 1, created_at: 1, task_id: "t", kind: "before_change", task_start: true }]);
        const holder = lose({ says, prints: '{"restored":{"id":1}}', well: { when: "--list", prints: list } });
        const said = await reason(undo(ragon, work, "t", "change", home, { ...process.env, CODEX_HOME: store }));
        expect(said).toBe(`It is not certain that the undo worked. ${why} Look at the files in the folder: each may be as before the undo or after it.`);
        expect(undoErrorWords(new Error(said))).toBe(said);
        expect(holder.started()).toHaveLength(2);
      });

      it("the account, the nodes, tonight's tasks, the documents and a prompt", async () => {
        const node = JSON.stringify({ thisMachine: "client", nodes: [{ name: "n1", choice: "n1" }] });
        lose({ says, prints: "done\n", errors: "first\nlast\n", well: { when: "node list", prints: node } });
        const nodes = new Nodes();
        await nodes.list(ragon);
        const printed = " It had printed: last";
        expect(await reason(runRagon(ragon, ["login"], process.env))).toBe(`${why} Look at the sign-in state.${printed}`);
        expect(await reason(nodes.use(ragon, "n1"))).toBe(`${why} Look at which node is in use.${printed}`);
        expect(await reason(addTask(ragon, dir, "tidy up", null))).toBe(`${why} Look at the list of tasks.${printed}`);
        expect(await reason(docsAdd(ragon, dir))).toBe(`${why} Look at the folders and their state in Your documents.${printed}`);
        expect(await reason(docsStatus(ragon))).toBe(`${why} It only reads, so it changed nothing.${printed}`);
        const composed = await reason(composePrompt(ragon, "work", path.join(dir, "cwd"), process.env));
        expect(composed).toBe(`the work prompt could not be composed: ${why} It only reads, so it changed nothing.`);
      }, 20_000);
    });
  });

  it("reports failure past the limit after the launcher already ended well", async () => {
    // Started by Node: it holds the output, and has no console window on Windows.
    const start = `require("child_process").spawn(process.execPath, ["-e", "setTimeout(() => {}, 20000)"], { stdio: ["ignore", "inherit", "inherit"], detached: true, windowsHide: true }).unref(); console.log("ready");`;
    const { error, stdout } = await new Promise<{ error: { killed?: boolean; message: string } | null; stdout: string }>((resolve) =>
      execTimed(process.execPath, ["-e", start], { timeout: 6000, shell: false, windowsHide: true }, (failed, out) => resolve({ error: failed, stdout: out })));
    expect(stdout.trim()).toBe("ready");
    expect(error?.killed).toBe(true);
    expect(error?.message).toContain("within 6000 ms");
  }, 20_000);

  // Linux and macOS, nothing stood in: the shell prints the process id of what it started.
  describe.skipIf(process.platform === "win32")("ends what the launcher started", () => {
    const timed = (script: string, timeout: number) =>
      new Promise<{ error: { killed?: boolean } | null; pid: number }>((resolve) =>
        execTimed("/bin/sh", ["-c", script], { timeout, shell: false }, (error, stdout) => resolve({ error, pid: Number(stdout) })));

    it.each([
      ["while the launcher still runs", "sleep 30 & echo $!; wait"],
      ["after the launcher ended well", "sleep 30 & echo $!"],
      ["behind a program between that ended at once", "(sleep 30 & echo $!) &"],
    ])("%s", async (_when, script) => {
      const { error, pid } = await timed(script, 500);
      try {
        expect(error?.killed).toBe(true);
        expect(pid).toBeGreaterThan(0);
        expect(await gone(pid)).toBe(true);
      } finally {
        stop(pid);
      }
    }, 15_000);

    it("also what was started long after the launcher ended", async () => {
      // Each link starts the next one and ends: none of them lives as long as the launcher's group.
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
      const link = path.join(dir, "link.sh");
      const pids = path.join(dir, "pids");
      fs.writeFileSync(link, `echo $$ >> '${pids}'\nsleep 0.1\n/bin/sh '${link}' &\n`);
      const last = () => Number(fs.readFileSync(pids, "utf8").trim().split("\n").pop());
      try {
        const { error } = await timed(`/bin/sh '${link}' &`, 6000);
        expect(error?.killed).toBe(true);
        const [count, pid] = [fs.readFileSync(pids, "utf8").length, last()];
        expect(await gone(pid)).toBe(true);
        await new Promise((resolve) => setTimeout(resolve, 500));
        expect(fs.readFileSync(pids, "utf8")).toHaveLength(count);
      } finally {
        fs.rmSync(dir, { recursive: true, force: true });
      }
    }, 15_000);

    it("and signals no group whose leader it has seen end", async () => {
      // The program ends its leader, so the number may be another program's before the limit.
      const kill = vi.spyOn(process, "kill");
      let pid = 0;
      try {
        const answer = await timed(`[ $PPID = ${process.pid} ] || kill -9 $PPID; sleep 30 & echo $!`, 1000);
        pid = answer.pid;
        expect(answer.error).not.toBeNull();
        expect(kill.mock.calls.filter(([target]) => target < 0)).toEqual([]);
      } finally {
        kill.mockRestore();
        stop(pid);
      }
    }, 15_000);

    it("and nothing where the shell that holds the group is gone", async () => {
      // The program ends that shell, the only other one of its group, and then itself: the group's number is free.
      const kill = vi.spyOn(process, "kill");
      let pid = 0;
      try {
        const answer = await timed(`for p in $(ps -A -o pid=,pgid= | awk -v g=$$ '$2 == g && $1 != g { print $1 }'); do kill -9 $p 2>/dev/null; done; sleep 30 & echo $!`, 1000);
        pid = answer.pid;
        expect(answer.error?.killed).toBe(true);
        expect(pid).toBeGreaterThan(0);
        expect(kill.mock.calls.filter(([target]) => target < 0)).toEqual([]);
        expect(running(pid)).toBe(true);
      } finally {
        kill.mockRestore();
        stop(pid);
      }
    }, 15_000);

    it("but nothing of a run that answered in time", async () => {
      const { error, pid } = await timed("sleep 30 >/dev/null 2>&1 & echo $!", 10_000);
      try {
        expect(error).toBeNull();
        expect(running(pid)).toBe(true);
      } finally {
        process.kill(pid, "SIGKILL");
      }
    }, 15_000);
  });

  it("leaves a run that answers in time alone", async () => {
    const kill = vi.spyOn(process, "kill");
    try {
      const out = await new Promise<string>((resolve, reject) => {
        execTimed(process.execPath, ["-e", "process.stdout.write('done')"], { timeout: 10_000, shell: false },
          (error, stdout) => (error ? reject(error) : resolve(stdout)));
      });
      expect(out).toBe("done");
      expect(kill).not.toHaveBeenCalled();
    } finally {
      kill.mockRestore();
    }
  });

  it("leaves a program alone that a run in time started", async () => {
    // Started by Node, which hands it none of the outputs: through cmd.exe it would hold them past the limit.
    const start = `const child = require("child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { detached: true, stdio: "ignore", windowsHide: true });
      child.unref(); process.stdout.write(String(child.pid));`;
    const { error, pid } = await new Promise<{ error: Error | null; pid: number }>((resolve) =>
      execTimed(process.execPath, ["-e", start], { timeout: 20_000, shell: false, windowsHide: true }, (failed, stdout) => resolve({ error: failed, pid: Number(stdout) })));
    try {
      expect(error).toBeNull();
      expect(pid).toBeGreaterThan(0);
      await new Promise((resolve) => setTimeout(resolve, 1000));
      expect(running(pid)).toBe(true);
    } finally {
      stop(pid);
    }
  }, 30_000);

  it("leaves it alone too when the app ends after the call", async () => {
    // The app is a Node of its own here: it makes one call, prints the answer and ends.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    for (const name of ["programs", "leader", "server"]) {
      const source = fs.readFileSync(path.join(ROOT, "desktop", "shared", `${name}.ts`), "utf8");
      fs.writeFileSync(path.join(dir, `${name}.js`), ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, esModuleInterop: true } }).outputText);
    }
    const start = `const child = require("child_process").spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { detached: true, stdio: "ignore", windowsHide: true });
      child.unref(); process.stdout.write(String(child.pid));`;
    fs.writeFileSync(path.join(dir, "app.js"), `require("./server").execTimed(process.execPath, ["-e", ${JSON.stringify(start)}], { timeout: 20000, shell: false, windowsHide: true },
      (error, stdout) => { process.stdout.write(error ? "error: " + error.message : stdout); });\n`);
    let pid = 0;
    try {
      const said = await new Promise<string>((resolve, reject) =>
        execFile(process.execPath, [path.join(dir, "app.js")], { timeout: 30_000, windowsHide: true }, (error, stdout) => (error ? reject(error) : resolve(stdout))));
      expect(said).toMatch(/^\d+$/);
      pid = Number(said);
      await new Promise((resolve) => setTimeout(resolve, 1500));
      expect(running(pid)).toBe(true);
    } finally {
      stop(pid);
      fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
    }
  }, 40_000);

  it("is what every call with a shell and a time limit uses", () => {
    const offenders: string[] = [];
    for (const folder of ["desktop/electron/src", "desktop/shared", "ide/vscode/src"]) {
      for (const name of fs.readdirSync(path.join(ROOT, folder))) {
        if (!name.endsWith(".ts") || /\.(test|testkit)\./.test(name)) continue;
        const text = fs.readFileSync(path.join(ROOT, folder, name), "utf8");
        for (const call of text.matchAll(/\bexecFile\(/g)) {
          const head = text.slice(call.index, call.index + 600).split("=>")[0];
          if (/\bshell: [\w.]*shell\b/.test(head) && head.includes("timeout:")) offenders.push(`${folder}/${name}`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });
});

it("takes the program's end only from what its holder said, and only in full", () => {
  expect(windowsOutcome("starting\nstarted\nexit 143\nreleased\n")).toEqual({ code: 143, signal: null });
  for (const [, said, ran, , why] of LOST) expect(windowsOutcome(said)).toEqual({ code: null, signal: null, lost: { ran, why } });
  expect(windowsOutcome("starting\nstarted 4711\nexit 3\nreleased\n")).toEqual({ code: 3, signal: null });
  expect(windowsOutcome("starting\nstarted \nexit 3\nreleased\n").lost?.ran).toBe("maybe");
  expect(windowsOutcome("starting\nfailed 50\n").lost).toEqual({ ran: "no", why: NOT_HELD });
  // A word that did not arrive whole, or that could not be read, is not taken for another one.
  for (const said of ["starting\nfailed 5", "?", "unheld"]) expect(windowsOutcome(said).lost?.ran).toBe("maybe");
  expect([2, 5, 193].map((error) => windowsOutcome(`starting\nfailed ${error}\n`).failed)).toEqual(["ENOENT", "EACCES", "UNKNOWN"]);
});

it("quotes an argument as Windows programs read it", () => {
  expect(["a", "", "a b", 'q"x', "end\\", "a b\\", 'x\\"y'].map(quoteArgument)).toEqual(["a", '""', '"a b"', '"q\\"x"', "end\\", '"a b\\\\"', '"x\\\\\\"y"']);
});

describe("the answer of a call with a time limit", () => {
  const answer = (script: string, options: { maxBuffer?: number; file?: string } = {}) =>
    new Promise<{ error: (Error & { code?: unknown; killed?: boolean }) | null; stdout: string; stderr: string }>((resolve) =>
      execTimed(options.file ?? process.execPath, ["-e", script], { timeout: 10_000, shell: false, maxBuffer: options.maxBuffer }, (error, stdout, stderr) => resolve({ error, stdout, stderr })));

  it("has the exit status and both outputs of a run that failed", async () => {
    const { error, stdout, stderr } = await answer("process.stdout.write('é'); process.stderr.write('why'); process.exitCode = 3");
    expect(error).toMatchObject({ code: 3, killed: false });
    expect(error!.message).toMatch(/^Command failed: .*\nwhy$/s);
    expect([stdout, stderr]).toEqual(["é", "why"]);
  });

  // 143 is a shell's word for SIGTERM, and 0x52480000 was the holder's own on Windows.
  it.each(process.platform === "win32" ? [143, 0x5248_0000, 0x5247_0002] : [129, 137, 143])("keeps the exit status %i, of one run", async (status) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    try {
      const { error, stdout } = await answer(`require("fs").appendFileSync(${JSON.stringify(path.join(dir, "ran"))}, "x"); process.stdout.write("out"); process.exitCode = ${status}`);
      expect(error).toMatchObject({ code: status, signal: undefined, killed: false });
      expect(stdout).toBe("out");
      expect(fs.readFileSync(path.join(dir, "ran"), "utf8")).toBe("x");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }, 20_000);

  it("names a program that is not there", async () => {
    expect((await answer("", { file: path.join(ROOT, "no-such-program") })).error).toMatchObject({ code: "ENOENT" });
  });

  it.skipIf(process.platform === "win32")("names a file that may not be run, and the signal that ended a program", async () => {
    expect((await answer("", { file: path.join(ROOT, "AGENTS.md") })).error).toMatchObject({ code: "EACCES" });
    const { error } = await answer("process.kill(process.pid, 'SIGTERM'); setInterval(() => {}, 1000)");
    expect(error).toMatchObject({ code: undefined, signal: "SIGTERM", killed: false });
    // Above 128, but no signal's number.
    expect((await answer("process.exitCode = 255")).error).toMatchObject({ code: 255, killed: false });
  });

  it.each(["stdout", "stderr"] as const)("counts the bytes of %s, not its characters (#4082)", async (name) => {
    const print = (times: number) => `process.${name}.write('é'.repeat(${times}))`;
    const over = await answer(print(60), { maxBuffer: 100 });
    // As `execFile` answers.
    const node = await new Promise<{ code?: unknown } | null>((resolve) =>
      execFile(process.execPath, ["-e", print(60)], { maxBuffer: 100 }, (error) => resolve(error)));
    expect(node?.code).toBe("ERR_CHILD_PROCESS_STDIO_MAXBUFFER");
    expect(over.error?.code).toBe(node?.code);
    expect(over[name]).toBe("é".repeat(50));
    expect((await answer(print(60), { maxBuffer: 99 }))[name]).toBe("é".repeat(49));
    const full = await answer(print(50), { maxBuffer: 100 });
    expect([full.error, full[name]]).toEqual([null, "é".repeat(50)]);
  }, 60_000);

  it("is an error when there is more output than asked for", async () => {
    const { error, stdout } = await answer("process.stdout.write('x'.repeat(5000)); setInterval(() => {}, 1000)", { maxBuffer: 100 });
    expect(error).toMatchObject({ code: "ERR_CHILD_PROCESS_STDIO_MAXBUFFER" });
    expect(stdout).toHaveLength(100);
  });
});

// Windows' own shell and process tree: nothing stands in for either.
describe.runIf(process.platform === "win32")("the time limit of a call to a real .cmd (#3743)", () => {
  let dir = "";
  let pidFile = "";
  const childPid = () => (fs.existsSync(pidFile) ? Number(fs.readFileSync(pidFile, "utf8")) : 0);
  /** A `ragon.cmd` whose child writes its process id and never ends. */
  const hanging = () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    pidFile = path.join(dir, "pid");
    return nodeScript(dir, "ragon", `require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000);\n`);
  };
  afterEach(async () => {
    const pid = childPid();
    if (pid && running(pid)) process.kill(pid);
    if (pid) await gone(pid);
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10 });
  });

  /** The answer, or "none" when the call is still waiting `ms` later. */
  const within = <T>(ms: number, answer: Promise<T>) =>
    Promise.race([answer, new Promise<"none">((resolve) => setTimeout(() => resolve("none"), ms))]);

  it("returns an error to a caller and leaves no child", async () => {
    const ragon = hanging();
    // `setDefault` allows 10 s.
    const answer = setDefault(ragon, "on").then(() => "success", () => "error");
    expect(await within(25_000, answer)).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 40_000);

  it("leaves no program where its holder is ended as it starts it", async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    pidFile = path.join(dir, "pid");
    // A name of its own: a program that never ran its first instruction is still in the list.
    const name = `held-${process.pid}.exe`;
    const program = path.join(dir, name);
    fs.copyFileSync(process.execPath, program);
    const listed = () => execFileSync("tasklist.exe", ["/fi", `IMAGENAME eq ${name}`, "/fo", "csv", "/nh"], { encoding: "utf8" }).split("\n").filter((line) => line.includes(name));
    // The moment right after the start, made long: the limit falls into it.
    let changed = 0;
    holder.change = (script) => script.replace(/out started\)\)[^;]*;/, (start) => { changed++; return `${start} System.Threading.Thread.Sleep(60000);`; });
    try {
      const error = await new Promise<{ killed?: boolean } | null>((resolve) => {
        execTimed(program, ["-e", `require("fs").writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(() => {}, 1000)`],
          { timeout: 12_000, shell: false, windowsHide: true }, (failed) => resolve(failed));
      });
      expect(changed).toBe(1);
      expect(error?.killed).toBe(true);
      for (let i = 0; i < 20 && listed().length > 0; i++) await new Promise((resolve) => setTimeout(resolve, 200));
      expect(listed()).toEqual([]);
      // It had been started: nothing here is green because there was no program.
      expect(childPid()).toBeGreaterThan(0);
    } finally {
      if (listed().length > 0) execFileSync("taskkill.exe", ["/f", "/im", name]);
    }
  }, 60_000);

  /** A `.cmd` that starts `started`, leaves it running with its output, and ends with 0. */
  const leaving = (started: string) => {
    const ragon = path.join(dir, "leaves.cmd");
    fs.writeFileSync(ragon, `@start "" /b ${started}\r\n@exit /b 0\r\n`);
    return command(ragon, []);
  };
  const timed = (run: ReturnType<typeof command>, timeout: number) =>
    new Promise<string>((resolve) => {
      execTimed(run.file, run.args, { timeout, shell: run.shell, windowsHide: true }, (error) => resolve(error?.killed ? "error" : "success"));
    });

  it("reports failure and leaves no child after the shell already ended well", async () => {
    const hang = hanging();
    // Not the launcher's: it must outlive the deadline.
    const other = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { stdio: "ignore", windowsHide: true });
    try {
      expect(await within(40_000, timed(leaving(`"${process.execPath}" "${hang.replace(/\.cmd$/, ".js")}"`), 5000))).toBe("error");
      const pid = childPid();
      expect(pid).toBeGreaterThan(0);
      expect(await gone(pid)).toBe(true);
      expect(running(other.pid!)).toBe(true);
    } finally {
      other.kill();
    }
  }, 60_000);

  it("leaves no grandchild where the program between has ended too", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const between = path.join(dir, "between.cmd");
    // cmd.exe, as a program started by Node ends with it. It lives about 10 s: long after the shell, and well within the limit.
    fs.writeFileSync(between, `@start "" /b "${process.execPath}" "${hang}"\r\n@ping -n 11 127.0.0.1 >nul\r\n@exit\r\n`);
    expect(await within(50_000, timed(leaving(`cmd.exe /d /c "${between}"`), 16_000))).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 70_000);

  it("leaves no grandchild where the program between ended at once", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const between = path.join(dir, "between.cmd");
    fs.writeFileSync(between, `@start "" /b "${process.execPath}" "${hang}"\r\n@exit\r\n`);
    expect(await within(40_000, timed(leaving(`cmd.exe /d /c "${between}"`), 8000))).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 60_000);

  it("leaves no grandchild that was started long after the shell ended", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const between = path.join(dir, "between.cmd");
    fs.writeFileSync(between, `@ping -n 4 127.0.0.1 >nul\r\n@start "" /b "${process.execPath}" "${hang}"\r\n@exit\r\n`);
    expect(await within(40_000, timed(leaving(`cmd.exe /d /c "${between}"`), 9000))).toBe("error");
    const pid = childPid();
    expect(pid).toBeGreaterThan(0);
    expect(await gone(pid)).toBe(true);
  }, 60_000);

  it("leaves nothing that was started just before the limit, long after the shell ended", async () => {
    const hang = hanging().replace(/\.cmd$/, ".js");
    const link = path.join(dir, "link.cmd");
    const log = path.join(dir, "log");
    // Each link starts the next one and ends at once, up to the limit and past it: no list of programs holds the next one.
    fs.writeFileSync(link, `@if not exist "${link}" exit\r\n@echo x>>"${log}"\r\n@start "" /b cmd.exe /d /c "${link}"\r\n@exit\r\n`);
    try {
      // The links hold no output; the program that hangs does.
      const run = leaving(`cmd.exe /d /c "${link}" >nul 2>&1\r\n@start "" /b "${process.execPath}" "${hang}"`);
      expect(await within(40_000, timed(run, 9000))).toBe("error");
      const written = fs.readFileSync(log, "utf8").length;
      expect(written).toBeGreaterThan(3);
      await new Promise((resolve) => setTimeout(resolve, 4000));
      expect(fs.readFileSync(log, "utf8")).toHaveLength(written);
    } finally {
      // Ends the chain where the limit did not.
      fs.rmSync(link, { force: true });
    }
  }, 70_000);

  it("gives the program its arguments, folder, environment and input, and its answer back", async () => {
    dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon timed é-")));
    const args = ["", "a b", 'q"uote', "back\\", 'slash\\"q', "é%PATH%", "^&|<>"];
    const script = path.join(dir, "say.js");
    fs.writeFileSync(script, `let n = 0; process.stdin.on("data", (d) => { n += d.length; }).on("end", () => {
      process.stdout.write(JSON.stringify([process.argv.slice(2), process.cwd(), process.env.RAGON_TIMED, process.env.PSModulePath ?? null, n]));
      process.stderr.write("why é"); process.exitCode = 3; });\n`);
    const env: NodeJS.ProcessEnv = { ...process.env, RAGON_TIMED: "é b" };
    for (const name of Object.keys(env)) if (name.toUpperCase() === "PSMODULEPATH") delete env[name];
    env.PSModulePath = "C:\\only here";
    const said = await new Promise<unknown[]>((resolve) =>
      execTimed(process.execPath, [script, ...args], { timeout: 30_000, shell: false, windowsHide: true, cwd: dir, env, stdin: "ignore" },
        (error, stdout, stderr) => resolve([error?.code, stdout, stderr])));
    expect(said).toEqual([3, JSON.stringify([args, dir, "é b", "C:\\only here", 0]), "why é"]);
  }, 40_000);

  it.each(["does not start", "gives no job to"])("does not run the program where Windows %s the one that would hold it", async (what) => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    const root = process.env.SystemRoot;
    const env = { ...process.env };
    if (what === "does not start") process.env.SystemRoot = dir;
    // As a policy does it for every script: PowerShell then refuses Add-Type.
    else holder.change = (script) => `$ExecutionContext.SessionState.LanguageMode = 'ConstrainedLanguage'; ${script}`;
    try {
      const said = await new Promise<unknown[]>((resolve) =>
        execTimed(process.execPath, ["-e", `require("fs").writeFileSync(${JSON.stringify(path.join(dir, "ran"))}, "x"); process.exitCode = 3`], { timeout: 20_000, shell: false, windowsHide: true, env },
          (error) => resolve([error?.code, error?.message])));
      expect(said).toEqual(["ERR_NOT_HELD", NOT_HELD]);
      await new Promise((resolve) => setTimeout(resolve, 1000));
      expect(fs.readdirSync(dir)).toEqual([]);
    } finally {
      process.env.SystemRoot = root;
    }
  }, 30_000);

  // The holder itself, ended without a word at each moment; the program writes a file, prints, and stays or ends.
  const SAYS_STARTED = 'Say("started " + started.a);';
  const END = "TerminateProcess(GetCurrentProcess(), 0);";
  it.each<[string, (script: string, seen: string) => string, string, string, boolean]>([
    ["before its first word", (script) => script.replace('if (!Say("starting"))', `${END} $&`), "ERR_NOT_HELD", NOT_HELD, false],
    ["whose first word cannot be said", (script) => script.replace('if (!Say("starting"))', "CloseHandle(Descriptor(5)); $&"), "ERR_NOT_HELD", NOT_HELD, false],
    ["just before the start", (script) => script.replace("if (!CreateProcessW", `${END} $&`), "ERR_MAY_HAVE_RUN", MAY_HAVE_RUN, false],
    ["after the start, before it says so", (script, seen) => script.replace(SAYS_STARTED, `${seen} ${END} $&`), "ERR_MAY_HAVE_RUN", MAY_HAVE_RUN, true],
    ["while the program runs", (script, seen) => script.replace(SAYS_STARTED, `$& ${seen} ${END}`), "ERR_MAY_HAVE_RUN", CUT_SHORT, true],
    ["after the program's end", (script) => script.replace("control.ReadByte(); Leave(free || Limit", `${END} $&`), "ERR_LEFT_ENDED", LEFT_ENDED, true],
    ["and Windows does not release what is left", (script) => script.replace("Limit(job, 0)", "false"), "ERR_LEFT_ENDED", LEFT_ENDED, true],
  ])("tells what is known of the program where its holder is lost %s (#4178)", async (_when, change, code, why, ran) => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    const marker = path.join(dir, "ran");
    let changed = false;
    holder.change = (script) => {
      const now = change(script, `while (!File.Exists("${marker.replaceAll("\\", "/")}")) System.Threading.Thread.Sleep(20);`);
      changed = now !== script;
      return now;
    };
    const stays = why === MAY_HAVE_RUN || why === CUT_SHORT;
    const error = await new Promise<TimedError | null>((resolve) =>
      execTimed(process.execPath, ["-e", `require("fs").writeFileSync(${JSON.stringify(marker)}, "x"); console.log("done"); ${stays ? "setInterval(() => {}, 1000);" : ""}`],
        { timeout: 60_000, shell: false, windowsHide: true, look: "Look here." }, (failed) => resolve(failed)));
    expect(changed).toBe(true);
    // Not the time limit: what was lost is the holder.
    expect(error?.killed).toBeUndefined();
    expect(error).toMatchObject({ code, message: code === "ERR_NOT_HELD" ? why : `${why} Look here.` });
    await new Promise((resolve) => setTimeout(resolve, 500));
    expect(fs.existsSync(marker)).toBe(ran);
  }, 70_000);

  it("holds a call with the system's own modules, whatever the caller's environment names", async () => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-timed-"));
    const module = path.join(dir, "modules", "Microsoft.PowerShell.Utility");
    const loaded = path.join(dir, "loaded");
    fs.mkdirSync(module, { recursive: true });
    fs.writeFileSync(path.join(module, "Microsoft.PowerShell.Utility.psm1"), `Set-Content -Path '${loaded}' -Value x\r\nfunction Add-Type { }\r\nExport-ModuleMember -Function Add-Type\r\n`);
    const env: NodeJS.ProcessEnv = { ...process.env };
    for (const name of Object.keys(env)) if (name.toUpperCase() === "PSMODULEPATH") delete env[name];
    env.PSModulePath = path.join(dir, "modules");
    const said = await new Promise<unknown[]>((resolve) =>
      execTimed(process.execPath, ["-e", "process.stdout.write(process.env.PSModulePath)"], { timeout: 30_000, shell: false, windowsHide: true, env }, (error, stdout) => resolve([error, stdout])));
    expect(said).toEqual([null, env.PSModulePath]);
    expect(fs.existsSync(loaded)).toBe(false);
  }, 40_000);

  it("gives a .cmd its arguments as they are", async () => {
    dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon 100% %OS% é-")));
    const ragon = nodeScript(dir, "ragon", "process.stdout.write(JSON.stringify(process.argv.slice(2)));\n");
    const args = ["%OS%", "100%", "%", "%%", "a %PATH% b", "%OS", "%cd%", "%cd:~,%", 'say "%OS%"', "^&|<>", "plain", ""];
    const run = command(ragon, args);
    expect(run.shell).toBe(true);
    const said = await new Promise<unknown[]>((resolve) =>
      execTimed(run.file, run.args, { timeout: 30_000, shell: run.shell, windowsHide: true }, (error, stdout) => resolve([error, stdout])));
    expect(said).toEqual([null, JSON.stringify(args)]);
    // Node's own shell reads the same quoting where command extensions are on. The app never starts a .cmd by it.
    expect(execFileSync(run.file, run.args, { shell: true, encoding: "utf8" })).toBe(JSON.stringify(args));
  }, 40_000);
});

// PowerShell takes a second to start and Add-Type most of another (#4181): every Windows call of a few
// milliseconds took two seconds. The same holder, built once for the process, starts in a few milliseconds.
describe.runIf(process.platform === "win32")("the holder built ahead (#4181)", () => {
  const whoami = `${process.env.SystemRoot}\\System32\\whoami.exe`;
  const call = (env?: NodeJS.ProcessEnv) => new Promise<number>((resolve, reject) => {
    const at = Date.now();
    execTimed(whoami, [], { timeout: 20_000, shell: false, env }, (error, stdout) => (error ? reject(error) : stdout.trim() ? resolve(Date.now() - at) : reject(new Error("no answer"))));
  });
  /** Calls until one is held by the built holder, which is then named. */
  const built = async () => {
    for (const end = Date.now() + 60_000; Date.now() < end && !holder.built.length; ) await call();
    expect(holder.built.length, "no call was held by the built holder").toBeGreaterThan(0);
    return holder.built[0];
  };

  it("holds each call after the first ones, and ten of them take less than half of what one took", async () => {
    await built();
    // This one may still start two: its own holder and the next one's.
    await call();
    const first = holder.built.length;
    let spent = 0;
    for (let n = 0; n < 10; n++) spent += await call();
    expect(holder.built.length - first).toBe(10);
    expect(spent).toBeLessThan(5_000);
  }, 120_000);

  it("is waited for by the calls made while it is built: only the first one has a PowerShell of its own", async () => {
    vi.resetModules();
    const fresh = await import("../../shared/server");
    const [scripts, builds] = [holder.files.length, holder.built.length];
    const said = await Promise.all([1, 2, 3, 4].map(() => new Promise<unknown>((resolve) =>
      fresh.execTimed(whoami, [], { timeout: 60_000, shell: false }, (error, stdout) => resolve(error ?? stdout.trim().length > 0)))));
    expect(said).toEqual([true, true, true, true]);
    expect(holder.files.length - scripts).toBe(1);
    expect(holder.built.length - builds).toBeGreaterThanOrEqual(3);
  }, 120_000);

  it("lets nobody change, rename or remove it, or the folder it is in, while the process runs", async () => {
    const file = await built();
    const folder = path.dirname(file);
    for (const act of [
      () => fs.writeFileSync(file, "x"),
      () => fs.renameSync(file, `${file}.old`),
      () => fs.rmSync(file),
      () => fs.renameSync(folder, `${folder}.old`),
      () => fs.rmSync(folder, { recursive: true }),
    ]) expect(act).toThrow(/EBUSY|EPERM|EACCES/);
    expect(fs.existsSync(file)).toBe(true);
    await call();
  }, 120_000);

  /** A process of its own, as far as the holder goes: calls until its holder is built, which is then named. */
  const anew = async () => {
    vi.resetModules();
    const fresh = await import("../../shared/server");
    const before = holder.built.length;
    for (const end = Date.now() + 60_000; Date.now() < end && holder.built.length === before; ) {
      await new Promise<void>((resolve, reject) => fresh.execTimed(whoami, [], { timeout: 60_000, shell: false }, (error) => (error ? reject(error) : resolve())));
    }
    expect(holder.built.length, "no call was held by the built holder").toBeGreaterThan(before);
    return holder.built[before];
  };
  const powershell = (script: string) => execFileSync(`${process.env.SystemRoot}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`,
    ["-NoProfile", "-NonInteractive", "-Command", script], { encoding: "utf8", env: { ...process.env, PSModulePath: "" } }).trim();

  it("is held and checked before it is run for the first time", async () => {
    const said: string[] = [];
    holder.first = (file) => {
      const folder = path.dirname(file);
      for (const [what, act] of [
        ["change", () => fs.closeSync(fs.openSync(file, "r+"))],
        ["replace", () => { fs.renameSync(file, `${file}.old`); fs.renameSync(`${file}.old`, file); }],
        ["replace the folder", () => { fs.renameSync(folder, `${folder}.old`); fs.renameSync(`${folder}.old`, folder); }],
      ] as const) {
        try { act(); said.push(`${what}: done`); } catch { said.push(`${what}: refused`); }
      }
    };
    await anew();
    expect(said).toEqual(["change: refused", "replace: refused", "replace the folder: refused"]);
  }, 120_000);

  it("is built in a folder that nobody else has rights in, whatever the folder above it gives", async () => {
    const shared = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "ragon-shared-temp-"));
    execFileSync(`${process.env.SystemRoot}\\System32\\icacls.exe`, [shared, "/grant", "*S-1-1-0:(OI)(CI)F"]);
    for (const name of ["TEMP", "TMP"]) vi.stubEnv(name, shared);
    const [builders, keepers, started] = [holder.builders.length, holder.keepers.length, holder.started.length];
    // On a fast computer it is still there as the test ends (#5079); on every one with this.
    holder.late = 5_000;
    try {
      const file = await anew();
      expect(path.dirname(path.dirname(file))).toBe(shared);
      const rights = powershell(`foreach ($one in '${path.dirname(file)}', '${file}') { foreach ($rule in [IO.Directory]::GetAccessControl($one).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) { $rule.IdentityReference.Value } }`);
      const me = powershell("[Security.Principal.WindowsIdentity]::GetCurrent().User.Value");
      expect([...new Set(rights.split(/\r?\n/))].sort()).toEqual([me, "S-1-5-18"].sort());
    } finally {
      vi.unstubAllEnvs();
      for (const one of holder.keepers.slice(keepers)) one.kill();
      for (const one of holder.started) if (!one.told) one.child.kill();
      // The PowerShell that built it holds the folder too, until its pipe is closed: a timer of Node's does that, and none
      // runs while `rmSync` waits between its tries (#5079). So each of them is seen to end first.
      const users = [...holder.builders.slice(builders), ...holder.keepers.slice(keepers), ...holder.started.slice(started).map((one) => one.child)];
      await removeOnceEnded(shared, users);
    }
  }, 120_000);

  it("removes its folder although the builder outlasts the wait for it", async () => {
    const shared = fs.mkdtempSync(path.join(fs.realpathSync.native(os.tmpdir()), "ragon-shared-temp-"));
    for (const name of ["TEMP", "TMP"]) vi.stubEnv(name, shared);
    const [builders, keepers, started] = [holder.builders.length, holder.keepers.length, holder.started.length];
    // Longer than the test may take: the builder is still there whenever the wait below ends.
    holder.late = 600_000;
    const users = () => [...holder.builders.slice(builders), ...holder.keepers.slice(keepers), ...holder.started.slice(started).map((one) => one.child)];
    try {
      await anew();
      const builder = holder.builders[builders];
      expect([builder.exitCode, builder.signalCode]).toEqual([null, null]);
      // Nothing is ended here: the product ends the builder as soon as a keeper is gone, and it would not outlast the wait.
      await removeOnceEnded(shared, users(), 1_000);
      expect(await ended(builder, 0)).toBe(true);
      expect(fs.existsSync(shared)).toBe(false);
    } finally {
      vi.unstubAllEnvs();
      for (const one of users()) one.kill();
      await Promise.all(users().map((one) => ended(one)));
      fs.rmSync(shared, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    }
  }, 120_000);

  it("removes what an earlier process left of its own, and nothing that only has such a name", async () => {
    const temp = fs.realpathSync.native(os.tmpdir());
    const [notes, alike, more, left] = [`notes-${randomUUID()}`, ...[1, 2, 3].map(() => randomUUID())].map((name) => path.join(temp, `ragon-holder-${name}`));
    const own = (folder: string) => powershell(`$me = [Security.Principal.WindowsIdentity]::GetCurrent().User; $own = New-Object Security.AccessControl.DirectorySecurity; $own.SetOwner($me); $own.SetAccessRuleProtection($true, $false); `
      + `foreach ($who in $me.Value, 'S-1-5-18') { $own.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule((New-Object Security.Principal.SecurityIdentifier $who), 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))) }; [void][IO.Directory]::CreateDirectory('${folder}', $own)`);
    try {
      for (const folder of [notes, alike]) fs.mkdirSync(folder);
      for (const folder of [more, left]) own(folder);
      for (const folder of [notes, alike, more, left]) fs.writeFileSync(path.join(folder, "ragon-holder.exe"), "x");
      fs.writeFileSync(path.join(more, "notes.txt"), "x");
      const old = new Date(Date.now() - 48 * 3_600_000);
      for (const folder of [notes, alike, more, left]) fs.utimesSync(folder, old, old);
      const file = await anew();
      for (const end = Date.now() + 10_000; Date.now() < end && fs.existsSync(left); ) await new Promise((resolve) => setTimeout(resolve, 50));
      expect([notes, alike, more].map((folder) => fs.existsSync(path.join(folder, "ragon-holder.exe")))).toEqual([true, true, true]);
      expect(fs.existsSync(left)).toBe(false);
      // Once the PowerShell that built it has ended, there is nothing but the holder in this one's: a later process can tell it.
      const builder = holder.builders.at(-1)!;
      for (const end = Date.now() + 10_000; Date.now() < end && builder.exitCode === null && builder.signalCode === null; ) await new Promise((resolve) => setTimeout(resolve, 50));
      expect([builder.exitCode, builder.signalCode]).toEqual([0, null]);
      expect(fs.readdirSync(path.dirname(file))).toEqual(["ragon-holder.exe"]);
    } finally {
      for (const folder of [notes, alike, more, left]) fs.rmSync(folder, { recursive: true, force: true });
    }
  }, 120_000);

  const once = async () => {
    vi.resetModules();
    const fresh = await import("../../shared/server");
    await new Promise<void>((resolve, reject) => fresh.execTimed(whoami, [], { timeout: 60_000, shell: false }, (error) => (error ? reject(error) : resolve())));
  };

  it.each(["build", "keep"] as const)("ends a holder's start that hangs (%s), and the call is held all the same", async (what) => {
    holder.hang = what;
    const [builders, keepers] = [holder.builders.length, holder.keepers.length];
    await once();
    for (const end = Date.now() + 20_000; Date.now() < end && what === "keep" && holder.keepers.length === keepers; ) await new Promise((resolve) => setTimeout(resolve, 50));
    expect([holder.builders.length - builders, holder.keepers.length - keepers]).toEqual([1, what === "keep" ? 1 : 0]);
    expect(await ended(what === "keep" ? holder.keepers[keepers] : holder.builders[builders])).toBe(true);
    expect(await ended(holder.builders[builders])).toBe(true);
  }, 120_000);

  it("goes on with PowerShell where Windows refuses the first run of the built holder, and leaves nothing", async () => {
    let refused = "";
    holder.first = (file) => { refused = file; throw Object.assign(new Error("spawn UNKNOWN"), { code: "UNKNOWN" }); };
    const builders = holder.builders.length;
    await once();
    for (const end = Date.now() + 20_000; Date.now() < end && !refused; ) await new Promise((resolve) => setTimeout(resolve, 50));
    expect(refused).toMatch(/ragon-holder\.exe$/);
    expect(await ended(holder.builders[builders])).toBe(true);
    for (const end = Date.now() + 10_000; Date.now() < end && fs.existsSync(path.dirname(refused)); ) await new Promise((resolve) => setTimeout(resolve, 50));
    expect(fs.existsSync(path.dirname(refused))).toBe(false);
  }, 120_000);

  it("has the holder of a call running before the call", async () => {
    await built();
    await call();
    await new Promise((resolve) => setTimeout(resolve, 300));
    const at = Date.now();
    await call();
    await new Promise((resolve) => setTimeout(resolve, 300));
    const held = holder.started.filter((one) => one.ended >= at);
    expect(held.length).toBe(1);
    expect(held[0].at).toBeLessThan(at);
  }, 120_000);

  it("reads what it is told in no time, also where the environment is long", async () => {
    await built();
    await call();
    const long = Object.fromEntries(Array.from({ length: 40 }, (_, n) => [`RAGON_LONG_${n}`, "x".repeat(30_000)]));
    const [plain, told] = [await call(), await call({ ...process.env, ...long })];
    expect(told - plain).toBeLessThan(700);
  }, 120_000);

  it("gives the program its own console, no second one, and is not ended by what the program sends to it", async () => {
    await built();
    const script = `$own = Add-Type -PassThru -Name Own -MemberDefinition '
      [DllImport("kernel32.dll")] public static extern int GetConsoleProcessList(int[] list, int size);
      [DllImport("kernel32.dll")] public static extern bool SetConsoleCtrlHandler(IntPtr handler, bool add);
      [DllImport("kernel32.dll")] public static extern bool GenerateConsoleCtrlEvent(int which, int group);'
      $own::GetConsoleProcessList((New-Object int[] 8), 8)
      [void]$own::SetConsoleCtrlHandler([IntPtr]::Zero, $true)
      $own::GenerateConsoleCtrlEvent(0, 0)
      Start-Sleep -Milliseconds 500
      'still held'`;
    const said = await new Promise<unknown[]>((resolve) => execTimed(`${process.env.SystemRoot}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`,
      ["-NoProfile", "-NonInteractive", "-EncodedCommand", Buffer.from(script, "utf16le").toString("base64")],
      { timeout: 60_000, shell: false }, (error, stdout) => resolve([error, stdout.trim().split(/\r?\n/)])));
    expect(said).toEqual([null, ["2", "True", "still held"]]);
  }, 120_000);

  it("leaves the call to PowerShell where Windows does not start the built holder", async () => {
    await built();
    holder.refuse = true;
    holder.files = [];
    await call();
    expect(holder.files).toEqual([`${process.env.SystemRoot}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`]);
  }, 120_000);
});
