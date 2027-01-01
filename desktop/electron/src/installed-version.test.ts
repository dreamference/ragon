// The app at its old path on a machine that keeps two versions (trackers #216, #1253 and #6908).

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { installedVersion, type Machine, machineOf, startInstead } from "./installed-version";

let root: string;
let machine: Machine;
const OWN = "/opt/fixture/app/Ragon";

function rescue(answer: string, code = 0): void {
  const text = `#!/bin/sh\nprintf '%s\\n' "$@" > '${root}/asked'\ncat <<'END'\n${answer}\nEND\nexit ${code}\n`;
  fs.writeFileSync(machine.rescue, text, { mode: 0o755 });
}

function script(name: string, body: string): string {
  const file = path.join(root, name);
  fs.writeFileSync(file, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  return file;
}

beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-installed-version-"));
  machine = { platform: "linux", state: path.join(root, "state"), rescue: path.join(root, "ragon-rescue") };
  fs.mkdirSync(machine.state);
  fs.writeFileSync(path.join(machine.state, "record.json"), "{}");
});

afterEach(() => fs.rmSync(root, { recursive: true, force: true }));

describe("the folders of the set-up", () => {
  /** What `Folders` of update rollback says for one system. */
  function folders(system: string): string[] {
    const source = fs.readFileSync(path.join(__dirname, "../../../ragon-rs/update-rollback/src/platform.rs"), "utf8");
    const body = source.slice(source.indexOf(`pub fn ${system}(`)).split("\n    }\n")[0];
    return [...body.matchAll(/"([^"]+)"/g)].map((found) => found[1]);
  }

  it.each([["linux", "linux"], ["darwin", "mac"]])("are the same on %s as in ragon-rescue", (platform, system) => {
    const [generations, state] = folders(system);
    expect(machineOf(platform, {})).toEqual({ platform, state, rescue: `${generations}/ragon-rescue` });
  });

  it("are the same on Windows as in ragon-rescue", () => {
    const [generations, state] = folders("windows");
    expect(machineOf("win32", { ProgramFiles: "D:\\Programs", ProgramData: "D:\\Data" })).toEqual({
      platform: "win32", state: `D:\\Data\\${state}`, rescue: `D:\\Programs\\${generations}\\ragon-rescue.exe`,
    });
    expect(machineOf("win32", { ProgramFiles: "D:\\Programs" })).toBeNull();
    expect(machineOf("freebsd", {})).toBeNull();
  });
});

const compiledRescue = process.env.RAGON_DESKTOP_RESCUE_BIN;
const requireCompiledRescue = process.env.RAGON_DESKTOP_RESCUE_REQUIRED === "1";

it.skipIf(!compiledRescue && !requireCompiledRescue)("starts the adopted desktop generation via the compiled rescue command (#6908)", async () => {
  if (!compiledRescue) throw new Error("RAGON_DESKTOP_RESCUE_BIN must name the compiled rescue fixture");
  const fixtureRoot = fs.realpathSync(fs.mkdtempSync(path.join(root, "rollback fixture ")));
  const oldFixture = process.env.RAGON_DESKTOP_RESCUE_FIXTURE;
  process.env.RAGON_DESKTOP_RESCUE_FIXTURE = fixtureRoot;
  try {
    const [old, active] = JSON.parse(execFileSync(compiledRescue, ["--prepare-desktop"], {
      encoding: "utf8", timeout: 15_000,
    })) as [string, string];
    const command = installedVersion(old, {
      platform: process.platform, state: path.join(fixtureRoot, "state"), rescue: compiledRescue,
    });
    expect(command).toEqual([active]);
    if (command === null) throw new Error("The old app did not hand over to the active generation");
    const receipt = path.join(fixtureRoot, "started app.json");
    const args = ["--thread", "thread with spaces", 'double "quotes"', ""];
    expect(await startInstead(command, ["--record-desktop-args", receipt, ...args], 30_000)).toBe(7);
    const [started, received] = JSON.parse(fs.readFileSync(receipt, "utf8"));
    expect(fs.realpathSync(started)).toBe(fs.realpathSync(active));
    expect(received).toEqual(args);
  } finally {
    if (oldFixture === undefined) delete process.env.RAGON_DESKTOP_RESCUE_FIXTURE;
    else process.env.RAGON_DESKTOP_RESCUE_FIXTURE = oldFixture;
  }
}, 60_000);

describe.skipIf(process.platform === "win32")("the installed version", () => {
  it.each(["linux", "darwin", "win32"])("is the answer of ragon-rescue to the program that was started, on %s", (platform) => {
    rescue('["/versions/0.9.13/app/Ragon"]');
    expect(installedVersion(OWN, { ...machine, platform })).toEqual(["/versions/0.9.13/app/Ragon"]);
    expect(fs.readFileSync(path.join(root, "asked"), "utf8").trim().split("\n")).toEqual(["--which", "--", OWN]);
  });

  it("is this one when the answer names it", () => {
    rescue(JSON.stringify([OWN]));
    expect(installedVersion(OWN, machine)).toBeNull();
  });

  it("is not asked for where rollback was never set up, and on another system", () => {
    rescue('["/versions/0.9.13/app/Ragon"]');
    expect(installedVersion(OWN, null)).toBeNull();
    fs.rmSync(machine.state, { recursive: true });
    expect(installedVersion(OWN, machine)).toBeNull();
    expect(fs.existsSync(path.join(root, "asked"))).toBe(false);
  });

  it("refuses with the reason while an update is unfinished", () => {
    rescue("an update or rollback is unfinished; run ragon-rescue --resume", 1);
    expect(() => installedVersion(OWN, machine)).toThrow(
      `Ragon was not started: an update or rollback is unfinished; run ragon-rescue --resume. \`${machine.rescue} --status\` says more.`,
    );
  });

  it.each(["[]", "[1]", "not json", "{}"])("refuses the answer %s", (answer) => {
    rescue(answer);
    expect(() => installedVersion(OWN, machine)).toThrow(`ragon-rescue answered ${answer}`);
  });

  it("refuses without ragon-rescue only where a record is", () => {
    expect(() => installedVersion(OWN, machine)).toThrow("Ragon was not started");
    // Every user of Windows may write such a record; ragon-rescue is the administrator's.
    expect(installedVersion(OWN, { ...machine, platform: "win32" })).toBeNull();
    fs.mkdirSync(path.join(machine.state, "1000"));
    fs.renameSync(path.join(machine.state, "record.json"), path.join(machine.state, "1000", "record.json"));
    expect(() => installedVersion(OWN, machine)).toThrow("Ragon was not started");
    fs.rmSync(path.join(machine.state, "1000", "record.json"));
    expect(installedVersion(OWN, machine)).toBeNull();
  });
});

describe.skipIf(process.platform === "win32")("starting it", () => {
  it("passes the arguments and the exit code on", async () => {
    const program = script("new", `printf '%s\\n' "$@" > '${root}/args'; exit 7`);
    expect(await startInstead([program, "first"], ["--thread", "t 1"])).toBe(7);
    expect(fs.readFileSync(path.join(root, "args"), "utf8")).toBe("first\n--thread\nt 1\n");
  });

  it("ends well while the installed version runs on", async () => {
    const program = script("new", `sleep 1; echo done > '${root}/ran'`);
    expect(await startInstead([program], [], 50)).toBe(0);
    expect(fs.existsSync(path.join(root, "ran"))).toBe(false);
    await expect.poll(() => fs.existsSync(path.join(root, "ran")), { timeout: 5_000 }).toBe(true);
  });

  it("fails when the program cannot be started", async () => {
    await expect(startInstead([path.join(root, "gone")], [])).rejects.toThrow("ENOENT");
  });
});
