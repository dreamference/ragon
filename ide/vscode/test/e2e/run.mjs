// T7 (real editor): runs the extension-host suite in VS Code through @vscode/test-electron.
// Needs a display, so the script is `xvfb-run -a npm run test:e2e`. The VS Code build is cached
// outside the worktree (~/.cache/dreamference/vscode-test). Offline with no cached build, the run
// says SKIPPED and exits 0; a missing display is NOT a skip: it exits 2 and says why.
import { mkdtempSync, readdirSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { runTests } from "@vscode/test-electron";

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionDevelopmentPath = path.resolve(here, "..", "..");
const cachePath = path.join(homedir(), ".cache", "dreamference", "vscode-test");
const version = process.env.RAGON_VSCODE_VERSION || "1.96.0"; // the engines floor; "stable" runs too (T7)

if (!process.env.DISPLAY && !process.env.WAYLAND_DISPLAY) {
  console.error("test:e2e: not run: no display. Run it as `xvfb-run -a npm run test:e2e`.");
  process.exit(2);
}

const userDataDir = mkdtempSync(path.join(tmpdir(), "ragon-vscode-e2e-"));
const hadCache = (() => {
  try {
    return readdirSync(cachePath).length > 0;
  } catch {
    return false;
  }
})();

try {
  const code = await runTests({
    version,
    cachePath,
    extensionDevelopmentPath,
    extensionTestsPath: path.join(here, "suite", "index.cjs"),
    launchArgs: ["--user-data-dir", userDataDir, "--disable-gpu", "--disable-workspace-trust"],
  });
  process.exit(code);
} catch (error) {
  const message = error instanceof Error ? error.message : String(error);
  if (!hadCache && /ENOTFOUND|ECONNREFUSED|ETIMEDOUT|EAI_AGAIN|network|fetch failed/i.test(message)) {
    console.log(`test:e2e: SKIPPED: offline and no cached VS Code under ${cachePath}.`);
    process.exit(0);
  }
  console.error(`test:e2e: ${message}`);
  process.exit(1);
}
