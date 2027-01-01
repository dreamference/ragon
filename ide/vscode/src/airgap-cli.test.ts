import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import { holderStandIn } from "../../../desktop/electron/src/test-ragon";
import { MAX_DIAGNOSTIC_CHARS, MAX_DIAGNOSTIC_LINES, MAX_SELECTION_CHARS, applyContext, truncateChars, type IdeContext } from "./context";
import { toWireContext } from "./ipc";
import { readAirgapped, writeAirgappedDefault } from "./node";

const posix = process.platform !== "win32";
const dir = mkdtempSync(path.join(os.tmpdir(), "airgap-cli-"));
afterAll(() => rmSync(dir, { recursive: true, force: true }));

let counter = 0;
/** A stand-in `ragon` that logs its arguments and cwd, prints `out`, and exits with `code`. */
function fakeRagon(out: string, code = 0, err = ""): { bin: string; log: () => string[] } {
  counter += 1;
  const bin = path.join(dir, `ragon${counter}`);
  const log = path.join(dir, `log${counter}`);
  const text = `#!/bin/sh\necho "$@" > '${log}'\npwd >> '${log}'\nprintf '%s' '${out}'\nprintf '%s' '${err}' >&2\nexit ${code}\n`;
  writeFileSync(bin, text);
  chmodSync(bin, 0o755);
  return { bin, log: () => readFileSync(log, "utf8").trim().split("\n") };
}

describe.skipIf(!posix)("readAirgapped fails closed (the stand-in binary)", () => {
  it("is unknown where Windows does not hold the program, whatever it would answer", async () => {
    const r = fakeRagon('{"level":"off","source":"default"}');
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    // There is no PowerShell here, as on a Windows that forbids it.
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    try {
      // By its full name in Windows' rules, or it is refused before anything holds it.
      expect((await readAirgapped(`/${r.bin}`, null)).source.startsWith("unknown")).toBe(true);
      await expect(writeAirgappedDefault(`/${r.bin}`, "on")).rejects.toThrow("so Ragon did not start it");
    } finally {
      Object.defineProperty(process, "platform", platform);
    }
  });
  it("passes the answer through", async () => {
    const r = fakeRagon('{"level":"on","source":"thread"}');
    expect(await readAirgapped(r.bin, null)).toEqual({ level: "on", source: "thread" });
    expect(r.log()[0]).toBe("airgapped --json");
  });
  it("a non-string source becomes an empty one", async () => {
    expect(await readAirgapped(fakeRagon('{"level":"off","source":7}').bin, null)).toEqual({ level: "off", source: "" });
  });
  for (const [name, out, code] of [
    ["a non-zero exit", '{"level":"off","source":"x"}', 3],
    ["output that is not JSON", "airgapped: off", 0],
    ["JSON that is not an object", "[1]", 0],
    ["an unknown level", '{"level":"maybe","source":"x"}', 0],
    ["no output", "", 0],
  ] as const) {
    it(`${name} reads as unknown (which counts as air-gapped on)`, async () => {
      const answer = await readAirgapped(fakeRagon(out, code).bin, null);
      expect(answer.source.startsWith("unknown")).toBe(true);
    });
  }
  it("a missing binary reads as unknown", async () => {
    expect((await readAirgapped(path.join(dir, "absent"), null)).source.startsWith("unknown")).toBe(true);
  });
  it("a valid thread id is passed as --thread, an unsafe one is dropped", async () => {
    const ok = fakeRagon('{"level":"off","source":""}');
    await readAirgapped(ok.bin, "thr-1");
    expect(ok.log()[0]).toBe("airgapped --json --thread thr-1");
    const bad = fakeRagon('{"level":"off","source":""}');
    await readAirgapped(bad.bin, "x; rm -rf /");
    expect(bad.log()[0]).toBe("airgapped --json");
  });
  it("runs in cwd when it exists and ignores one that does not", async () => {
    const here = fakeRagon('{"level":"off","source":""}');
    await readAirgapped(here.bin, null, process.env, dir);
    expect(here.log()[1]).toBe(readFileSync(path.join(dir, "log" + counter), "utf8").split("\n")[1]);
    expect(here.log()[1]).toContain(path.basename(dir));
    const gone = fakeRagon('{"level":"off","source":""}');
    expect((await readAirgapped(gone.bin, null, process.env, path.join(dir, "nope"))).level).toBe("off");
    expect(gone.log()[1]).not.toContain("nope");
  });
});

describe.skipIf(!posix)("writeAirgappedDefault", () => {
  it("rejects a level other than off or on without running anything", async () => {
    const r = fakeRagon("");
    await expect(writeAirgappedDefault(r.bin, "maybe" as never)).rejects.toThrow("off or on");
    expect(() => r.log()).toThrow();
  });
  async function expectLostDefault(says: string, message: string, delayReply?: { when: string; ms: number }) {
    const own = mkdtempSync(path.join(dir, "lost-"));
    const holder = holderStandIn(own, { says, prints: "default is on", delayReply });
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    const root = process.env.SystemRoot;
    process.env.SystemRoot = holder.root;
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    try {
      await expect(writeAirgappedDefault(`/${fakeRagon("").bin}`, "on")).rejects.toThrow(new Error(message));
      expect((await readAirgapped(`/${fakeRagon("").bin}`, null)).source.startsWith("unknown")).toBe(true);
      expect(holder.started()[0]).toMatch(/airgapped default on$/);
    } finally {
      Object.defineProperty(process, "platform", platform);
      if (root === undefined) delete process.env.SystemRoot;
      else process.env.SystemRoot = root;
    }
  }

  // Each test can wait for two launcher calls with their own deadlines.
  it("does not say what it printed where Windows lost it while starting (#4178)", async () => {
    await expectLostDefault("starting\n", "Ragon lost this command while Windows was starting it, so it may have run. Look at the air-gap level before you rely on it.");
  }, 25_000);

  it("waits for a delayed Windows holder before restoring the environment (#7006)", async () => {
    await expectLostDefault(
      "starting\nstarted\nexit 0\n",
      "This command ran and ended, but Windows may have ended what it left running. Look at the air-gap level before you rely on it.",
      { when: "airgapped default on", ms: 5500 },
    );
  }, 25_000);
  it("runs `airgapped default <level>` and returns trimmed stdout", async () => {
    const r = fakeRagon("default is on\n");
    expect(await writeAirgappedDefault(r.bin, "on")).toBe("default is on");
    expect(r.log()[0]).toBe("airgapped default on");
  });
  it("rejects with stderr when the binary fails", async () => {
    await expect(writeAirgappedDefault(fakeRagon("", 2, "no write access").bin, "off")).rejects.toThrow("no write access");
  });
  // Tracker #4629: the launcher prints why it did not save the default on stdout, and exits 1.
  it("rejects with the reason on stdout, not a warning on stderr beside it", async () => {
    const r = fakeRagon("Could not update config.toml: invalid array", 1, "WARNING: proceeding");
    await expect(writeAirgappedDefault(r.bin, "off")).rejects.toThrow(/^Could not update config\.toml: invalid array$/);
  });
});

describe("the wire context and the caps", () => {
  const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } };
  const file = (selected: string): IdeContext => ({
    activeFile: { descriptor: { label: "a.ts", path: "/w/a.ts" }, selection: range, activeSelectionContent: selected, selections: [range] },
    openTabs: [{ label: "a.ts", path: "/w/a.ts" }],
    diagnostics: [{ path: "a.ts", line: 0, character: 0, severity: "error", source: "ts", message: "bad" }],
  });
  it("truncateChars counts code points, never splitting a surrogate pair", () => {
    expect(truncateChars("ab", 2)).toBeNull();
    expect(truncateChars("abc", 2)).toBe("ab");
    expect(truncateChars("😀😀😀", 2)).toBe("😀😀");
    expect(truncateChars("", 0)).toBeNull();
  });
  it("toWireContext caps the selection, keeps the tabs and drops diagnostics", () => {
    const wire = toWireContext(file("é".repeat(MAX_SELECTION_CHARS + 5))) as { activeFile: { activeSelectionContent: string }; openTabs: unknown[]; diagnostics?: unknown };
    expect(Array.from(wire.activeFile.activeSelectionContent)).toHaveLength(MAX_SELECTION_CHARS);
    expect(wire.openTabs).toEqual([{ label: "a.ts", path: "/w/a.ts" }]);
    expect("diagnostics" in wire).toBe(false);
    expect(toWireContext({ activeFile: null, openTabs: [], diagnostics: [] })).toEqual({ activeFile: null, openTabs: [] });
  });
  const diag = (n: number, severity: "error" | "warning", message = "m"): IdeContext["diagnostics"][number] => ({ path: "a.ts", line: n, character: 0, severity, source: "", message });
  it("diagnostics: errors come first and at most MAX_DIAGNOSTIC_LINES are shown with a count of the rest", () => {
    const many = [diag(0, "warning"), ...Array.from({ length: MAX_DIAGNOSTIC_LINES + 2 }, (_, i) => diag(i + 1, "error"))];
    const text = applyContext({ activeFile: null, openTabs: [], diagnostics: many }, "go");
    expect(text).not.toContain("warning");
    expect(text.match(/^- a\.ts:/gm)).toHaveLength(MAX_DIAGNOSTIC_LINES);
    expect(text).toContain("[3 diagnostics omitted.]");
  });
  it("diagnostics: the character budget cuts the list and a multi-line message is flattened", () => {
    const long = "x".repeat(MAX_DIAGNOSTIC_CHARS / 2);
    const text = applyContext({ activeFile: null, openTabs: [], diagnostics: [diag(0, "error", `a\n  b`), diag(1, "error", long), diag(2, "error", long)] }, "go");
    expect(text).toContain("error: a b\n");
    expect(text).toContain("[1 diagnostics omitted.]");
  });
});
