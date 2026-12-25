// Stand-in programs (`ragon`, `gh`) written as Node scripts. On Linux and macOS a script with a
// `#!/usr/bin/env node` line is the program. Windows runs no script as a program (the app starts
// `ragon.exe` directly), so there each stand-in is an `.exe` made once by Node itself
// (a single executable application): a launcher that runs the `.js` beside it with the arguments it was given.
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";

/** The file name of a stand-in: `.exe` on Windows. */
export function binName(name: string): string {
  return process.platform === "win32" ? `${name}.exe` : name;
}

let launcher: string | null = null;

function nodeAtLeast(major: number, minor: number): boolean {
  const [here, hereMinor] = process.versions.node.split(".").map(Number);
  return here > major || (here === major && hereMinor >= minor);
}

function runNode(args: string[]): void {
  const run = spawnSync(process.execPath, args, { encoding: "utf8" });
  if (run.status !== 0) throw new Error(`could not build the stand-in launcher: ${run.stderr || run.stdout}`);
}

/**
 * The launcher program, built on first use and kept per Node version in the folder `dir`. Node 25.5 and
 * later write it in one step (`--build-sea`); an older Node (the release builds with 22) writes the data
 * alone, and `postject` puts it into a copy of Node.
 */
export function launcherExe(
  dir = path.join(os.tmpdir(), `ragon-e2e-launcher-${process.version}`),
  oneStep = nodeAtLeast(25, 5),
): string {
  if (launcher?.startsWith(dir + path.sep)) return launcher;
  const exe = path.join(dir, "launcher.exe");
  if (!fs.existsSync(exe)) {
    fs.mkdirSync(dir, { recursive: true });
    // Test files run in several processes: each builds its own, and the last to finish names it.
    const main = path.join(dir, `launcher-${process.pid}.js`);
    const partial = `${exe}.${process.pid}`;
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
    const config = path.join(dir, `sea-config-${process.pid}.json`);
    const output = oneStep ? partial : `${partial}.blob`;
    fs.writeFileSync(config, JSON.stringify({ main, output, disableExperimentalSEAWarning: true }));
    if (oneStep) runNode(["--build-sea", config]);
    else {
      runNode(["--experimental-sea-config", config]);
      fs.copyFileSync(process.execPath, partial);
      // The marker Node looks for in its own binary (Node's documentation, "Single executable applications").
      runNode([createRequire(__filename).resolve("postject/dist/cli.js"), partial, "NODE_SEA_BLOB", output,
        "--sentinel-fuse", "NODE_SEA_FUSE_fce680ab2cc467b6e072b8b5df1996b2"]);
      fs.rmSync(output);
    }
    try {
      fs.renameSync(partial, exe);
    } catch (error) {
      // Windows refuses to replace a program that is being copied or run: the other process's is as good.
      if (!fs.existsSync(exe)) throw error;
      fs.rmSync(partial, { force: true });
    }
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
 * and macOS, where Cocoa asks for CFFIXED_USER_HOME before it looks up the account; on Windows the app's data folder is under %LOCALAPPDATA% (ragon-rs/vectors/app-data-folder.json),
 * so that is pointed at `<home>/.local/share`, the same place the other platforms use.
 */
export function homeEnv(home: string): Record<string, string> {
  if (process.platform === "darwin") return { HOME: home, CFFIXED_USER_HOME: home };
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
    if (child.pid !== undefined && child.exitCode === null && child.signalCode === null) {
      // Windows does not delete a running program, and the caller removes its folders next.
      const ended = new Promise((resolve) => child.once("exit", resolve));
      child.kill();
      await Promise.race([ended, new Promise((resolve) => setTimeout(resolve, 5_000).unref())]);
    }
  }
}
