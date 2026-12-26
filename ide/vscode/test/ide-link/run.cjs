// Run with the VS Code executable and either the branded TUI or --vsix <release archive> on Linux.
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const [editor, mode, archive] = process.argv.slice(2);
const packaged = mode === "--vsix";
if (![editor, packaged ? archive : mode].every(file => file && path.isAbsolute(file) && fs.statSync(file).isFile())) {
  throw new Error("Pass absolute paths: <VS Code> <TUI> or <VS Code> --vsix <archive>.");
}
if (packaged && process.platform !== "linux") {
  throw new Error("Run the installed VSIX test on Linux.");
}
const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ie8-")));
try {
  const workspace = path.join(root, "workspace");
  const home = path.join(root, "home");
  fs.mkdirSync(workspace);
  fs.mkdirSync(home);
  const extensions = path.join(root, "extensions");
  const profile = ["--user-data-dir", path.join(root, "editor"), "--extensions-dir", extensions];
  const env = { ...process.env, CODEX_HOME: home };
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.RAGON_IE8_INSTALLED_DIR;
  let developmentPath = path.resolve(__dirname, "../..");
  if (packaged) {
    // Load only a test harness as a development extension, so the checkout cannot mask a broken VSIX.
    developmentPath = path.join(root, "test-extension");
    fs.mkdirSync(developmentPath);
    fs.writeFileSync(path.join(developmentPath, "package.json"), JSON.stringify({
      name: "ide-link-test", publisher: "fixture", version: "0.0.1", engines: { vscode: "^1.96.0" },
    }));
    Object.assign(env, {
      RAGON_IE8_INSTALLED_DIR: extensions,
      HOME: home,
      XDG_CONFIG_HOME: path.join(home, "config"),
      XDG_CACHE_HOME: path.join(home, "cache"),
      XDG_DATA_HOME: path.join(home, "data"),
    });
    run(path.join(path.dirname(editor), "bin", "code"), [...profile, "--install-extension", archive], env);
  } else {
    env.RAGON_IE8_TUI = mode;
    require("esbuild").buildSync({
      entryPoints: [path.join(developmentPath, "src", "approvals.ts")],
      outfile: path.join(home, "approvals.cjs"), bundle: true, platform: "node", external: ["vscode"],
      nodePaths: [path.join(developmentPath, "node_modules")],
    });
  }
  run(editor, [
    // The unpacked editor has no setuid sandbox helper or AppArmor profile, and Ubuntu 24.04 (the
    // release runner) refuses it unprivileged user namespaces: it aborts at start without this.
    ...(packaged ? ["--no-sandbox"] : ["--disable-extensions"]),
    "--disable-workspace-trust", "--disable-updates", "--disable-telemetry",
    "--skip-welcome", "--skip-release-notes", "--disable-gpu",
    ...profile,
    "--extensionDevelopmentPath=" + developmentPath,
    "--extensionTestsPath=" + path.join(__dirname, "suite.cjs"), workspace,
  ], env);
  // A pre-existing editor or an early editor exit must not count as a successful test.
  if (!fs.existsSync(path.join(home, "passed"))) throw new Error("IDE-link suite did not complete");
} finally {
  fs.rmSync(root, { force: true, recursive: true, maxRetries: 5, retryDelay: 200 });
}

function run(executable, args, env) {
  const result = spawnSync(executable, args, { env, stdio: "inherit", timeout: 120000 });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${path.basename(executable)} exited with ${result.status ?? result.signal}`);
}
