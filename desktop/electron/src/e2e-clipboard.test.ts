// The Electron specs must not write a clipboard that is somebody's (tracker #4185): which runs have one of
// their own, and that every spec that writes it asks first.
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { clipboardInUse } from "../e2e/private-clipboard";

const e2e = path.join(__dirname, "..", "e2e");
/** A write of its own, or a press of one of the app's Copy buttons. */
const writes = /clipboard\.(write|clear)|name: "Copy[^"]*"[^\n]*\)\.click\(|copied\./;

describe("the Electron specs and the clipboard", () => {
  it("is this run's own on a hosted runner and under xvfb-run only", () => {
    expect(clipboardInUse({ GITHUB_ACTIONS: "true", RUNNER_ENVIRONMENT: "github-hosted" }, "win32")).toBe("");
    expect(clipboardInUse({ GITHUB_ACTIONS: "true", RUNNER_ENVIRONMENT: "github-hosted" }, "darwin")).toBe("");
    expect(clipboardInUse({ XAUTHORITY: "/tmp/xvfb-run.Ab12cd/Xauthority" }, "linux")).toBe("");
    for (const [env, platform] of [
      [{ DISPLAY: ":0" }, "linux"],
      [{ DISPLAY: ":0", XAUTHORITY: "/run/user/1000/gdm/Xauthority" }, "linux"],
      [{ GITHUB_ACTIONS: "true", RUNNER_ENVIRONMENT: "self-hosted" }, "win32"],
      [{}, "win32"],
      [{}, "darwin"],
      [{ XAUTHORITY: "/tmp/xvfb-run.Ab12cd/Xauthority" }, "darwin"],
    ] as const) {
      expect(clipboardInUse(env, platform), JSON.stringify([env, platform])).not.toBe("");
    }
  });

  it("is asked about by every spec that writes it", () => {
    const writers = fs.readdirSync(e2e).filter((name) => name.endsWith(".e2e.ts") && writes.test(fs.readFileSync(path.join(e2e, name), "utf8")));
    expect(writers).toEqual(expect.arrayContaining(["preview-toolbar.e2e.ts", "real-app.e2e.ts"]));
    for (const name of writers) expect(fs.readFileSync(path.join(e2e, name), "utf8"), name).toMatch(/needsOwnClipboard\(\);/);
  });
});
