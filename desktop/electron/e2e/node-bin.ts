// Stand-in programs (`ragon`, `gh`) written as Node scripts. On Linux and macOS a script with a
// `#!/usr/bin/env node` line is the program. Windows runs no script as a program (the app starts
// `ragon.exe` directly), so there each stand-in is an `.exe` made once by Node itself
// (`node --build-sea`): a launcher that runs the `.js` beside it with the arguments it was given.
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";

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

/**
 * Starts the real `ragon app-server` against `vllmHost` in the scratch `home` (`<home>/.ragon`),
 * reads the effective configuration over JSON-RPC (`config/read`) and returns it. Spawn errors
 * and early exits before `config/read` answers are surfaced with captured stderr.
 */
export async function readConfigFromRealAppServer(
  ragon: string,
  home: string,
  vllmHost: string,
  timeoutMs = 60_000,
): Promise<Record<string, unknown>> {
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...homeEnv(home),
    CODEX_HOME: path.join(home, ".ragon"),
    XDG_CONFIG_HOME: path.join(home, ".config"),
    XDG_DATA_HOME: path.join(home, ".local", "share"),
    LANG: "en_US.UTF-8",
    LANGUAGE: "en",
    DREAMFERENCE_VLLM_HOST: vllmHost,
  };
  delete env.DREAMFERENCE_CONFIG_PATH;
  delete env.DREAMFERENCE_RAGON_NODE;
  delete env.DREAMFERENCE_RAGON_AIRGAPPED;
  delete env.RAGON_GATE_E7_DIR;
  delete env.RAGON_GATE_ADMIN_DIR;

  const child = spawn(ragon, ["app-server"], {
    stdio: ["pipe", "pipe", "pipe"],
    env,
  });
  let stderr = "";
  child.stderr.on("data", (chunk: Buffer) => {
    stderr = (stderr + chunk.toString("utf8")).slice(-4096);
  });
  const detail = (): string => {
    const trimmed = stderr.trim();
    return trimmed ? `: ${trimmed}` : "";
  };
  const reader = readline.createInterface({ input: child.stdout });
  try {
    return await new Promise<Record<string, unknown>>((resolve, reject) => {
      let settled = false;
      let exitTimer: ReturnType<typeof setTimeout> | null = null;
      const finish = (error: Error | null, config?: Record<string, unknown>) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        if (exitTimer) clearTimeout(exitTimer);
        if (error) reject(error);
        else resolve(config!);
      };
      const timer = setTimeout(
        () => finish(new Error(`app-server did not answer config/read within ${Math.round(timeoutMs / 1000)} s${detail()}`)),
        timeoutMs,
      );
      child.once("error", (error) => {
        finish(new Error(`failed to spawn app-server (${ragon}): ${error.message}${detail()}`));
      });
      child.stdin.on("error", () => {
        // Broken pipe on early child failure is reported with exit status and stderr by `error`/`close`/`exit`.
      });
      const onPrematureExit = (code: number | null, signal: NodeJS.Signals | null) => {
        const status = code !== null ? `code ${code}` : `signal ${signal ?? "unknown"}`;
        finish(new Error(`app-server exited (${status}) before answering config/read${detail()}`));
      };
      child.once("close", onPrematureExit);
      child.once("exit", (code, signal) => {
        exitTimer = setTimeout(() => onPrematureExit(code, signal), 250);
      });
      reader.on("line", (line) => {
        const trimmed = line.trim();
        if (!trimmed.startsWith("{")) return;
        let parsed: unknown;
        try {
          parsed = JSON.parse(trimmed);
        } catch {
          return;
        }
        const message = parsed as { id?: number; result?: { config?: Record<string, unknown> }; error?: unknown };
        if (message.id === 1 && message.error !== undefined) {
          finish(new Error(`initialize failed: ${typeof message.error === "string" ? message.error : JSON.stringify(message.error)}`));
          return;
        }
        if (message.id !== 2) return;
        if (message.error !== undefined) {
          finish(new Error(`config/read failed: ${typeof message.error === "string" ? message.error : JSON.stringify(message.error)}`));
          return;
        }
        finish(null, message.result?.config ?? {});
      });

      const send = (payload: object) => {
        if (!settled && child.stdin.writable) {
          child.stdin.write(`${JSON.stringify(payload)}\n`);
        }
      };
      send({
        id: 1,
        method: "initialize",
        params: {
          clientInfo: { name: "settings-e2e", title: null, version: "0" },
          capabilities: { experimentalApi: true, requestAttestation: false },
        },
      });
      send({ method: "initialized" });
      send({ id: 2, method: "config/read", params: { includeLayers: false } });
    });
  } finally {
    reader.close();
    if (child.exitCode === null && child.signalCode === null) {
      child.kill();
    }
  }
}
