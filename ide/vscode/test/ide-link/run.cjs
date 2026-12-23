// Run with the VS Code executable and the branded TUI binary for the platform under test.
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const [editor, tui] = process.argv.slice(2);
if (![editor, tui].every(file => file && path.isAbsolute(file) && fs.statSync(file).isFile())) {
  throw new Error("Pass absolute paths to the VS Code executable and the shipped TUI.");
}
const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ie8-")));
try {
  const workspace = path.join(root, "workspace");
  const home = path.join(root, "home");
  fs.mkdirSync(workspace);
  fs.mkdirSync(home);
  const env = { ...process.env, CODEX_HOME: home, RAGON_IE8_TUI: tui };
  delete env.ELECTRON_RUN_AS_NODE;
  const result = spawnSync(editor, [
    "--disable-extensions", "--disable-workspace-trust", "--disable-updates", "--disable-telemetry",
    "--skip-welcome", "--skip-release-notes", "--disable-gpu",
    "--user-data-dir", path.join(root, "editor"), "--extensions-dir", path.join(root, "extensions"),
    "--extensionDevelopmentPath=" + path.resolve(__dirname, "../.."),
    "--extensionTestsPath=" + path.join(__dirname, "suite.cjs"), workspace,
  ], {
    env,
    stdio: "inherit", timeout: 120000,
  });
  if (result.error) throw result.error;
  // A pre-existing editor or an early editor exit must not count as a successful test.
  if (result.status !== 0 || !fs.existsSync(path.join(home, "passed"))) throw new Error("IE-8 failed");
} finally {
  fs.rmSync(root, { force: true, recursive: true, maxRetries: 5, retryDelay: 200 });
}
