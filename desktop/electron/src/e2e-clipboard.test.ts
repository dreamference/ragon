// The Electron specs must not write a clipboard that is somebody's (tracker #4185): which display such a
// case gets, and that every spec that writes the clipboard asks for it and starts Electron on it.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it } from "vitest";

import { ownClipboard, type OwnClipboard } from "../e2e/private-clipboard";

const e2e = path.join(__dirname, "..", "e2e");
/** A write of its own, or a press of one of the app's Copy buttons. */
const writes = /clipboard\.(write|clear)|name: "Copy[^"]*"[^\n]*\)\.click\(|copied\./;

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-clipboard-test-"));
afterAll(() => fs.rmSync(scratch, { recursive: true, force: true }));
/** A program that stands where Xvfb would. */
function program(name: string, script: string): string {
  const file = path.join(scratch, name);
  fs.writeFileSync(file, `#!/bin/sh\n${script}\n`, { mode: 0o755 });
  return file;
}

// A desktop that looks, by its authority file's name, like xvfb-run's, and is not.
const somebodys = { DISPLAY: ":0", WAYLAND_DISPLAY: "wayland-0", XAUTHORITY: "/tmp/xvfb-run.Ab12cd/Xauthority" };
const hosted = { GITHUB_ACTIONS: "true", RUNNER_ENVIRONMENT: "github-hosted" };

describe("the Electron specs and the clipboard", () => {
  it.skipIf(process.platform === "win32")("on Linux takes a display of its own, never the one it was run from", async () => {
    const xvfb = program("Xvfb", 'echo "$@" > "$0.args"; echo 77 >&3; exec sleep 60');
    const own = (await ownClipboard(somebodys, "linux", xvfb)) as OwnClipboard;
    const authority = own.env.XAUTHORITY!;
    try {
      expect(own.env.DISPLAY).toBe(":77");
      expect(authority).not.toBe(somebodys.XAUTHORITY);
      expect(fs.readFileSync(`${xvfb}.args`, "utf8")).toContain(`-auth ${authority}`);
      expect(fs.statSync(authority).size).toBeGreaterThan(16);
      expect("WAYLAND_DISPLAY" in own.env && own.env.WAYLAND_DISPLAY === undefined).toBe(true);
      expect(own.args).toEqual(["--ozone-platform=x11"]);
    } finally {
      await own.end();
    }
    expect(fs.existsSync(authority)).toBe(false);
  });

  it("on Linux is skipped, with the reason, where no X server can be started", async () => {
    const broken = process.platform === "win32" ? [] : [program("broken", "exit 1")];
    for (const xvfb of [path.join(scratch, "no-such-Xvfb"), ...broken]) {
      for (const env of [somebodys, hosted]) {
        expect(await ownClipboard(env, "linux", xvfb), xvfb).toContain("no X server of its own");
      }
    }
  });

  it("on Windows and macOS runs on a hosted runner only", async () => {
    for (const platform of ["win32", "darwin"] as const) {
      expect(await ownClipboard(hosted, platform)).toMatchObject({ env: {}, args: [] });
      for (const env of [{}, somebodys, { GITHUB_ACTIONS: "true", RUNNER_ENVIRONMENT: "self-hosted" }]) {
        expect(typeof (await ownClipboard(env, platform)), JSON.stringify([env, platform])).toBe("string");
      }
    }
  });

  it("is asked for by every spec that writes it, and handed to Electron", () => {
    const writers = fs.readdirSync(e2e).filter((name) => name.endsWith(".e2e.ts") && writes.test(fs.readFileSync(path.join(e2e, name), "utf8")));
    expect(writers).toEqual(expect.arrayContaining(["preview-toolbar.e2e.ts", "real-app.e2e.ts"]));
    for (const name of writers) {
      const spec = fs.readFileSync(path.join(e2e, name), "utf8");
      expect(spec, name).toMatch(/const own = await needsOwnClipboard\(\);/);
      expect(spec, name).toMatch(/own\.env\b/);
      expect(spec, name).toMatch(/own\.args\b/);
    }
  });
});
