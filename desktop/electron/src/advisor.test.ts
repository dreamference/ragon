import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { advise, advisorStatus, parseStatus, run, timeoutLine, type AdviseRunner } from "./advisor";

const fake = (answer: Partial<Awaited<ReturnType<AdviseRunner>>>): { runner: AdviseRunner; asked: [string[], string | null][] } => {
  const asked: [string[], string | null][] = [];
  const runner: AdviseRunner = async (_ragon, args, cwd) => {
    asked.push([args, cwd]);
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
  it("is unknown when the launcher did not answer", async () => {
    expect(parseStatus("garbage", 0).state).toBe("unknown");
    expect(parseStatus("advisor node: a\nlevel: auto", 1).state).toBe("unknown");
    expect((await advisorStatus("ragon", fake({ status: null }).runner)).state).toBe("unknown");
  });
});

describe("/advisor <question>", () => {
  it("shows the stub's answer, asked in the chat's folder", async () => {
    const f = fake({ stdout: "Check the lockfile first.\n" });
    expect(await advise("ragon", "  why red? ", "/work", 1000, f.runner)).toEqual({ ok: true, text: "Check the lockfile first." });
    expect(f.asked).toEqual([[["advise", "why red?"], "/work"]]);
  });
  it("asks for a question when there is none, without a run", async () => {
    const f = fake({});
    expect((await advise("ragon", "  ", null, 1000, f.runner)).ok).toBe(false);
    expect(f.asked).toEqual([]);
  });
  it("does not let a question pass as an option", async () => {
    const f = fake({ stdout: "ok" });
    await advise("ragon", "--status", null, 1000, f.runner);
    expect(f.asked[0][0][1].startsWith("--")).toBe(false);
  });
  it("tells the launcher's refusal in its own words", async () => {
    const f = fake({ status: 1, stderr: "ragon advise: no advice: no advisor node resolves\n" });
    expect(await advise("ragon", "q", null, 1000, f.runner)).toEqual({ ok: false, reason: "no advice: no advisor node resolves" });
  });
  it("ends at the limit with a clear line when the advisor never answers", async () => {
    const f = fake({ status: null, timedOut: true });
    expect(await advise("ragon", "q", null, 120_000, f.runner)).toEqual({ ok: false, reason: timeoutLine(2) });
    expect(timeoutLine(1)).toContain("1 minute;");
  });
});

describe.skipIf(process.platform === "win32")("through a real process", () => {
  const script = (body: string): string => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "advisor-"));
    const file = path.join(dir, "ragon");
    fs.writeFileSync(file, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    return file;
  };
  it("reads the answer of a stub that answers", async () => {
    const ragon = script('[ "$1" = advise ] && echo "stub says: $2"');
    expect(await advise(ragon, "hello", null, 5000)).toEqual({ ok: true, text: "stub says: hello" });
  });
  it("kills a stub that never answers at the limit", async () => {
    const ragon = script("exec sleep 30");
    const started = Date.now();
    const answer = await advise(ragon, "hello", null, 300);
    expect(answer.ok).toBe(false);
    expect(Date.now() - started).toBeLessThan(5000);
    expect((await run(ragon, ["advise", "x"], null, 200)).timedOut).toBe(true);
  });
});
