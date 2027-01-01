// Playwright drives the built Electron app (on Linux it needs a display: `DISPLAY`, or `xvfb-run` in CI;
// macOS and Windows have their own window system).
import fs from "node:fs";
import os from "node:os";
import { defineConfig } from "@playwright/test";

// macOS's temporary folder is under /var, a link to /private/var: the app compares real paths, so a
// scratch HOME made there must already be the real one (the workers inherit this).
process.env.TMPDIR = fs.realpathSync(os.tmpdir());
// Windows may name it in its short form (RUNNER~1): git and the app answer with the long one (tracker #2712).
if (process.platform === "win32") process.env.TEMP = process.env.TMP = fs.realpathSync.native(os.tmpdir());

export default defineConfig({
  testDir: ".",
  // The MCP proof has its own opt-in and does not change the release's real-app test count.
  testMatch: process.env.RAGON_MCP_SIGNIN_E2E === "1" ? /mcp-signin\.e2e\.ts$/ : /^(?!.*mcp-signin\.e2e\.ts$).*\.e2e\.ts$/,
  // The packaged-app specs (real-*.e2e.ts, os-menu.e2e.ts) run in their own steps with their own variable;
  // in the stand-in run they would only be reported as skipped, and the release build fails a run with a
  // skipped spec. real-command-review.e2e.ts and real-node.e2e.ts have their own opt-in and are not part of
  // the RAGON_REAL_E2E count.
  testIgnore: [
    ...(process.env.RAGON_REAL_E2E === "1" ? [] : [/real-(?!command-review\.|node\.).*\.e2e\.ts$/]),
    ...(process.env.RAGON_REVIEW_E2E_APP ? [] : [/real-command-review\.e2e\.ts$/]),
    ...(process.env.RAGON_E2E_REAL_NODE === "1" ? [] : [/real-node\.e2e\.ts$/]),
    ...(process.env.RAGON_E2E_DEB ? [] : [/os-menu\.e2e\.ts$/]),
    // Two packaged versions, made by runs/6908.sh.
    ...(process.env.RAGON_UPGRADE_E2E_KIT ? [] : [/app-upgrade\.e2e\.ts$/]),
    ...(process.env.RAGON_PACKAGED_START_APP ? [] : [/packaged-start\.e2e\.ts$/]),
    // Pictures for the documentation, taken by hand.
    ...(process.env.RAGON_DOCS_PICTURES ? [] : [/docs-pictures\.e2e\.ts$/]),
    // Admin entry has its own step with a disposable primary.
    ...(process.env.RAGON_GATE_ADMIN_CASE ? [] : [/admin-entry\.e2e\.ts$/]),
    // A first sign-in needs the primary that scripts/desktop_first_signin_check.py starts.
    ...(process.env.RAGON_GATE_FIRST_SIGNIN ? [] : [/gate-first-signin\.e2e\.ts$/]),
  ],
  outputDir: "results",
  timeout: 120_000,
  retries: 0,
  workers: 1,
  reporter: "list",
});
