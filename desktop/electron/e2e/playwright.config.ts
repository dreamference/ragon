// Playwright drives the built Electron app (on Linux it needs a display: `DISPLAY`, or `xvfb-run` in CI;
// macOS and Windows have their own window system).
import fs from "node:fs";
import os from "node:os";
import { defineConfig } from "@playwright/test";

// macOS's temporary folder is under /var, a link to /private/var: the app compares real paths, so a
// scratch HOME made there must already be the real one (the workers inherit this).
process.env.TMPDIR = fs.realpathSync(os.tmpdir());

export default defineConfig({
  testDir: ".",
  testMatch: /.*\.e2e\.ts/,
  // The release runs the packaged-app specs in separate steps with RAGON_REAL_E2E=1. The stand-in
  // run ignores them because a skipped spec fails its release step.
  testIgnore: process.env.RAGON_REAL_E2E === "1" ? [] : /real-app\.e2e\.ts|real-gate-approval\.e2e\.ts/,
  outputDir: "results",
  timeout: 120_000,
  retries: 0,
  workers: 1,
  reporter: "list",
});
