// Run with the VS Code executable and the branded ragon binary for the platform under test.
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const extRoot = path.resolve(__dirname, "../..");

function isExecutableFile(candidate) {
  if (!candidate || !path.isAbsolute(candidate)) return false;
  try {
    const stat = fs.statSync(candidate);
    if (!stat.isFile()) return false;
    if (process.platform !== "win32") {
      fs.accessSync(candidate, fs.constants.X_OK);
      if ((stat.mode & 0o111) === 0) return false;
    }
    return true;
  } catch {
    return false;
  }
}

function findOnPath(names) {
  const sep = process.platform === "win32" ? ";" : ":";
  const dirs = (process.env.PATH || process.env.Path || "").split(sep).filter(Boolean);
  for (const dir of dirs) {
    if (!path.isAbsolute(dir)) continue;
    for (const name of names) {
      const full = path.join(dir, name);
      if (isExecutableFile(full)) return full;
    }
  }
  return null;
}

const [argEditor, argTui] = process.argv.slice(2);
const editor =
  argEditor ||
  process.env.RAGON_VSCODE_BIN ||
  findOnPath(process.platform === "win32" ? ["code.exe", "code.cmd", "codium.cmd"] : ["code", "codium"]);
const defaultInstallBin = path.join(
  os.homedir(),
  ...(process.platform === "win32" ? ["AppData", "Local", "Programs", "Ragon", "bin", "ragon.exe"] : [".local", "bin", "ragon"]),
);
const tui =
  argTui ||
  process.env.RAGON_BIN ||
  process.env.RAGON_REAL_BIN ||
  findOnPath(process.platform === "win32" ? ["ragon.exe"] : ["ragon"]) ||
  (isExecutableFile(defaultInstallBin) ? defaultInstallBin : null);

if (![editor, tui].every(isExecutableFile)) {
  throw new Error("Pass absolute paths to the VS Code executable and the shipped TUI (or set RAGON_VSCODE_BIN and RAGON_BIN).");
}

// Build dist/extension.js, dist/ipc.js and dist/context.js so activation always loads current src/.
const npmCmd = process.platform === "win32" ? "npm.cmd" : "npm";
const built = spawnSync(npmCmd, ["run", "build"], {
  cwd: extRoot,
  stdio: "inherit",
  shell: process.platform === "win32",
});
if (built.error) throw built.error;
if (built.status !== 0) throw new Error("npm run build failed before ide-link run");

const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ie8-")));
try {
  const workspace = path.join(root, "workspace");
  const home = path.join(root, "home");
  const userHome = path.join(root, "user-home");
  const runtimeDir = path.join(root, "runtime");
  const editorDir = path.join(root, "editor");
  const panelMedia = path.join(root, "panel-media");
  fs.mkdirSync(workspace, { recursive: true });
  fs.mkdirSync(home, { recursive: true });
  fs.mkdirSync(path.join(userHome, ".config"), { recursive: true });
  fs.mkdirSync(path.join(userHome, ".local", "share"), { recursive: true });
  fs.mkdirSync(runtimeDir, { recursive: true, mode: 0o700 });
  fs.mkdirSync(path.join(editorDir, "User"), { recursive: true });
  fs.mkdirSync(panelMedia, { recursive: true });

  // Point the machine-scoped ragon.executable setting at the built launcher under test.
  fs.writeFileSync(
    path.join(editorDir, "User", "settings.json"),
    JSON.stringify({ "ragon.executable": tui }, null, 2),
  );

  // Bundle the real desktop/ui bridge + RpcClient + store webview client into scratch media.
  const esbuildBin = path.join(
    extRoot,
    "node_modules",
    ".bin",
    process.platform === "win32" ? "esbuild.cmd" : "esbuild",
  );
  const panelBundle = path.join(panelMedia, "panel-client.js");
  const bundled = spawnSync(
    esbuildBin,
    [
      path.join(__dirname, "panel-client.ts"),
      "--bundle",
      "--platform=browser",
      "--format=iife",
      "--target=es2022",
      "--outfile=" + panelBundle,
    ],
    { cwd: extRoot, stdio: "inherit", shell: process.platform === "win32" },
  );
  if (bundled.error) throw bundled.error;
  if (bundled.status !== 0) throw new Error("esbuild failed for panel-client.ts");

  const env = {
    ...process.env,
    HOME: userHome,
    USERPROFILE: userHome,
    XDG_CONFIG_HOME: path.join(userHome, ".config"),
    XDG_DATA_HOME: path.join(userHome, ".local", "share"),
    XDG_RUNTIME_DIR: runtimeDir,
    CODEX_HOME: home,
    RAGON_IE8_TUI: tui,
    RAGON_IDE_LINK_PANEL_BUNDLE: panelBundle,
  };
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.DREAMFERENCE_RAGON_AIRGAPPED;
  delete env.DREAMFERENCE_CONFIG_PATH;
  delete env.DREAMFERENCE_VLLM_HOST;

  const result = spawnSync(editor, [
    "--no-sandbox",
    "--disable-extensions", "--disable-workspace-trust", "--disable-updates", "--disable-telemetry",
    "--skip-welcome", "--skip-release-notes", "--disable-gpu",
    "--user-data-dir", editorDir, "--extensions-dir", path.join(root, "extensions"),
    "--extensionDevelopmentPath=" + extRoot,
    "--extensionTestsPath=" + path.join(__dirname, "suite-app-server.cjs"), workspace,
  ], {
    env,
    stdio: "inherit", timeout: 180000,
  });
  if (result.error) throw result.error;
  // A pre-existing editor or an early editor exit must not count as a successful test.
  const markerFile = path.join(home, "passed");
  const marker = fs.existsSync(markerFile) ? fs.readFileSync(markerFile, "utf8").trim() : "";
  if (result.status !== 0 || marker !== "IE-8+APP-SERVER") {
    throw new Error(`IE-8/app-server suite failed (status=${result.status}, marker=${JSON.stringify(marker)})`);
  }
} finally {
  fs.rmSync(root, { force: true, recursive: true, maxRetries: 5, retryDelay: 200 });
}
