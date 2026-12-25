import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, it } from "vitest";
import { launcherExe } from "../e2e/node-bin";

let dir = "";
beforeEach(() => { dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "launcher-"))); });
afterEach(() => { fs.rmSync(dir, { recursive: true, force: true }); });

// The stand-ins are made this way on Windows only; Linux proves the same steps. A Mac refuses a changed, unsigned program.
// It copies and rewrites Node's own program of over 100 MB: 2.5 s on an idle machine, over vitest's 5 s limit on a busy one.
it.skipIf(process.platform === "darwin")("a stand-in program built by an older Node runs the script beside it with its arguments", () => {
  const program = path.join(dir, "ragon.exe");
  fs.copyFileSync(launcherExe(path.join(dir, "launcher"), false), program);
  fs.writeFileSync(path.join(dir, "ragon.js"), 'console.log(JSON.stringify(process.argv.slice(1))); process.exit(7);');
  const run = spawnSync(program, ["app-server", "--with space", ""], { encoding: "utf8" });
  expect(run.stderr).toBe("");
  expect(JSON.parse(run.stdout)).toEqual([path.join(dir, "ragon.js"), "app-server", "--with space", ""]);
  expect(run.status).toBe(7);
  expect(fs.readdirSync(path.join(dir, "launcher")).filter((name) => /partial|blob|\.exe\./.test(name))).toEqual([]);
}, 60_000);
