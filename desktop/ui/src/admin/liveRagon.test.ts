// The live tests' choice of `ragon` (tracker #1817): an installed build of another checkout is not
// taken, so that an older release on PATH skips the test instead of failing it.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { checkoutKey, findRagon } from "./liveRagon";

const NAME = process.platform === "win32" ? "ragon.exe" : "ragon";
let root = "";

/** An installed `ragon` as the installer lays it out: `<root>/bin/ragon` with the build's key beside `bin`. */
function installed(folder: string, key: string | null): string {
  const bin = path.join(root, folder, "bin");
  fs.mkdirSync(bin, { recursive: true });
  fs.writeFileSync(path.join(bin, NAME), "");
  if (key !== null) fs.writeFileSync(path.join(root, folder, "build-key"), `${key}\n`);
  return path.join(bin, NAME);
}

beforeAll(() => {
  root = fs.mkdtempSync(path.join(os.tmpdir(), "live-ragon-"));
});
afterAll(() => fs.rmSync(root, { recursive: true, force: true }));

describe("the ragon a live test runs", () => {
  const own = () => "this-checkout";

  it("does not take an installed build of another checkout, or one without a key", () => {
    for (const program of [installed("older", "another"), installed("release", null)]) {
      expect(findRagon({ PATH: path.dirname(program) }, own)).toBeNull();
    }
  });

  it("takes this checkout's build, the named one, and a release gate's", () => {
    const mine = installed("mine", "this-checkout");
    expect(findRagon({ PATH: path.dirname(mine) }, own)).toBe(mine);
    const other = installed("other", "another");
    expect(findRagon({ PATH: path.dirname(other), RAGON_BIN: other }, own)).toBe(other);
    expect(findRagon({ PATH: path.dirname(other), RAGON_RELEASE_GATE: "1" }, own)).toBe(other);
    expect(findRagon({ PATH: path.dirname(mine) }, () => null)).toBeNull();
  });

  // Only a checkout with its Git directory can tell its key; an exported tree skips every installed build.
  it.runIf(fs.existsSync(path.resolve(__dirname, "../../../../.git")))("reads this checkout's build key", () => {
    expect(checkoutKey()).toMatch(/^[0-9a-f]{12}-[0-9a-f]{12}$/);
  }, 60_000); // Above the 30 s that `checkoutKey` gives the Python and Git it starts.
});
