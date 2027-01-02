import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";
import { advise, advisorStatus, parseStatus, run, timeoutLine, type AdviseChat, type AdviseRunner } from "./advisor";
import notAsked from "../../../ragon-rs/vectors/advisor/status-not-asked.json";

const NO_CHAT: AdviseChat = { cwd: null, thread: null };

const fake = (answer: Partial<Awaited<ReturnType<AdviseRunner>>>): { runner: AdviseRunner; asked: [string[], AdviseChat][] } => {
  const asked: [string[], AdviseChat][] = [];
  const runner: AdviseRunner = async (_ragon, args, chat) => {
    asked.push([args, chat]);
    return { stdout: "", stderr: "", status: 0, timedOut: false, ...answer };
  };
  return { runner, asked };
};

describe("the Advisor line's state", () => {
  it("is on with a node and a level, off without a node or at level off", () => {
    expect(parseStatus("advisor node: box-b (paired)\nlevel: auto\nx", 0)).toEqual({ state: "on", node: "box-b", level: "auto" });
    expect(parseStatus("advisor node: none\nlevel: auto (moot: no advisor node resolves)\nx", 0)).toEqual({ state: "off", node: null, level: "auto" });
    expect(parseStatus("advisor node: box-b (config)\nlevel: off\nx", 0)).toEqual({ state: "off", node: "box-b", level: "off" });
  });
  // Bug #4742: the launcher's own texts for a node that is found and that no session of this machine asks.
  it.each(notAsked.cases)("is off for a node that no session here asks (set up here: $set_up)", ({ text }) => {
    expect(parseStatus(text, 0)).toEqual({ state: "off", node: notAsked.node, level: notAsked.level });
  });
  it("is unknown when the launcher did not answer", async () => {
    expect(parseStatus("garbage", 0).state).toBe("unknown");
    expect(parseStatus("advisor node: a\nlevel: auto", 1).state).toBe("unknown");
    expect((await advisorStatus("ragon", NO_CHAT, fake({ status: null }).runner)).state).toBe("unknown");
  });
});

describe("/advisor <question>", () => {
  it("shows the stub's answer, asked in the chat's folder", async () => {
    const f = fake({ stdout: "Check the lockfile first.\n" });
    expect(await advise("ragon", "  why red? ", { cwd: "/work", thread: "t-1" }, 1000, f.runner)).toEqual({ ok: true, text: "Check the lockfile first." });
    expect(f.asked).toEqual([[["advise", "why red?"], { cwd: "/work", thread: "t-1" }]]);
  });
  it("asks for a question when there is none, without a run", async () => {
    const f = fake({});
    expect((await advise("ragon", "  ", NO_CHAT, 1000, f.runner)).ok).toBe(false);
    expect(f.asked).toEqual([]);
  });
  it("does not let a question pass as an option", async () => {
    const f = fake({ stdout: "ok" });
    await advise("ragon", "--status", NO_CHAT, 1000, f.runner);
    expect(f.asked[0][0][1].startsWith("--")).toBe(false);
  });
  it("tells the launcher's refusal in its own words", async () => {
    const f = fake({ status: 1, stderr: "ragon advise: no advice: no advisor node resolves\n" });
    expect(await advise("ragon", "q", NO_CHAT, 1000, f.runner)).toEqual({ ok: false, reason: "no advice: no advisor node resolves" });
  });
  it("ends at the limit with a clear line when the advisor never answers", async () => {
    const f = fake({ status: null, timedOut: true });
    expect(await advise("ragon", "q", NO_CHAT, 120_000, f.runner)).toEqual({ ok: false, reason: timeoutLine(2) });
    expect(timeoutLine(1)).toContain("1 minute;");
  });
});

// ragon-tracker#4174: a script cannot be given a line break, and `/advisor` answers with a line, whatever happens.
it("says why a question of two lines cannot go to a ragon that is a script", async () => {
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  Object.defineProperty(process, "platform", { ...real, value: "win32" });
  try {
    const answer = await advise("C:\\tools\\ragon.cmd", "one\ntwo", NO_CHAT, 5000);
    expect(answer).toEqual({ ok: false, reason: expect.stringContaining("line break") });
  } finally {
    Object.defineProperty(process, "platform", real);
  }
});

describe.skipIf(process.platform === "win32")("through a real process", () => {
  let root = "";
  const made: string[] = [];
  beforeAll(() => {
    root = fs.mkdtempSync(path.join(os.tmpdir(), "advisor-fixture-"));
  });
  afterEach(() => {
    for (const dir of made.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
  });
  afterAll(() => {
    try {
      expect(fs.readdirSync(root)).toEqual([]);
    } finally {
      if (root) fs.rmSync(root, { recursive: true, force: true });
    }
  });
  const script = (body: string): string => {
    const dir = fs.mkdtempSync(path.join(root, "advisor-"));
    made.push(dir);
    const file = path.join(dir, "ragon");
    fs.writeFileSync(file, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    return file;
  };
  it("reads the answer after a slow fixture start (bug #5214)", async () => {
    const ragon = script('sleep 6\n[ "$1" = advise ] && echo "stub says: $2"');
    expect(await advise(ragon, "hello", NO_CHAT, 36_000)).toEqual({ ok: true, text: "stub says: hello" });
  }, 45_000);
  it("runs the status and a question in the chat's folder and with its thread, so the launcher reads that chat's air-gap level", async () => {
    const ragon = script('echo "advisor node: ${CODEX_THREAD_ID:-none} $(basename "$PWD")"; echo "level: auto"');
    const cwd = fs.mkdtempSync(path.join(root, "advisor-chat-"));
    made.push(cwd);
    expect((await advisorStatus(ragon, { cwd, thread: "t-1" })).node).toBe(`t-1 ${path.basename(cwd)}`);
    expect(await advise(ragon, "q", { cwd, thread: "t-1" }, 5000)).toMatchObject({ ok: true, text: expect.stringContaining(`t-1 ${path.basename(cwd)}`) });
    // A chat whose folder is gone still gets its answer.
    expect((await advisorStatus(ragon, { cwd: path.join(cwd, "gone"), thread: null })).state).toBe("on");
  });
  it("kills a stub that never answers at the limit", async () => {
    expect(fs.readdirSync(root)).toEqual([]);
    const ragon = script("exec sleep 30");
    const started = Date.now();
    const answer = await advise(ragon, "hello", NO_CHAT, 300);
    expect(answer.ok).toBe(false);
    expect(Date.now() - started).toBeLessThan(5000);
    expect((await run(ragon, ["advise", "x"], NO_CHAT, 200)).timedOut).toBe(true);
  });
});
