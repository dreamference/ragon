// Tracker #2788: the Windows app holds the two helpers of the elevated sandbox beside its `ragon.exe`,
// where Codex looks for them, and packaging stops when one is missing. Runs on every system: the
// platform is named to forge.config.js, and no file of the real resources/ folder is read or written.
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

const require = createRequire(import.meta.url);
const CONFIG = require.resolve("../forge.config.js");
const HELPERS = ["codex-windows-sandbox-setup.exe", "codex-command-runner.exe"];
const scratch: string[] = [];

/** forge.config.js as a build on `platform` reads it, with every bundled binary staged. */
function configOn(platform: NodeJS.Platform) {
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  const exists = fs.existsSync;
  const staged = path.join(path.dirname(CONFIG), "resources") + path.sep;
  const spy = vi.spyOn(fs, "existsSync").mockImplementation((file) => String(file).startsWith(staged) || exists(file));
  Object.defineProperty(process, "platform", { ...real, value: platform });
  try {
    delete require.cache[CONFIG];
    return require(CONFIG);
  } finally {
    Object.defineProperty(process, "platform", real);
    delete require.cache[CONFIG];
    spy.mockRestore();
  }
}

/** A packaged Windows app's folder holding `programs` in resources/. */
function packaged(programs: string[]): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-package-test-"));
  scratch.push(dir);
  fs.mkdirSync(path.join(dir, "resources"));
  for (const name of programs) fs.writeFileSync(path.join(dir, "resources", name), "");
  return dir;
}

const postPackage = (dir: string) => configOn("win32").hooks.postPackage({}, { platform: "win32", outputPaths: [dir] });

afterEach(() => {
  for (const dir of scratch.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

describe("the Windows app package", () => {
  it("bundles the sandbox's two helpers beside ragon.exe", () => {
    const bundled = configOn("win32").packagerConfig.extraResource.map((file: string) => path.basename(file));
    expect(bundled).toEqual(expect.arrayContaining(["ragon.exe", ...HELPERS]));
  });

  it("bundles no sandbox helper on Linux", () => {
    const bundled = configOn("linux").packagerConfig.extraResource.map((file: string) => path.basename(file));
    expect(bundled.filter((name: string) => name.includes("sandbox") || name.includes("command-runner"))).toEqual([]);
  });

  it.each(HELPERS)("fails packaging without %s", async (missing) => {
    const dir = packaged(["ragon.exe", ...HELPERS.filter((name) => name !== missing)]);
    await expect(postPackage(dir)).rejects.toThrow(`resources has no ${missing}`);
  });

  it("goes on to the fuses when both helpers are there, or no ragon.exe is bundled", async () => {
    // These folders hold no Ragon.exe, so the next step, flipping its fuses, is what fails.
    for (const programs of [["ragon.exe", ...HELPERS], []]) {
      await expect(postPackage(packaged(programs))).rejects.toThrow(/Ragon\.exe/);
    }
  });
});
