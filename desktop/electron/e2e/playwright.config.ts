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
  // The packaged-app specs (real-app.e2e.ts, real-node.e2e.ts, os-menu.e2e.ts) run in their own steps with
  // their own variable; in the stand-in run they would only be reported as skipped, and the release build
  // fails a run with a skipped spec.
  testIgnore: [
    ...(process.env.RAGON_REAL_E2E === "1" ? [] : [/real-app\.e2e\.ts/]),
    ...(process.env.RAGON_E2E_REAL_NODE === "1" ? [] : [/real-node\.e2e\.ts/]),
    ...(process.env.RAGON_E2E_DEB ? [] : [/os-menu\.e2e\.ts/]),
  ],
  outputDir: "results",
  timeout: 120_000,
  retries: 0,
  workers: 1,
  reporter: "list",
});
