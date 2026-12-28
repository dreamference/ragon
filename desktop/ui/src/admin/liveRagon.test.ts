// The live tests' choice of `ragon` (tracker #1817): an installed build of another checkout is not
// taken, so that an older release on PATH skips the test instead of failing it.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { checkoutKey, checkoutPython, findRagon } from "./liveRagon";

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

  // ragon-tracker#3026: the scripts need Python 3.11, and the `python3` on PATH may be older than the checkout's own.
  it.skipIf(process.platform === "win32")("asks the checkout's own Python, then the one on PATH, and none before 3.11", () => {
    const python = (file: string, version: string) => {
      const at = path.join(root, file);
      fs.mkdirSync(path.dirname(at), { recursive: true });
      // It only tells its version.
      fs.writeFileSync(at, `#!/bin/sh\n[ "$1" = -c ] && case "$2" in *version_info*) echo ${version};; esac\n`, { mode: 0o755 });
      return at;
    };
    const old = python("old/python3", "3 9");
    const usual = python("usual/python3", "3 12");
    const bare = path.join(root, "bare");
    const own = path.join(root, "checkout");
    fs.mkdirSync(bare, { recursive: true });
    const venv = python("checkout/.venv/bin/python", "3 11");
    expect(checkoutPython(own, { PATH: path.dirname(old) })).toBe(venv);
    expect(checkoutPython(bare, { PATH: path.dirname(old) })).toBeNull();
    expect(checkoutPython(bare, { PATH: "" })).toBeNull();
    expect(checkoutPython(bare, { PATH: path.dirname(usual) })).toBe("python3");
    python("checkout/.venv/bin/python", "3 10");
    expect(checkoutPython(own, { PATH: path.dirname(usual) })).toBe("python3");
  });

  // Only a checkout with its Git directory can tell its key, and only with a Python its scripts run on.
  it.runIf(fs.existsSync(path.resolve(__dirname, "../../../../.git")) && checkoutPython())("reads this checkout's build key", () => {
    expect(checkoutKey()).toMatch(/^[0-9a-f]{12}-[0-9a-f]{12}$/);
  }, 60_000); // It starts Python and Git, each slow on a loaded machine.
});
