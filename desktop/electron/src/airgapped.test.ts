import { describe, expect, it } from "vitest";

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import cases from "../../../ragon-rs/airgapped/cases.json";
import { airgapped, airgappedLevel, airgappedOn, countsAsOn, parseAnswer, setDefault, type StatusRun } from "./airgapped";
import { nodeScript } from "./test-ragon";

// The answers the one reader gives (specs/DREAMFERENCE_RAGON_AIRGAPPED.md §6.5), shared with
// tests/test_airgapped.py: every way of failing is `on`.
describe("the answer of ragon airgapped --json", () => {
  it.each(cases.answer.map((answer) => [answer.name, answer] as const))("%s", (_name, answer) => {
    const parsed = parseAnswer(answer.stdout, answer.status);
    expect(parsed === null || countsAsOn(parsed) ? "on" : "off").toBe(answer.expect);
  });

  it("names the source the reader gave", () => {
    const stdout = '{"level":"on","tier":"config","source":"ragon_airgapped in dreamference.toml","invalid":[]}\n';
    expect(parseAnswer(stdout, 0)).toEqual({ level: "on", source: "ragon_airgapped in dreamference.toml" });
  });
});

describe("a level that refuses the network", () => {
  it("is on, or a launcher that did not answer: what reaches the network fails closed", async () => {
    expect(countsAsOn({ level: "on", source: "this session" })).toBe(true);
    expect(countsAsOn({ level: "off", source: "default" })).toBe(false);
    expect(countsAsOn(await airgapped(path.join(os.tmpdir(), "no-such-ragon-here"), null))).toBe(true);
  });
});

describe("the level a binding refusal reads", () => {
  const answering = (levels: Record<string, "off" | "on" | null>): { run: StatusRun; asked: [string[], string | null][] } => {
    const asked: [string[], string | null][] = [];
    const run: StatusRun = async (_ragon, args, cwd) => {
      asked.push([args, cwd]);
      const level = levels[cwd ?? "here"];
      return level ? { level, source: "test" } : null;
    };
    return { run, asked };
  };

  it("asks the launcher about the thread, here and in the thread's own folder, and the stricter wins", async () => {
    const folder = os.tmpdir();
    const off = answering({ here: "off", [folder]: "off" });
    expect(await airgappedOn("ragon", "t-1", folder, off.run)).toBe(false);
    expect(off.asked).toEqual([[["airgapped", "--json", "--thread", "t-1"], null], [["airgapped", "--json", "--thread", "t-1"], folder]]);
    expect(await airgappedOn("ragon", "t-1", folder, answering({ here: "off", [folder]: "on" }).run)).toBe(true);
    expect(await airgappedOn("ragon", "t-1", null, answering({ here: "on" }).run)).toBe(true);
  });

  // What a push or a link checks: a project's own `on` (its dreamference.toml) is seen, and its source named.
  it("names the stricter level, here or in the project's folder, and an unanswered one as unknown", async () => {
    const folder = os.tmpdir();
    const project = answering({ here: "off", [folder]: "on" });
    expect(await airgappedLevel("ragon", "t-1", folder, project.run)).toEqual({ level: "on", source: "test" });
    expect(project.asked.map(([, cwd]) => cwd)).toEqual([null, folder]);
    expect(await airgappedLevel("ragon", null, folder, answering({ here: "off", [folder]: "off" }).run)).toEqual({ level: "off", source: "test" });
    expect(countsAsOn(await airgappedLevel("ragon", null, folder, answering({ here: "off", [folder]: null }).run))).toBe(true);
  });

  it("fails closed: no answer is on", async () => {
    expect(await airgappedOn("ragon", "t-1", null, answering({ here: null }).run)).toBe(true);
  });

  it("asks only here when the thread's folder is unknown or gone, and never passes an odd id", async () => {
    const gone = answering({ here: "off" });
    expect(await airgappedOn("ragon", "../x", "/no/such/folder", gone.run)).toBe(false);
    expect(gone.asked).toEqual([[["airgapped", "--json"], null]]);
  });

  it("runs the launcher binary to read status and set the default level", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-airgapped-test-"));
    try {
      const log = path.join(dir, "args.json");
      const ragon = nodeScript(dir, "ragon", `const fs = require("fs");
const args = process.argv.slice(2);
fs.writeFileSync(${JSON.stringify(log)}, JSON.stringify(args));
if (args[2] === "--thread" && args[3] === "failing") {
  process.stdout.write('{"level":"off","tier":"default","source":"default","invalid":[]}\\n');
  process.exit(1);
}
if (args[1] === "--json") process.stdout.write('{"level":"off","tier":"config","source":"user config","invalid":[]}\\n');
else process.stdout.write("Airgapped: " + (args[2] || "off") + " (user config)\\n");
`);
      expect(await airgapped(ragon, null)).toEqual({ level: "off", source: "user config" });
      expect(JSON.parse(fs.readFileSync(log, "utf8"))).toEqual(["airgapped", "--json"]);
      expect(countsAsOn(await airgapped(ragon, "failing"))).toBe(true);
      expect(await setDefault(ragon, "on")).toBe("Airgapped: on (user config)");
      expect(JSON.parse(fs.readFileSync(log, "utf8"))).toEqual(["airgapped", "default", "on"]);
      expect(await airgapped(path.join(dir, "missing-ragon"), null)).toEqual({ level: "off", source: "unknown (ragon airgapped did not answer)" });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // Tracker #4629: a default that is refused or not saved ends with exit 1 and its reason on stdout. A
  // warning on stderr beside it (Codex prints one for a home in the temporary folder) is not the reason.
  it("rejects a default the launcher did not save with the reason it printed, not a warning beside it", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-airgapped-test-"));
    try {
      const refused = nodeScript(dir, "ragon", `process.stderr.write("WARNING: proceeding, even though we could not create PATH aliases\\n");
process.stdout.write("Could not update config.toml: invalid array\\n");
process.exit(1);
`);
      await expect(setDefault(refused, "off")).rejects.toThrow(/^Could not update config\.toml: invalid array$/);
      const quiet = nodeScript(dir, "quiet", `process.stderr.write("no write access\\n");
process.exit(2);
`);
      await expect(setDefault(quiet, "off")).rejects.toThrow(/^no write access$/);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
