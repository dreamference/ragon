import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import fsPromises from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { recordFlushes } from "./flush-record.testkit";
import { gitEnv } from "./git";
import { dismiss, enabled, interrupted, receive, send } from "./handoff";
import { insights } from "./insights";
import { fixtureGitArgs } from "./test-git";

// What git is asked, in order: each question is a program to start.
const runs = vi.hoisted(() => [] as string[][]);
vi.mock("../../shared/server", async (original) => {
  const real = await original<typeof import("../../shared/server")>();
  const runProgram: typeof real.runProgram = (file, args, options, callback) => {
    runs.push([...args]);
    real.runProgram(file, args, options, callback);
  };
  return { ...real, runProgram };
});

// For the cases that hand over and take back a whole chat, each with dozens of Git commands one after another: 14,632 ms
// of the 20 s they had, on GitHub's Intel Mac (#2285).
const WHOLE_HANDOFF = 60_000;

// A git that fails the way a timed-out or broken git does: only for the commands a test names.
const gitFault = vi.hoisted(() => ({ failing: null as ((args: string[]) => boolean) | null }));
vi.mock("./git", async (original) => {
  const real = await original<typeof import("./git")>();
  return {
    ...real,
    git: (cwd: string, args: string[], ...rest: unknown[]) =>
      gitFault.failing?.(args) ? Promise.reject(new real.GitError("Synthetic git failure", 128)) : (real.git as (...all: unknown[]) => Promise<string>)(cwd, args, ...rest),
  };
});

const cleanup: string[] = [];
const run = (cwd: string, ...args: string[]) => execFileSync("git", fixtureGitArgs(args), { cwd, encoding: "utf8", env: gitEnv() }).trim();
const write = (dir: string, name: string, data: string | Buffer) => fs.writeFileSync(path.join(dir, name), data);

function cleanFixtures(roots: string[]) {
  for (const root of roots.splice(0)) fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}

afterEach(() => cleanFixtures(cleanup));

/** Turns the upkeep off in the repository itself too: the handoff under test starts Git there on its own. */
function withoutUpkeep(repo: string) {
  for (const setting of ["maintenance.auto=false", "gc.auto=0"]) run(repo, "config", ...setting.split("="));
}

function setup(roots = cleanup) {
  // `native`: Windows may give the temporary folder by its short name (RUNNER~1), and the app names the long one.
  const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-handoff-test-")));
  roots.push(root);
  const seed = path.join(root, "origin");
  fs.mkdirSync(seed);
  run(seed, "init", "-q", "-b", "main");
  withoutUpkeep(seed);
  run(seed, "config", "user.name", "Handoff Test");
  run(seed, "config", "user.email", "handoff@example.invalid");
  fs.mkdirSync(path.join(seed, "app"));
  fs.mkdirSync(path.join(seed, "other"));
  write(seed, "app/code.txt", "original\n");
  write(seed, "other/code.txt", "other folder\n");
  run(seed, "add", ".");
  run(seed, "commit", "-qm", "Initial project");
  const checkouts = ["source", "destination"].map((name) => {
    run(root, "clone", "-q", "--no-local", seed, name);
    const checkout = path.join(root, name);
    withoutUpkeep(checkout);
    run(checkout, "config", "user.name", "Handoff Test");
    run(checkout, "config", "user.email", "handoff@example.invalid");
    return checkout;
  });
  const a = checkouts[0];
  const b = checkouts[1];
  return { root, a, b, subA: path.join(a, "app"), subB: path.join(b, "app"), file: path.join(root, "chat.ragon-handoff") };
}

function appServer(root: string, name: string, cwd: string, active = false) {
  const home = path.join(root, name);
  const sessions = path.join(home, "sessions");
  fs.mkdirSync(sessions, { recursive: true });
  write(home, "config.toml", "[features]\nremote_sessions = true\n");
  const calls: string[] = [];
  let id: string = randomUUID();
  let activeTurn = active;
  let archived = false;
  let refuse: (() => { error: { message: string } }) | null = null;
  let history = path.join(sessions, "rollout-2026-01-01T00-00-00-" + id + ".jsonl");
  const append = (message: string) => fs.appendFileSync(history, JSON.stringify({ message }) + "\n");
  fs.writeFileSync(history, JSON.stringify({ type: "session_meta", payload: { id, cwd } }) + "\n");
  append("First prompt");

  const request = async (method: string, args: unknown) => {
    const params = args as { threadId?: string; turnId?: string; cwd?: string; message?: string };
    calls.push(method);
    switch (method) {
      case "thread/read":
        expect(params.threadId).toBe(id);
        return { result: { thread: { id, path: history, cwd, ephemeral: false, status: { type: activeTurn ? "active" : "idle" },
          turns: [{ id: "running-turn", status: activeTurn ? "inProgress" : "completed" }] } } };
      case "turn/interrupt":
        expect(params).toEqual({ threadId: id, turnId: "running-turn" });
        activeTurn = false;
        append("Turn interrupted");
        return { result: {} };
      case "turn/start":
        expect(params.threadId).toBe(id);
        expect(params.cwd).toBe(cwd);
        expect(archived).toBe(false);
        append(params.message!);
        return { result: {} };
      case "thread/archive":
        expect(params.threadId).toBe(id);
        archived = true;
        return { result: {} };
      case "thread/resume": {
        if (refuse) return refuse();
        expect(params.cwd).toBe(cwd);
        id = params.threadId!;
        const found = fs.readdirSync(sessions, { recursive: true, encoding: "utf8" }).find((file) => file.endsWith("-" + id + ".jsonl"));
        history = path.join(sessions, found!);
        archived = false;
        return { result: { thread: { id } } };
      }
      default:
        throw new Error("Unexpected RPC " + method);
    }
  };
  return {
    home, request, calls, id: () => id, archived: () => archived,
    history: () => fs.readFileSync(history, "utf8").trim().split("\n").slice(1).map((line) => JSON.parse(line).message),
    /** Refuses the resume, or never answers in time, after `meanwhile` did what a person does in the checkout while it is asked for. */
    refuseResume: (meanwhile: () => void = () => undefined, timeLimit = false) => {
      refuse = () => {
        meanwhile();
        if (timeLimit) throw new Error("Synthetic time limit");
        return { error: { message: "Synthetic resume failure" } };
      };
    },
  };
}

describe("a handoff the app was closed in", () => {
  const never = () => new Promise<never>(() => undefined);

  // Stop at the operation where the app closes, however long the Git commands took.
  function interruption() {
    let entered!: () => void;
    const reached = new Promise<void>((resolve) => { entered = resolve; });
    const pause = vi.fn(() => { entered(); return never(); });
    return { reached, pause };
  }

  it("tells the next start, until it is dismissed, where the local and the incoming changes are", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    write(subA, "code.txt", "incoming\n");
    await send(source.home, source.request, source.id(), subA, file);
    expect(await interrupted(source.home)).toEqual([]);

    // The app ends while the import waits for its chat to resume: nothing of `receive` runs after that.
    const { reached, pause } = interruption();
    await Promise.race([reached, receive(destination.home, pause, subB, file)]);
    expect(pause).toHaveBeenCalledOnce();
    const told = await interrupted(destination.home);
    expect(told).toHaveLength(1);
    for (const part of ["Ragon closed in the middle of a chat handoff", b, run(a, "rev-parse", "HEAD").slice(0, 12), "(main)", file]) expect(told[0].text).toContain(part);
    // The window is closed and opened again before Dismiss, and after it.
    expect(await interrupted(destination.home)).toEqual(told);
    await dismiss(destination.home, told[0].id);
    expect(await interrupted(destination.home)).toEqual([]);
    expect(fs.existsSync(path.join(destination.home, told[0].id))).toBe(false);
    expect(fs.readdirSync(destination.home).filter((name) => name.startsWith("handoff-"))).toEqual([]);
  });

  it("names the stash that holds the pending changes when the file was not saved yet", async () => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA);
    write(subA, "code.txt", "pending\n");
    const { reached, pause } = interruption();
    const rename = vi.spyOn(fsPromises, "rename").mockImplementation(pause);
    try {
      await Promise.race([reached, send(source.home, source.request, source.id(), subA, file)]);
      expect(rename).toHaveBeenCalledOnce();
    } finally {
      rename.mockRestore();
    }
    const [{ text: told }] = await interrupted(source.home);
    const stash = /Ragon handoff [0-9a-f-]{36}/.exec(told)![0];
    expect(run(a, "stash", "list")).toContain(stash);
    expect(run(a, "status", "--porcelain")).toBe("");
    for (const part of [a, file]) expect(told).toContain(part);
  });

  it("tells it also when the quit ended the server first, and the import was taken back in time", async () => {
    const { root, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    write(subA, "code.txt", "incoming\n");
    await send(source.home, source.request, source.id(), subA, file);
    vi.resetModules(); // A process of its own: closing is said once, for good.
    const app = await import("./handoff");
    destination.refuseResume(() => app.appCloses());
    await expect(app.receive(destination.home, destination.request, subB, file)).rejects.toThrow("Synthetic resume failure");
    expect(run(b, "status", "--porcelain")).toBe("");
    expect(await interrupted(destination.home)).toHaveLength(1);
  });

  it("has nothing to tell after a handoff that ended, well or not", async () => {
    const { root, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    await send(source.home, source.request, source.id(), subA, file);
    destination.refuseResume();
    await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("Synthetic resume failure");
    for (const { home } of [source, destination]) expect(await interrupted(home)).toEqual([]);
  });

  it("dismisses one notice at a time, any of them twice, and takes away nothing else", async () => {
    const { root } = setup();
    const home = path.join(root, "home");
    for (const name of ["handoff-a", "handoff-b", "handoff-c", "sessions", "other/handoff-d"]) fs.mkdirSync(path.join(home, name), { recursive: true });
    for (const name of ["handoff-a", "handoff-b", "sessions", "other/handoff-d"]) write(home, name + "/interrupted.txt", name);
    const told = [{ id: "handoff-a", text: "handoff-a" }, { id: "handoff-b", text: "handoff-b" }];
    const sorted = async () => (await interrupted(home)).sort((x, y) => x.id.localeCompare(y.id));
    expect(await sorted()).toEqual(told);
    await dismiss(home, "handoff-a");
    await dismiss(home, "handoff-a");
    expect(await sorted()).toEqual([told[1]]);
    for (const id of ["sessions", "", ".", "..", "other/handoff-d", "handoff-c/../sessions", "handoff-c\\..\\sessions", "handoff-", undefined]) {
      await expect(dismiss(home, id as string)).rejects.toThrow("not a handoff notice");
    }
    // A folder without a notice is not one's to dismiss.
    await dismiss(home, "handoff-c");
    expect(fs.readdirSync(home).sort()).toEqual(["handoff-b", "handoff-c", "other", "sessions"]);
  });
});

describe("cross-computer chat handoff", () => {
  it("has the handoff, and the chat it brings, on the disk when it says so (#6353)", async () => {
    const { root, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    const watch = recordFlushes();
    try {
      await send(source.home, source.request, source.id(), subA, file);
      const id = await receive(destination.home, destination.request, subB, file);
      const sessions = path.join(destination.home, "sessions");
      const history = (fs.readdirSync(sessions, { recursive: true }) as string[]).find((name) => name.endsWith(`-${id}.jsonl`))!;
      watch.expectDurable(path.join(sessions, history));
      watch.expectDurable(file);
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("has the folders of a received chat's day on the disk too (#6353)", async () => {
    const { root, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    await send(source.home, source.request, source.id(), subA, file);
    const watch = recordFlushes();
    try {
      const id = await receive(destination.home, destination.request, subB, file);
      const sessions = path.join(destination.home, "sessions");
      const history = (fs.readdirSync(sessions, { recursive: true }) as string[]).find((name) => name.endsWith(`-${id}.jsonl`))!;
      watch.expectFoldersDurable(path.join(sessions, history));
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("puts the folders of a received chat's day on the disk also when another app made them (#6353)", async () => {
    const { root, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    await send(source.home, source.request, source.id(), subA, file);
    const sessions = path.join(destination.home, "sessions");
    // Also tomorrow's, should midnight come in between.
    for (const day of [new Date(), new Date(Date.now() + 24 * 3600 * 1000)]) {
      const [month, date] = [day.getMonth() + 1, day.getDate()].map((part) => String(part).padStart(2, "0"));
      fs.mkdirSync(path.join(sessions, String(day.getFullYear()), month, date), { recursive: true });
    }
    const watch = recordFlushes();
    try {
      const id = await receive(destination.home, destination.request, subB, file);
      const history = (fs.readdirSync(sessions, { recursive: true }) as string[]).find((name) => name.endsWith(`-${id}.jsonl`))!;
      watch.expectWayDurable(path.join(sessions, history), destination.home);
    } finally {
      vi.restoreAllMocks();
    }
  });

  it.skipIf(process.platform === "win32")("publishes no chat whose name the disk did not take (#6353)", async () => {
    const { root, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    await send(source.home, source.request, source.id(), subA, file);
    const sessions = path.join(destination.home, "sessions");
    const histories = () => (fs.readdirSync(sessions, { recursive: true }) as string[]).filter((name) => name.endsWith(".jsonl"));
    const before = histories();
    const open = fsPromises.open.bind(fsPromises);
    const fault = vi.spyOn(fsPromises, "open").mockImplementation(async (...args) => {
      const handle = await open(...args);
      if (String(args[0]).startsWith(sessions) && histories().length > before.length) {
        handle.sync = () => Promise.reject(Object.assign(new Error("i/o error"), { code: "EIO" }));
      }
      return handle;
    });
    try {
      await expect(receive(destination.home, destination.request, subB, file)).rejects.toMatchObject({ code: "EIO" });
    } finally {
      fault.mockRestore();
    }
    expect(histories()).toEqual(before);
  });

  it("counts a received chat on its local import day (bug #5809)", async () => {
    const { root, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    await send(source.home, source.request, source.id(), subA, file);
    const initialId = destination.id();
    const received = new Date("2026-01-02T07:55:00Z");
    vi.stubEnv("TZ", "Etc/GMT+8");
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(received);
    try {
      expect(received.getHours()).toBe(23);
      const id = await receive(destination.home, destination.request, subB, file);
      const sessions = path.join(destination.home, "sessions");
      fs.unlinkSync(path.join(sessions, `rollout-2026-01-01T00-00-00-${initialId}.jsonl`));
      const relative = fs.readdirSync(sessions, { recursive: true, encoding: "utf8" })
        .find((entry) => entry.endsWith(`-${id}.jsonl`))!;
      const rollout = path.join(sessions, relative);
      const finished = new Date(received.getTime() + 10 * 60_000);
      fs.utimesSync(rollout, finished, finished);
      const stats = insights(destination.home, finished.getTime());
      expect(stats.longestSession?.minutes).toBe(10);
      expect(stats.peakDay?.day).toBe("2026-01-01");
      expect(path.dirname(relative)).toBe(path.join("2026", "01", "01"));
    } finally {
      vi.useRealTimers();
      vi.unstubAllEnvs();
    }
  });

  it("failed_import_does_not_publish_partial_rollout (bug #5621)", async () => {
    const { root, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    write(subA, "code.txt", "incoming\n");
    await send(source.home, source.request, source.id(), subA, file);
    const sessions = path.join(destination.home, "sessions");
    const histories = () => fs.readdirSync(sessions, { recursive: true, encoding: "utf8" })
      .filter((name) => fs.statSync(path.join(sessions, name)).isFile());
    const before = histories();
    const writeFile = fsPromises.writeFile.bind(fsPromises);
    const fault = vi.spyOn(fsPromises, "writeFile").mockImplementation(async (...args) => {
      const [target, data, options] = args;
      if (!String(target).startsWith(sessions + path.sep)) return writeFile(...args);
      await writeFile(target, String(data).slice(0, 8), options);
      throw Object.assign(new Error("No space left"), { code: "ENOSPC" });
    });
    try {
      await expect(receive(destination.home, destination.request, subB, file))
        .rejects.toMatchObject({ code: "ENOSPC" });
    } finally {
      fault.mockRestore();
    }
    expect(histories()).toEqual(before);
    expect(run(b, "status", "--porcelain")).toBe("");
    expect(destination.calls).not.toContain("thread/resume");
    expect(await receive(destination.home, destination.request, subB, file)).toBe(destination.id());
  });

  it("round trips a running chat, its local branch, staged and unstaged diff, and binary changes", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA, true);
    const destination = appServer(root, "home-b", subB);
    run(a, "switch", "-qc", "experiment");
    write(subA, "committed.txt", "local commit\n");
    run(a, "add", ".");
    run(a, "commit", "-qm", "Unpublished commit");
    write(subA, "code.txt", "stage one\n");
    run(a, "add", ".");
    write(subA, "code.txt", "working copy\n");
    const binary = Buffer.from([0, 0xff, 0x10]);
    write(subA, "image.bin", binary);

    expect(await enabled(source.home)).toBe(true);
    await send(source.home, source.request, source.id(), subA, file);
    expect(source.calls).toEqual(["thread/read", "turn/interrupt", "thread/read", "thread/archive"]);
    expect(source.archived()).toBe(true);
    expect(run(a, "status", "--porcelain")).toBe("");
    expect(run(a, "stash", "list")).toContain("Ragon handoff");
    expect(await receive(destination.home, destination.request, subB, file)).toBe(destination.id());
    expect(destination.history()).toEqual(["First prompt", "Turn interrupted"]);
    expect(run(b, "branch", "--show-current")).toBe("experiment");
    expect(run(b, "rev-parse", "HEAD")).toBe(run(a, "rev-parse", "HEAD"));
    expect(run(b, "diff", "--cached")).toContain("+stage one");
    expect(run(b, "diff")).toContain("+working copy");
    expect(fs.readFileSync(path.join(subB, "image.bin"))).toEqual(binary);

    await destination.request("turn/start", { threadId: destination.id(), cwd: subB, message: "Resumed on destination" });
    run(b, "commit", "-qm", "Commit staged work");
    write(subB, "code.txt", "returned with more changes\n");
    await send(destination.home, destination.request, destination.id(), subB, file);
    expect(await receive(source.home, source.request, subA, file)).toBe(source.id());
    expect(source.history()).toEqual(["First prompt", "Turn interrupted", "Resumed on destination"]);
    expect(run(a, "branch", "--show-current")).toBe("experiment");
    expect(run(a, "rev-parse", "HEAD")).toBe(run(b, "rev-parse", "HEAD"));
    expect(run(a, "diff")).toContain("+returned with more changes");
    expect(fs.readFileSync(path.join(subA, "image.bin"))).toEqual(binary);
  }, WHOLE_HANDOFF);

  it.skipIf(process.platform === "win32")("sends the repository whose folder's name ends with a space, not the one beside it (dreamference/ragon-tracker#3874)", async () => {
    const { root, a, file } = setup();
    const spaced = `${a} `;
    fs.cpSync(a, spaced, { recursive: true });
    write(a, "app/code.txt", "beside it\n");
    write(spaced, "app/code.txt", "in it\n");
    const sub = path.join(spaced, "app");
    const source = appServer(root, "home-a", sub);
    await send(source.home, source.request, source.id(), sub, file);
    expect(run(spaced, "stash", "list")).toContain("Ragon handoff");
    expect(run(a, "stash", "list")).toBe("");
    expect(fs.readFileSync(path.join(a, "app/code.txt"), "utf8")).toBe("beside it\n");
  });

  it.each(["merge", "rebase", "cherry-pick", "revert"])("refuses a resolved but uncommitted %s and keeps its state", async (operation) => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA);
    const change = (content: string, message: string) => {
      write(subA, "code.txt", content);
      run(a, "commit", "-qam", message);
    };
    run(a, "switch", "-qc", "other");
    change("theirs\n", "Theirs");
    run(a, "switch", "-q", "main");
    change("ours\n", "Ours");
    if (operation === "revert") change("later\n", "Later");
    const args = operation === "revert" ? ["HEAD~1"] : ["other"];
    expect(() => run(a, operation, ...args)).toThrow();
    write(subA, "code.txt", "resolved\n");
    run(a, "add", "app/code.txt");
    const marker = { merge: "MERGE_HEAD", rebase: "rebase-merge", "cherry-pick": "CHERRY_PICK_HEAD", revert: "REVERT_HEAD" }[operation]!;

    await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow(`Finish or abort the ${operation}`);

    expect(fs.existsSync(path.resolve(a, run(a, "rev-parse", "--git-path", marker)))).toBe(true);
    expect(run(a, "status", "--porcelain")).toBe("M  app/code.txt");
    expect(run(a, "stash", "list")).toBe("");
    expect(fs.existsSync(file)).toBe(false);
  });

  it("excludes the wrong subfolder and a different origin before touching Git or chat history", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    write(subA, "code.txt", "pending\n");
    await send(source.home, source.request, source.id(), subA, file);
    const head = run(b, "rev-parse", "HEAD");
    await expect(receive(destination.home, destination.request, path.join(b, "other"), file)).rejects.toThrow("same project subfolder");
    run(b, "remote", "set-url", "origin", path.join(root, "different-origin"));
    await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("same repository");
    expect(destination.calls).toEqual([]);
    expect(run(b, "rev-parse", "HEAD")).toBe(head);
    expect(run(b, "status", "--porcelain")).toBe("");
    expect(run(a, "stash", "list")).toContain("Ragon handoff");
  });

  it("refuses to send in the middle of a bisect, which no handoff file carries", async () => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA);
    run(a, "bisect", "start");
    await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow("Finish or abort the bisect in this project");
    expect(source.archived()).toBe(false);
    expect(fs.existsSync(file)).toBe(false);
  });

  it.each<[string, string, (a: string) => void]>([
    ["an unfinished merge", "Finish or abort the merge", (a) => {
      run(a, "switch", "-qc", "side");
      write(a, "app/code.txt", "side\n");
      run(a, "commit", "-qam", "Side");
      run(a, "switch", "-q", "main");
      write(a, "app/code.txt", "main\n");
      run(a, "commit", "-qam", "Main");
      expect(() => run(a, "merge", "side")).toThrow();
    }],
    ["no commit", "Commit the initial project files", (a) => { run(a, "switch", "-q", "--orphan", "empty"); fs.mkdirSync(path.join(a, "app"), { recursive: true }); }],
    ["a folder that is not committed", "Commit the project subfolder", (a) => { run(a, "rm", "-rq", "--cached", "app"); run(a, "commit", "-qm", "Without it"); }],
  ])("does not stop a running turn for a checkout with %s", async (_name, refusal, arrange) => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA, true);
    arrange(a);
    await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow(refusal);
    expect(source.calls).not.toContain("turn/interrupt");
    expect(source.history()).toEqual(["First prompt"]);
  });

  it.each<[string, (module: string) => void]>([
    ["a changed file", (module) => write(module, "code.txt", "changed\n")],
    ["a new file", (module) => write(module, "new.txt", "new\n")],
    ["a changed file on top of a commit of its own", (module) => {
      write(module, "code.txt", "committed\n");
      run(module, "-c", "user.name=Handoff Test", "-c", "user.email=handoff@example.invalid", "commit", "-qam", "Moved on");
      write(module, "code.txt", "changed\n");
    }],
  ])("does not stop a running turn, nor hand off, while a submodule holds %s", async (_name, change) => {
    const { root, a, subA, file } = setup();
    const library = path.join(root, "library");
    fs.mkdirSync(library);
    run(library, "init", "-q", "-b", "main");
    write(library, "code.txt", "library\n");
    run(library, "add", ".");
    run(library, "-c", "user.name=Handoff Test", "-c", "user.email=handoff@example.invalid", "commit", "-qm", "Library");
    run(a, "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", library, "library");
    run(a, "commit", "-qm", "Library");
    change(path.join(a, "library"));
    const source = appServer(root, "home-a", subA, true);
    await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow("Save pending changes in submodules");
    expect(source.calls).not.toContain("turn/interrupt");
    expect(fs.existsSync(file)).toBe(false);
  });

  it("looks again after the running turn stopped: what it left unfinished is refused too", async () => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA, true);
    const request = async (method: string, params: unknown) => {
      if (method === "turn/interrupt") run(a, "bisect", "start");
      return source.request(method, params);
    };
    await expect(send(source.home, request, source.id(), subA, file)).rejects.toThrow("Finish or abort the bisect");
    expect(fs.existsSync(file)).toBe(false);
  });

  it("refuses to receive into a checkout in the middle of a bisect or a rebase, and leaves it so", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    const original = fs.readFileSync(path.join(subB, "code.txt"), "utf8");
    expect(original).toMatch(/^original\r?\n$/);
    const expected = original.replace("original", "incoming");
    run(a, "switch", "-qc", "topic");
    write(subA, "code.txt", "incoming\n");
    await send(source.home, source.request, source.id(), subA, file);
    const look = () => [run(b, "rev-parse", "HEAD"), run(b, "status", "--porcelain=v2", "--branch"), run(b, "for-each-ref")];
    const refused = async (operation: string) => {
      expect(run(b, "status", "--porcelain")).toBe("");
      const before = look();
      await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow(`Finish or abort the ${operation} in the destination checkout`);
      expect(look()).toEqual(before);
      expect(destination.calls).toEqual([]);
      expect(fs.readdirSync(destination.home).filter((name) => name.startsWith("handoff-"))).toEqual([]);
    };
    run(b, "bisect", "start");
    await refused("bisect");
    run(b, "bisect", "reset");
    // A rebase that stops at a clean commit, as `edit` and `break` do.
    run(b, "commit", "-q", "--allow-empty", "-m", "Second");
    expect(() => run(b, "rebase", "-q", "--force-rebase", "--exec", "exit 1", "HEAD~1")).toThrow();
    await refused("rebase");
    run(b, "rebase", "--abort");
    await receive(destination.home, destination.request, subB, file);
    expect(fs.readFileSync(path.join(subB, "code.txt"), "utf8")).toBe(expected);
  });

  /** The file system cannot say whether `marker` is there: a disk error, or a folder it may not look into. */
  const unreadable = (marker: string) => {
    const failing = (real: (...args: any[]) => Promise<any>) => async (...args: any[]) => {
      if (path.basename(String(args[0])) === marker) throw Object.assign(new Error("Synthetic read error"), { code: "EIO" });
      return real(...args);
    };
    for (const method of ["stat", "lstat"] as const) {
      const real = fsPromises[method] as (...args: any[]) => Promise<any>;
      vi.spyOn(fsPromises, method).mockImplementation(failing(real) as never);
    }
  };

  it("asks git once, at each look, where the state of an unfinished operation is, and finds it in a linked worktree too", async () => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA);
    write(subA, "code.txt", "pending\n");
    runs.length = 0;
    await send(source.home, source.request, source.id(), subA, file);
    // Before the running turn is stopped, and after it.
    expect(runs.filter((args) => args.some((arg) => /^--(?:absolute-)?git-(?:path|dir)$/.test(arg)))).toHaveLength(2);

    const linked = path.join(root, "linked");
    run(a, "worktree", "add", "-q", "-b", "linked", linked);
    run(linked, "bisect", "start");
    const other = appServer(root, "home-linked", path.join(linked, "app"));
    await expect(send(other.home, other.request, other.id(), path.join(linked, "app"), path.join(root, "linked.ragon-handoff"))).rejects.toThrow("Finish or abort the bisect");
  });

  it.each(["MERGE_HEAD", "BISECT_LOG"])("refuses to send, before it stops a running turn, when it cannot tell whether %s is there", async (marker) => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA, true);
    write(subA, "code.txt", "pending\n");
    unreadable(marker);
    try {
      await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow("Synthetic read error");
    } finally {
      vi.restoreAllMocks();
    }
    expect(source.calls).toEqual([]);
    expect(source.history()).toEqual(["First prompt"]);
    expect(run(a, "status", "--porcelain")).toBe("M app/code.txt");
    expect(run(a, "stash", "list")).toBe("");
    expect(fs.existsSync(file)).toBe(false);
  });

  it.each(["MERGE_HEAD", "BISECT_LOG"])("refuses to receive, and changes nothing, when it cannot tell whether %s is there", async (marker) => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    run(a, "switch", "-qc", "topic");
    write(subA, "code.txt", "incoming\n");
    await send(source.home, source.request, source.id(), subA, file);
    const look = () => [run(b, "rev-parse", "HEAD"), run(b, "status", "--porcelain=v2", "--branch"), run(b, "for-each-ref")];
    const before = look();
    unreadable(marker);
    try {
      await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("Synthetic read error");
    } finally {
      vi.restoreAllMocks();
    }
    expect(look()).toEqual(before);
    expect(destination.calls).toEqual([]);
    expect(fs.readdirSync(destination.home).filter((name) => name.startsWith("handoff-"))).toEqual([]);
  });

  it("takes nothing out after a failed resume when it cannot tell whether a file the handoff removed is there again", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    write(a, "other/gone.txt", "to be removed\n");
    run(a, "add", ".");
    run(a, "commit", "-qm", "Shared commit");
    run(b, "pull", "-q", a, "main");
    run(a, "rm", "-q", "other/gone.txt");
    run(a, "commit", "-qm", "Without it");
    write(subA, "code.txt", "incoming\n");
    const sent = run(a, "rev-parse", "HEAD");
    await send(source.home, source.request, source.id(), subA, file);
    destination.refuseResume(() => unreadable("gone.txt"));
    try {
      await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("without losing work saved there meanwhile");
    } finally {
      vi.restoreAllMocks();
    }
    expect(run(b, "rev-parse", "HEAD")).toBe(sent);
    expect(fs.existsSync(path.join(b, "other/gone.txt"))).toBe(false);
  });

  it("refuses a chat that is not saved any more once its running turn stopped, though it names a history file", async () => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA, true);
    write(subA, "code.txt", "pending\n");
    let reads = 0;
    const request = async (method: string, params: unknown) => {
      const reply = await source.request(method, params);
      if (method === "thread/read" && ++reads === 2) (reply as { result: { thread: { ephemeral: boolean } } }).result.thread.ephemeral = true;
      return reply;
    };
    await expect(send(source.home, request, source.id(), subA, file)).rejects.toThrow("This chat has no saved history to hand off.");
    expect(reads).toBe(2);
    expect(source.archived()).toBe(false);
    expect(run(a, "stash", "list")).toBe("");
    expect(fs.existsSync(file)).toBe(false);
  });

  it("restores the original branch and checkout if resuming the imported history fails", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    run(a, "switch", "-qc", "incoming");
    write(subA, "code.txt", "pending\n");
    write(subA, "new.txt", "untracked\n");
    await send(source.home, source.request, source.id(), subA, file);
    destination.refuseResume();
    await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("Synthetic resume failure");
    expect(run(b, "branch", "--show-current")).toBe("main");
    expect(run(b, "status", "--porcelain")).toBe("");
    expect(run(b, "branch", "--list", "incoming")).toBe("");
    expect(fs.existsSync(file)).toBe(true);
    // The history installed for the refused resume is gone; only the server's own chat remains.
    const saved = fs.readdirSync(path.join(destination.home, "sessions"), { recursive: true, encoding: "utf8" });
    expect(saved.filter((entry) => entry.endsWith(".jsonl"))).toHaveLength(1);
  });

  describe.each([
    { shape: "a new branch with pending changes", fresh: true },
    { shape: "commits only, on the branch both have", fresh: false },
  ])("when the resume fails after importing $shape", ({ fresh }) => {
    // Refusal and timeout each run a complete Git fixture. Give each its own test budget.
    const failures = [
      { outcome: "resume refused", timeLimit: false },
      { outcome: "resume timed out", timeLimit: true },
    ];
    /** A handoff received by a server that refuses the chat after `meanwhile`; the checkout, and how it ended. */
    async function failed(meanwhile: (b: string) => void, timeLimit = false, start: (b: string) => void = () => undefined) {
      const { root, a, b, subA, subB, file } = setup();
      const source = appServer(root, "home-a", subA);
      const destination = appServer(root, "home-b", subB);
      if (fresh) run(a, "switch", "-qc", "incoming");
      write(a, "app/gone.txt", "to be removed\n");
      run(a, "add", ".");
      run(a, "commit", "-qm", "Shared commit");
      run(b, "pull", "-q", a, fresh ? "incoming" : "main");
      run(a, "rm", "-q", "app/gone.txt");
      write(subA, "code.txt", "committed on the source\n");
      write(a, ".gitignore", "gone.txt\n");
      run(a, "add", ".");
      run(a, "commit", "-qm", "Source commit");
      if (fresh) {
        write(subA, "code.txt", "staged on the source\n");
        run(a, "add", ".");
        write(subA, "code.txt", "pending on the source\n");
        write(subA, "new.txt", "untracked on the source\n");
      }
      await send(source.home, source.request, source.id(), subA, file);
      start(b);
      const before = run(b, "rev-parse", "HEAD");
      destination.refuseResume(() => meanwhile(b), timeLimit);
      const error = await receive(destination.home, destination.request, subB, file).then(() => "", (reason: Error) => reason.message);
      return { b, before, error, sent: run(a, "rev-parse", "HEAD") };
    }
    const text = (b: string, name: string) => fs.readFileSync(path.join(b, name), "utf8");
    /** A file Git wrote: Git for Windows writes CRLF (core.autocrlf), which is the user's setting and stays in force. */
    const fromGit = (b: string, name: string) => text(b, name).replaceAll("\r\n", "\n");

    it.each([
      { work: "nothing", meanwhile: () => undefined, status: "", saved: {}, staged: {} },
      { work: "a file saved", meanwhile: (b: string) => write(b, "other/code.txt", "B\n"),
        status: "M other/code.txt", saved: { "other/code.txt": "B\n" }, staged: { "other/code.txt": "other folder" } },
      { work: "a file staged", meanwhile: (b: string) => { write(b, "other/code.txt", "A\n"); run(b, "add", "other/code.txt"); },
        status: "M  other/code.txt", saved: { "other/code.txt": "A\n" }, staged: { "other/code.txt": "A" } },
      { work: "a file staged and then edited again",
        meanwhile: (b: string) => { write(b, "other/code.txt", "A\n"); run(b, "add", "other/code.txt"); write(b, "other/code.txt", "B\n"); },
        status: "MM other/code.txt", saved: { "other/code.txt": "B\n" }, staged: { "other/code.txt": "A" } },
      { work: "a new file", meanwhile: (b: string) => write(b, "other/note.txt", "B\n"),
        status: "?? other/note.txt", saved: { "other/note.txt": "B\n" }, staged: {} },
      { work: "a new file staged and then edited again",
        meanwhile: (b: string) => { write(b, "other/note.txt", "A\n"); run(b, "add", "other/note.txt"); write(b, "other/note.txt", "B\n"); },
        status: "AM other/note.txt", saved: { "other/note.txt": "B\n" }, staged: { "other/note.txt": "A" } },
      { work: "a file removed", meanwhile: (b: string) => { run(b, "rm", "-q", "other/code.txt"); },
        status: "D  other/code.txt", saved: {}, staged: {} },
    ].flatMap((work) => failures.map((failure) => ({ ...work, ...failure }))))(
      "keeps $work, and takes the import out ($outcome)", async ({ meanwhile, status, saved, staged, timeLimit }) => {
        const { b, before, error } = await failed(meanwhile, timeLimit);
        expect(error).toBe(timeLimit ? "Synthetic time limit" : "Synthetic resume failure");
        expect(run(b, "branch", "--show-current")).toBe("main");
        expect(run(b, "rev-parse", "HEAD")).toBe(before);
        expect(run(b, "branch", "--list", "incoming")).toBe("");
        expect(run(b, "status", "--porcelain")).toBe(status.trim());
        for (const [name, content] of Object.entries(saved)) expect(text(b, name)).toBe(content);
        for (const [name, content] of Object.entries(staged)) expect(run(b, "show", ":" + name)).toBe(content);
        expect([fromGit(b, "app/code.txt"), fromGit(b, "app/gone.txt"), fs.existsSync(path.join(b, "app/new.txt"))]).toEqual(["original\n", "to be removed\n", false]);
      }, WHOLE_HANDOFF);

    it.each([
      { work: "saved again", meanwhile: (b: string) => write(b, "app/code.txt", "B\n"), saved: { "app/code.txt": "B\n" }, staged: {} },
      { work: "staged again",
        meanwhile: (b: string) => { write(b, "app/code.txt", "A\n"); run(b, "add", "app/code.txt"); write(b, "app/code.txt", fresh ? "pending on the source\n" : "committed on the source\n"); },
        saved: {}, staged: { "app/code.txt": "A" } },
      { work: "removed by it and there again", meanwhile: (b: string) => write(b, "app/gone.txt", "B\n"), saved: { "app/gone.txt": "B\n" }, staged: {} },
      { work: "deleted", meanwhile: (b: string) => fs.rmSync(path.join(b, "app/code.txt")), saved: { "app/code.txt": null }, staged: {} },
      { work: "deleted, and another file staged and then edited again",
        meanwhile: (b: string) => {
          fs.rmSync(path.join(b, "app/code.txt"));
          write(b, "other/code.txt", "A\n");
          run(b, "add", "other/code.txt");
          write(b, "other/code.txt", "B\n");
        },
        saved: { "app/code.txt": null, "other/code.txt": "B\n" }, staged: { "other/code.txt": "A" } },
      { work: "deleted with its folder", meanwhile: (b: string) => fs.rmSync(path.join(b, "app"), { recursive: true }),
        saved: { "app/code.txt": null, ...(fresh ? { "app/new.txt": null } : {}) }, staged: {} },
      ...(fresh ? [{ work: "staged with everything else", meanwhile: (b: string) => { run(b, "add", "."); }, saved: {}, staged: { "app/code.txt": "pending on the source" } }] : []),
      ...(fresh ? [{ work: "new and saved again", meanwhile: (b: string) => write(b, "app/new.txt", "B\n"), saved: { "app/new.txt": "B\n" }, staged: {} }] : []),
    ].flatMap((work) => failures.map((failure) => ({ ...work, ...failure }))))(
      "takes nothing out when a handed-off file was $work ($outcome)", async ({ meanwhile, saved, staged, timeLimit }) => {
        const { b, sent, error } = await failed(meanwhile, timeLimit);
        expect(error).toContain("without losing work saved there meanwhile");
        const imported = fresh ? { "app/code.txt": "pending on the source\n", "app/new.txt": "untracked on the source\n" } : { "app/code.txt": "committed on the source\n" };
        const files: Record<string, string | null | undefined> = { ...imported, ...saved };
        for (const [name, content] of Object.entries(files)) {
          expect(fs.existsSync(path.join(b, name)) ? (name in saved ? text : fromGit)(b, name) : null).toBe(content);
        }
        for (const [name, content] of Object.entries(staged)) expect(run(b, "show", ":" + name)).toBe(content);
        expect(run(b, "rev-parse", "HEAD")).toBe(sent);
        expect(run(b, "branch", "--show-current")).toBe(fresh ? "incoming" : "main");
      }, WHOLE_HANDOFF);

    it("takes nothing out when a handed-off file was saved in the second of the import, with the same size", async () => {
      const saved = fresh ? "PENDING on the source\n" : "COMMITTED on the source\n";
      const { b, error } = await failed((checkout) => {
        const file = path.join(checkout, "app/code.txt");
        const { atime, mtime } = fs.statSync(file);
        write(checkout, "app/code.txt", saved);
        fs.utimesSync(file, atime, mtime);
        // The app-server takes longer than that second to answer.
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 1100);
      }, false, (checkout) => {
        run(checkout, "config", "core.trustctime", "false");
        run(checkout, "config", "core.checkStat", "minimal");
      });
      expect(error).toContain("without losing work saved there meanwhile");
      expect(text(b, "app/code.txt")).toBe(saved);
    }, WHOLE_HANDOFF);

    it("takes nothing out when a commit was made", async () => {
      const { b, sent, error } = await failed((checkout) => {
        write(checkout, "other/code.txt", "B\n");
        run(checkout, "commit", "-qm", "Destination commit", "--", "other/code.txt");
      });
      expect(error).toContain("without losing work saved there meanwhile");
      expect(run(b, "log", "-1", "--format=%s %P")).toBe("Destination commit " + sent);
    }, WHOLE_HANDOFF);

    it("takes nothing out when the person switched to another branch", async () => {
      const { b, sent, error } = await failed((checkout) => run(checkout, "switch", "-qc", "elsewhere"));
      expect(error).toContain("without losing work saved there meanwhile");
      expect([run(b, "branch", "--show-current"), run(b, "rev-parse", "HEAD")]).toEqual(["elsewhere", sent]);
    }, WHOLE_HANDOFF);

    it.runIf(fresh)("takes nothing out when the branch to go back to moved", async () => {
      const { b, sent, error } = await failed((checkout) => run(checkout, "update-ref", "refs/heads/main", "HEAD"));
      expect(error).toContain("without losing work saved there meanwhile");
      expect([run(b, "branch", "--show-current"), run(b, "rev-parse", "main")]).toEqual(["incoming", sent]);
    }, WHOLE_HANDOFF);

    it("goes back to a checkout without a branch", async () => {
      const { b, before, error } = await failed((checkout) => write(checkout, "other/code.txt", "B\n"), false, (checkout) => run(checkout, "switch", "-q", "--detach"));
      expect(error).toBe("Synthetic resume failure");
      expect([run(b, "branch", "--show-current"), run(b, "rev-parse", "HEAD"), run(b, "rev-parse", "main")]).toEqual(["", before, before]);
      expect(run(b, "status", "--porcelain")).toBe("M other/code.txt");
    }, WHOLE_HANDOFF);
  });

  // Every state a file can be in here while the app-server is asked, for every way a handoff can touch it:
  // what the index holds and what the folder holds, each as the import left it, changed, or deleted.
  // Either all of it is taken back but the person's changes, or nothing moves and the error says so.
  describe.each([{ failure: "refused" }, { failure: "timed out" }])("after a resume that $failure", ({ failure }) => {
    const FILES = {
      "other/code.txt": "a file the handoff does not touch",
      "other/note.txt": "a file neither side has",
      "app/code.txt": "a file it changed",
      "app/gone.txt": "a file it removed",
      "app/added.txt": "a file it added",
      "app/new.txt": "an untracked file it brought",
      "app/index.txt": "a file it changed in the index only",
    };
    const states = ["left", "changed", "deleted"].flatMap((index) => ["left", "changed", "deleted"].map((folder) => ({ index, folder })));
    describe.each([true, false].flatMap((pending) => Object.entries(FILES).map(([name, role]) => ({ pending, name, role }))))(
      "loses no state of $role (pending changes: $pending)", ({ pending, name }) => {
        const roots: string[] = [];
        let fixture: ReturnType<typeof setup>;
        afterAll(() => cleanFixtures(roots));
        beforeAll(async () => {
          fixture = setup(roots);
          const { root, a, b, subA, file } = fixture;
          const source = appServer(root, "home-a", subA);
          write(a, "app/gone.txt", "to be removed\n");
          write(a, "app/index.txt", "same in the folder\n");
          run(a, "add", ".");
          run(a, "commit", "-qm", "Shared commit");
          run(b, "pull", "-q", a, "main");
          run(a, "switch", "-qc", "incoming");
          run(a, "rm", "-q", "app/gone.txt");
          write(a, "app/code.txt", "committed on the source\n");
          write(a, "app/added.txt", "added on the source\n");
          run(a, "add", ".");
          run(a, "commit", "-qm", "Source commit");
          if (pending) {
            write(a, "app/code.txt", "staged on the source\n");
            write(a, "app/index.txt", "staged on the source\n");
            run(a, "add", ".");
            write(a, "app/code.txt", "pending on the source\n");
            write(a, "app/index.txt", "same in the folder\n");
            write(a, "app/new.txt", "untracked on the source\n");
          }
          await send(source.home, source.request, source.id(), subA, file);
        }, 60_000);

        // Each checkout has its own Vitest deadline, including the real receive and rollback.
        it.each(states)("index $index, folder $folder", async ({ index, folder }) => {
          const { root, b, file } = fixture;
          const state = `${index}-${folder}`;
          const checkout = path.join(root, "copy-" + state);
          fs.cpSync(b, checkout, { recursive: true });
          const at = path.join(checkout, name);
          const destination = appServer(root, "home-" + state, path.join(checkout, "app"));
          const look = () => ({
            branch: run(checkout, "branch", "--show-current") + " " + run(checkout, "rev-parse", "HEAD"),
            index: Object.fromEntries(run(checkout, "ls-files", "-s").split("\n").map((line) => line.split("\t").reverse() as [string, string])) as Record<string, string | undefined>,
            folder: Object.fromEntries(Object.keys(FILES).map((each) => {
              const found = path.join(checkout, each);
              return [each, fs.existsSync(found) ? fs.readFileSync(found, "utf8") : null];
            })),
          });
          const before = look();
          let imported = before;
          let left = before;
          destination.refuseResume(() => {
            imported = look();
            const mine = fs.existsSync(at) ? fs.readFileSync(at) : null;
            if (index === "changed") {
              write(checkout, name, "A\n");
              run(checkout, "add", "-f", name);
              if (mine) fs.writeFileSync(at, mine);
              else fs.rmSync(at);
            }
            if (index === "deleted") run(checkout, "rm", "-qf", "--cached", "--ignore-unmatch", name);
            if (folder === "changed") write(checkout, name, "B\n");
            if (folder === "deleted") fs.rmSync(at, { force: true });
            if (name !== "other/code.txt") {
              // Work on another file at the same time, staged and then edited again.
              write(checkout, "other/code.txt", "A\n");
              run(checkout, "add", "other/code.txt");
              write(checkout, "other/code.txt", "B\n");
            }
            left = look();
          }, failure === "timed out");
          const error = await receive(destination.home, destination.request, path.join(checkout, "app"), file).then(() => "", (reason: Error) => reason.message);
          expect(destination.calls.filter((method) => method === "thread/resume"), "Each resume attempt needs its own test timeout").toHaveLength(1);
          const after = look();
          const label = `index ${index}, folder ${folder}`;
          expect(imported.branch, label).not.toBe(before.branch);
          if (error.includes("without losing work saved there meanwhile")) {
            expect(after, label).toEqual(left);
            expect([left.index[name], left.folder[name]], label + ": refused with nothing changed").not.toEqual([imported.index[name], imported.folder[name]]);
            expect(name, label + ": refused for a file the handoff does not touch").not.toMatch(/^other/);
          } else {
            expect(error, label).toMatch(/^Synthetic/);
            expect(after.branch, label).toBe(before.branch);
            for (const each of Object.keys(FILES)) {
              expect(after.index[each], `${label}: ${each} in the index`).toBe(left.index[each] === imported.index[each] ? before.index[each] : left.index[each]);
              expect(after.folder[each], `${label}: ${each} in the folder`).toBe(left.folder[each] === imported.folder[each] ? before.folder[each] : left.folder[each]);
            }
          }
        }, 60_000);
      });
  });

  it("refuses both operations by default and with an explicit false switch", async () => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA, true);
    write(subA, "code.txt", "pending\n");
    for (const config of ["", "[features]\nremote_sessions = false\n"]) {
      write(source.home, "config.toml", config);
      expect(await enabled(source.home)).toBe(false);
      await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow("disabled");
      await expect(receive(source.home, source.request, subA, file)).rejects.toThrow("disabled");
    }
    expect(source.calls).toEqual([]);
    expect(run(a, "diff")).toContain("+pending");
    expect(fs.existsSync(file)).toBe(false);
  });
});

describe("a git that fails is not an answer of none", () => {
  afterEach(() => {
    gitFault.failing = null;
  });

  it("refuses to send when git cannot say which branch the checkout is on", async () => {
    const { root, subA, file } = setup();
    const source = appServer(root, "home-a", subA);
    gitFault.failing = (args) => args[0] === "symbolic-ref";
    await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow("Synthetic git failure");
    expect(fs.existsSync(file)).toBe(false);
  });

  it("refuses to send when git cannot say whether there is a stash", async () => {
    const { root, subA, file } = setup();
    const source = appServer(root, "home-a", subA);
    write(subA, "code.txt", "pending\n");
    gitFault.failing = (args) => args[0] === "stash" && args[1] === "list";
    await expect(send(source.home, source.request, source.id(), subA, file)).rejects.toThrow("Synthetic git failure");
    expect(fs.existsSync(file)).toBe(false);
  });

  it("still takes git's own answer that a detached HEAD has no branch", async () => {
    const { root, a, subA, file } = setup();
    const source = appServer(root, "home-a", subA);
    run(a, "checkout", "-q", "--detach");
    await send(source.home, source.request, source.id(), subA, file);
    expect(fs.existsSync(file)).toBe(true);
  });
});

describe("a cut-off handoff notice that cannot be read", () => {
  it("is told with the folder's name instead of being skipped", async () => {
    const { root, subA } = setup();
    const source = appServer(root, "home-a", subA);
    const folder = path.join(source.home, "handoff-cut");
    // A directory where the notice should be: reading it fails with EISDIR, whoever runs the test.
    fs.mkdirSync(path.join(folder, "interrupted.txt"), { recursive: true });
    const told = await interrupted(source.home);
    expect(told).toHaveLength(1);
    expect(told[0].text).toContain("handoff-cut");
    expect(fs.existsSync(folder)).toBe(true);
  });

  it("still skips a folder that has no notice", async () => {
    const { root, subA } = setup();
    const source = appServer(root, "home-a", subA);
    fs.mkdirSync(path.join(source.home, "handoff-none"));
    expect(await interrupted(source.home)).toEqual([]);
  });
});

describe("a checkout with no Git identity (#5918)", () => {
  it("hands off the pending changes", async () => {
    const { root, a, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    // An empty name of the repository's own wins over the global one.
    run(a, "config", "user.name", "");
    write(subA, "code.txt", "incoming\n");
    await send(source.home, source.request, source.id(), subA, file);
    await receive(destination.home, destination.request, subB, file);
    expect(fs.readFileSync(path.join(subB, "code.txt"), "utf8").replace(/\r/g, "")).toBe("incoming\n");
  });
});
