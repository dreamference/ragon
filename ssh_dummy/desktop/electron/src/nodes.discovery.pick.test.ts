// The real discovery test takes an installed `ragon` only when it was built from this checkout
// (tracker #2333, as #1817 did for the admin tests): with an older release on PATH it skips and says why.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { withPathFirst } from "./platform";

const PACKAGE = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
let home = "";

beforeAll(() => {
  home = fs.mkdtempSync(path.join(os.tmpdir(), "discovery-pick-"));
  // An older release as the installer lays it out: <root>/bin/ragon with no build key beside bin.
  const bin = path.join(home, "older", "bin");
  fs.mkdirSync(bin, { recursive: true });
  fs.writeFileSync(path.join(bin, process.platform === "win32" ? "ragon.exe" : "ragon"), "");
});
afterAll(() => fs.rmSync(home, { recursive: true, force: true }));

describe("the discovery test's ragon", () => {
  it("skips, with a reason, when the ragon on PATH is not this checkout's build", () => {
    // One PATH with the older bin first: a plain copy keeps Windows's `Path` beside it as a second variable.
    const env = withPathFirst(process.env, path.join(home, "older", "bin"));
    delete env.RAGON_BIN;
    delete env.RAGON_RELEASE_GATE;
    delete env.RAGON_NODE_TEST_ISOLATED;
    const vitest = path.join(PACKAGE, "node_modules", "vitest", "vitest.mjs");
    const run = spawnSync(process.execPath, [vitest, "run", "--project", "app", "src/nodes.discovery.real.test.ts"], { cwd: PACKAGE, env, encoding: "utf8", timeout: 60_000 });
    const output = `${run.stdout}\n${run.stderr}`;
    expect(output).toContain("skipped: no ragon built from this checkout");
    expect(output).not.toMatch(/\bfailed\b/);
    expect(run.status).toBe(0);
  }, 90_000);
});
