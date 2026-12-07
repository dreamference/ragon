// T8 runner for `ragon-admin audit egress --ide` (dreamference/audit/ide_editor_session.py, IDE_RUNNER).
// Started as `node egress-run.mjs` under the audit's strace. Opens the already-cached VS Code on
// RAGON_IDE_AUDIT_WORKSPACE with the audit's user-data and extensions directories, the extension
// loaded and `ragon.executable` set to RAGON_IDE_AUDIT_RAGON, sends RAGON_IDE_AUDIT_PROMPT from a
// headless panel, and writes RAGON_IDE_AUDIT_RESULT ({replied, extension_host_pid, editor_executable};
// the suite writes the last two from inside the extension host). Downloads nothing: with no cached
// editor it says so and exits non-zero, which the audit reports as unproven, never as a pass.
// The directories are the audit's: this script creates and removes nothing of its own.
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { userInfo } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";
import { runTests } from "@vscode/test-electron";

const here = path.dirname(fileURLToPath(import.meta.url));
const extensionDevelopmentPath = path.resolve(here, "..", "..");
const need = (name) => {
  const value = process.env[name];
  if (!value) {
    console.error(`egress-run: ${name} is not set`);
    process.exit(2);
  }
  return value;
};
const ragon = need("RAGON_IDE_AUDIT_RAGON");
const workspace = need("RAGON_IDE_AUDIT_WORKSPACE");
const userDataDir = need("RAGON_IDE_AUDIT_USER_DATA_DIR");
const extensionsDir = need("RAGON_IDE_AUDIT_EXTENSIONS_DIR");
const resultPath = need("RAGON_IDE_AUDIT_RESULT");
need("RAGON_IDE_AUDIT_PROMPT");

const fail = (message, code = 1) => {
  console.error(`egress-run: ${message}`);
  try {
    writeFileSync(resultPath, JSON.stringify({ replied: false }));
  } catch {
    // The audit reads a missing result as unproven.
  }
  process.exit(code);
};

// The editor build `npm run test:e2e` cached; nothing is downloaded while traced. The audit points
// HOME at a throwaway home, so the cache is found by the account's own home (or RAGON_VSCODE_TEST_CACHE).
const cachePath =
  process.env.RAGON_VSCODE_TEST_CACHE || path.join(userInfo().homedir, ".cache", "dreamference", "vscode-test");
let build;
try {
  build = readdirSync(cachePath).filter((name) => name.startsWith("vscode-")).sort().at(-1);
} catch {
  build = undefined;
}
const vscodeExecutablePath = build ? path.join(cachePath, build, "code") : undefined;
if (!vscodeExecutablePath || !existsSync(vscodeExecutablePath)) {
  fail(`no cached VS Code under ${cachePath}: run \`xvfb-run -a npm run test:e2e\` in ide/vscode once, with network.`, 3);
}

// The extension loads dist/ (package.json "main"): always rebuilt, so a stale build never runs without the e2e hook.
const tsc = spawnSync(process.execPath, [path.join(extensionDevelopmentPath, "node_modules", "typescript", "bin", "tsc"), "-p", "."], {
  cwd: extensionDevelopmentPath,
  stdio: "ignore",
});
if (tsc.status !== 0) fail("the extension could not be built (tsc failed)");

// Machine-scope settings live in the user's settings: keep the audit's switches, add the executable.
const settingsFile = path.join(userDataDir, "User", "settings.json");
mkdirSync(path.dirname(settingsFile), { recursive: true });
let settings = {};
try {
  settings = JSON.parse(readFileSync(settingsFile, "utf8"));
} catch {
  settings = {};
}
writeFileSync(settingsFile, JSON.stringify({ ...settings, "ragon.executable": ragon }, null, 2));

let code = 1;
try {
  code = await runTests({
    vscodeExecutablePath,
    extensionDevelopmentPath,
    extensionTestsPath: path.join(here, "suite", "egress.cjs"),
    launchArgs: [workspace, "--user-data-dir", userDataDir, "--extensions-dir", extensionsDir, "--disable-gpu", "--disable-workspace-trust"],
    extensionTestsEnv: { RAGON_VSCODE_E2E: "1" },
  });
} catch (error) {
  console.error(`egress-run: ${error instanceof Error ? error.message : String(error)}`);
}
process.exit(code === 0 ? 0 : 1);
