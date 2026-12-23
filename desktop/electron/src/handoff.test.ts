import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { gitEnv } from "./git";
import { enabled, receive, send } from "./handoff";

const cleanup: string[] = [];
const run = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", env: gitEnv() }).trim();
const write = (dir: string, name: string, data: string | Buffer) => fs.writeFileSync(path.join(dir, name), data);

afterEach(() => {
  for (const root of cleanup.splice(0)) fs.rmSync(root, { recursive: true, force: true });
});

function setup() {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-handoff-test-")));
  cleanup.push(root);
  const seed = path.join(root, "origin");
  fs.mkdirSync(seed);
  run(seed, "init", "-q", "-b", "main");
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
  let refuse: (() => void) | null = null;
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
        if (refuse) {
          refuse();
          return { error: { message: "Synthetic resume failure" } };
        }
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
    /** Refuses the resume, after `meanwhile` did what a person does in the checkout while it is asked for. */
    refuseResume: (meanwhile: () => void = () => undefined) => { refuse = meanwhile; },
  };
}

describe("cross-computer chat handoff", () => {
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
  }, 20_000);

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

  it("keeps an unrelated file saved in the destination while a refused resume is asked for", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    run(a, "switch", "-qc", "incoming");
    write(subA, "code.txt", "staged\n");
    run(a, "add", ".");
    write(subA, "code.txt", "pending\n");
    write(subA, "new.txt", "untracked\n");
    await send(source.home, source.request, source.id(), subA, file);
    destination.refuseResume(() => {
      write(b, "other/code.txt", "saved meanwhile\n");
      write(b, "other/note.txt", "written meanwhile\n");
    });
    await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("Synthetic resume failure");
    expect(fs.readFileSync(path.join(b, "other/code.txt"), "utf8")).toBe("saved meanwhile\n");
    expect(fs.readFileSync(path.join(b, "other/note.txt"), "utf8")).toBe("written meanwhile\n");
    // Everything the handoff brought is gone again.
    expect(run(b, "branch", "--show-current")).toBe("main");
    expect(run(b, "status", "--porcelain")).toBe("M other/code.txt\n?? other/note.txt");
    expect(fs.readFileSync(path.join(subB, "code.txt"), "utf8")).toBe("original\n");
  });

  it.each(["code.txt", "new.txt"])("restores nothing when the handed-off %s was edited again before the resume was refused", async (name) => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    run(a, "switch", "-qc", "incoming");
    write(subA, "code.txt", "pending\n");
    write(subA, "new.txt", "untracked\n");
    await send(source.home, source.request, source.id(), subA, file);
    destination.refuseResume(() => write(subB, name, "edited meanwhile\n"));
    await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("without losing work saved there meanwhile");
    const contents = { "code.txt": "pending\n", "new.txt": "untracked\n", [name]: "edited meanwhile\n" };
    for (const [each, text] of Object.entries(contents)) expect(fs.readFileSync(path.join(subB, each), "utf8")).toBe(text);
    expect(run(b, "branch", "--show-current")).toBe("incoming");
    expect(run(b, "rev-parse", "HEAD")).toBe(run(a, "rev-parse", "HEAD"));
  });

  it("takes a fast-forwarded branch back around a saved file, but never over a staged change", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    write(subA, "code.txt", "committed on the source\n");
    run(a, "commit", "-qam", "Source commit");
    write(subA, "code.txt", "pending\n");
    await send(source.home, source.request, source.id(), subA, file);
    const before = run(b, "rev-parse", "HEAD");
    const refused = (name: string, meanwhile: () => void) => {
      const destination = appServer(root, name, subB);
      destination.refuseResume(meanwhile);
      return expect(receive(destination.home, destination.request, subB, file)).rejects;
    };

    await refused("home-b1", () => write(b, "other/code.txt", "saved meanwhile\n")).toThrow("Synthetic resume failure");
    expect(run(b, "rev-parse", "HEAD")).toBe(before);
    expect(run(b, "status", "--porcelain")).toBe("M other/code.txt");
    expect(fs.readFileSync(path.join(b, "other/code.txt"), "utf8")).toBe("saved meanwhile\n");
    run(b, "checkout", "-q", "--", ".");

    await refused("home-b2", () => {
      write(b, "other/code.txt", "staged meanwhile\n");
      run(b, "add", "other/code.txt");
      write(b, "other/code.txt", "original again\n");
    }).toThrow("without losing work");
    expect(run(b, "show", ":other/code.txt")).toBe("staged meanwhile");
    run(b, "reset", "-q", "--hard", before);
  }, 20_000);

  it("keeps a commit made in the destination while a refused resume is asked for", async () => {
    const { root, a, b, subA, subB, file } = setup();
    const source = appServer(root, "home-a", subA);
    const destination = appServer(root, "home-b", subB);
    // Nothing pending: only the branch moves forward.
    write(subA, "code.txt", "committed on the source\n");
    run(a, "commit", "-qam", "Source commit");
    await send(source.home, source.request, source.id(), subA, file);
    destination.refuseResume(() => {
      write(b, "other/code.txt", "committed meanwhile\n");
      run(b, "commit", "-qam", "Destination commit");
    });
    await expect(receive(destination.home, destination.request, subB, file)).rejects.toThrow("without losing work");
    expect(run(b, "log", "-2", "--format=%s", "main")).toBe("Destination commit\nSource commit");
    expect(run(b, "status", "--porcelain")).toBe("");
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
