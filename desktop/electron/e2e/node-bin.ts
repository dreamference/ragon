// Stand-in programs (`ragon`, `gh`) written as Node scripts. On Linux and macOS a script with a
// `#!/usr/bin/env node` line is the program. Windows runs no script as a program (the app starts
// `ragon.exe` directly), so there each stand-in is an `.exe` made once by Node itself
// (`node --build-sea`): a launcher that runs the `.js` beside it with the arguments it was given.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

/** The file name of a stand-in: `.exe` on Windows. */
export function binName(name: string): string {
  return process.platform === "win32" ? `${name}.exe` : name;
}

let launcher: string | null = null;

/** The launcher program, built on first use and kept in the temporary folder per Node version. */
function launcherExe(): string {
  if (launcher) return launcher;
  const dir = path.join(os.tmpdir(), `ragon-e2e-launcher-${process.version}`);
  const exe = path.join(dir, "launcher.exe");
  if (!fs.existsSync(exe)) {
    fs.mkdirSync(dir, { recursive: true });
    const main = path.join(dir, "launcher.js");
    fs.writeFileSync(
      main,
      [
        'const { createRequire } = require("node:module");',
        'const script = process.execPath.replace(/\\.exe$/i, ".js");',
        "// A single executable's argv is [exe, ...arguments] or [exe, exe, ...arguments]: make it [exe, script, ...arguments].",
        "process.argv.splice(1, process.argv[1] === process.execPath ? 1 : 0, script);",
        "createRequire(script)(script);",
        "",
      ].join("\n"),
    );
    const config = path.join(dir, "sea-config.json");
    fs.writeFileSync(config, JSON.stringify({ main, output: `${exe}.partial`, disableExperimentalSEAWarning: true }));
    const built = spawnSync(process.execPath, ["--build-sea", config], { encoding: "utf8" });
    if (built.status !== 0) throw new Error(`could not build the stand-in launcher: ${built.stderr || built.stdout}`);
    fs.renameSync(`${exe}.partial`, exe);
  }
  launcher = exe;
  return exe;
}

/** Writes the Node `source` as the program `file` (named with `binName`). */
export function writeBin(file: string, source: string): void {
  if (process.platform !== "win32") {
    fs.writeFileSync(file, source);
    fs.chmodSync(file, 0o755);
    return;
  }
  fs.writeFileSync(file.replace(/\.exe$/i, ".js"), source);
  fs.copyFileSync(launcherExe(), file);
}

/**
 * The environment that puts a scratch `home` where the app looks for a user's folders: HOME on Linux
 * and macOS; on Windows the app's data folder is under %LOCALAPPDATA% (ragon-rs/vectors/app-data-folder.json),
 * so that is pointed at `<home>/.local/share`, the same place the other platforms use.
 */
export function homeEnv(home: string): Record<string, string> {
  if (process.platform !== "win32") return { HOME: home };
  return { HOME: home, USERPROFILE: home, LOCALAPPDATA: path.join(home, ".local", "share"), APPDATA: path.join(home, ".config") };
}
