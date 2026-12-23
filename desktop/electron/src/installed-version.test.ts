// The app at its old path on a Linux machine that keeps two versions (tracker #216): real child
// processes, with a `ragon-rescue` that gives one answer.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { installedVersion, type Machine, startInstead } from "./installed-version";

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

describe.skipIf(process.platform === "win32")("the installed version", () => {
  it("is the answer of ragon-rescue to the program that was started", () => {
    rescue('["/versions/0.9.13/app/Ragon"]');
    expect(installedVersion(OWN, machine)).toEqual(["/versions/0.9.13/app/Ragon"]);
    expect(fs.readFileSync(path.join(root, "asked"), "utf8").trim().split("\n")).toEqual(["--which", "--", OWN]);
  });

  it("is this one when the answer names it", () => {
    rescue(JSON.stringify([OWN]));
    expect(installedVersion(OWN, machine)).toBeNull();
  });

  it("is not asked for where rollback was never set up, and on another system", () => {
    rescue('["/versions/0.9.13/app/Ragon"]');
    expect(installedVersion(OWN, { ...machine, platform: "darwin" })).toBeNull();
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
