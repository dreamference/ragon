// The Windows sandbox fixture of the packaged approval specs (#6896): what it puts into a scratch home.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";
import { SANDBOX_FILES, withWindowsSandbox } from "../e2e/windows-sandbox";

let root = "";
let own = "";
let home = "";

beforeEach(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "windows-sandbox-"));
  own = path.join(root, "own");
  home = path.join(root, "scratch");
  fs.mkdirSync(home);
  for (const file of [...SANDBOX_FILES, "config.toml", "auth.json"]) {
    fs.mkdirSync(path.dirname(path.join(own, file)), { recursive: true });
    fs.writeFileSync(path.join(own, file), `own ${file}`);
  }
});

afterEach(() => fs.rmSync(root, { recursive: true, force: true }));

test("a scratch home on Windows gets the two setup files and nothing else of the account", () => {
  withWindowsSandbox(home, "win32", own);
  const copied = (fs.readdirSync(path.join(home, ".ragon"), { recursive: true }) as string[])
    .filter((file) => fs.statSync(path.join(home, ".ragon", file)).isFile());
  expect(copied.sort()).toEqual([...SANDBOX_FILES].sort());
  for (const file of SANDBOX_FILES) expect(fs.readFileSync(path.join(home, ".ragon", file), "utf8")).toBe(`own ${file}`);
});

test.each(SANDBOX_FILES)("without %s it says what to run and copies nothing", (file) => {
  fs.rmSync(path.join(own, file));
  expect(() => withWindowsSandbox(home, "win32", own)).toThrow(/ragon sandbox setup --elevated/);
  expect(fs.existsSync(path.join(home, ".ragon"))).toBe(false);
});

test.each(["linux", "darwin"] as const)("on %s the scratch home stays as it was", (platform) => {
  withWindowsSandbox(home, platform, own);
  expect(fs.readdirSync(home)).toEqual([]);
});
