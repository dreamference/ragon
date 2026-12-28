// The diffs' title bar in a real VS Code (trackers #3965 and #4011), on Linux or macOS with a display:
//   npm run build && node test/ide-link/run-diffs.cjs <absolute path of the VS Code executable>
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const [editor] = process.argv.slice(2);
if (!editor || !path.isAbsolute(editor) || !fs.statSync(editor).isFile()) throw new Error("Pass the absolute path of the VS Code executable.");
const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ie8-")));
try {
  const [workspace, home, profile] = ["workspace", "home", "editor"].map((name) => path.join(root, name));
  for (const dir of [workspace, home, path.join(profile, "User")]) fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(workspace, ".git"), "");
  fs.writeFileSync(path.join(home, "config.toml"), "[features]\nide_native_diffs = true\n");
  const agent = path.join(root, "ragon");
  fs.writeFileSync(agent, `#!/bin/sh\nexec '${process.execPath}' '${path.join(__dirname, "stand-in-agent.cjs")}' "$@"\n`, { mode: 0o755 });
  fs.writeFileSync(path.join(profile, "User", "settings.json"), JSON.stringify({ "ragon.executable": agent, "files.autoSave": "off",
    // The title bars of the other groups show their buttons too.
    "workbench.editor.alwaysShowEditorActions": true }));
  const env = { ...process.env, HOME: home, CODEX_HOME: home, RAGON_IDE_LINK_PROFILE: profile, RAGON_IDE_LINK_NODE: process.execPath };
  delete env.ELECTRON_RUN_AS_NODE;
  const result = spawnSync(editor, [
    // Without it macOS asks in a window for the keychain that the empty home lacks, and the editor waits for the answer.
    "--use-mock-keychain",
    "--no-sandbox", "--remote-debugging-port=0", "--disable-extensions", "--disable-workspace-trust", "--disable-updates",
    "--disable-telemetry", "--skip-welcome", "--skip-release-notes", "--disable-gpu",
    "--user-data-dir", profile, "--extensions-dir", path.join(root, "extensions"),
    "--extensionDevelopmentPath=" + path.resolve(__dirname, "../.."),
    "--extensionTestsPath=" + path.join(__dirname, "suite-diffs.cjs"), workspace,
  ], { env, stdio: "inherit", timeout: 180000 });
  if (result.error) throw result.error;
  // An early exit of the editor must not count as a pass.
  if (result.status !== 0 || !fs.existsSync(path.join(home, "passed"))) throw new Error(`the diff suite failed (${result.status ?? result.signal})`);
  console.log("the diffs' title bar passed in VS Code");
} finally {
  fs.rmSync(root, { force: true, recursive: true, maxRetries: 5, retryDelay: 200 });
}
