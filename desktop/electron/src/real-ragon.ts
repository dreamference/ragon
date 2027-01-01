// The real `ragon` launcher for tests that must not use a stand-in: `RAGON_REAL_BIN`, optionally
// `RAGON_BIN` for suites that use the bundled release launcher, then a `ragon` on PATH built from this checkout.
// Where none exists the test is skipped, except where `RAGON_REQUIRE_REAL=1`
// is set: there a missing launcher FAILS the run. The Linux desktop job of release-build.yml sets it
// for airgapped.real.test.ts alone (it guarantees a launcher: RAGON_REAL_BIN plus `test -x`);
// elsewhere (windows, mac, windows-qa) these tests can still skip. Not a test itself.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { readProgram } from "../../shared/leader";
import { findRagon } from "../../shared/live-ragon";

const INITIAL_HOME = os.homedir();

/** Run a disposable client fixture apart from a Mac's installed node service. */
export function isolatedClientLauncher(ragon: string, scratch: string): string {
  if (process.platform !== "darwin") return ragon;
  const apart = fileURLToPath(new URL("../../../runs/apart.bash", import.meta.url));
  const quote = (value: string): string => "'" + value.replaceAll("'", "'\\''") + "'";
  const wrapped = path.join(scratch, "ragon");
  fs.writeFileSync(wrapped, [
    "#!/bin/bash",
    "set -e",
    "source " + quote(apart) + " >&2",
    'exec "${apart[@]}" ' + quote(path.resolve(ragon)) + ' "$@"',
    "",
  ].join("\n"), { mode: 0o700 });
  return wrapped;
}

/** Whether this run must have the real launcher (opt-in; the Linux desktop job of release-build.yml sets it for the air-gap test only). */
export const requireReal = (): boolean => process.env.RAGON_REQUIRE_REAL === "1";

/** Whether this run must have both real `ragon` and `ragon-docs` (CI sets RAGON_REAL_DOCS=1). */
export const requireRealDocs = (): boolean => process.env.RAGON_REAL_DOCS === "1";

/** The real launcher's path, or null when there is none and the run does not require one. */
export function realRagon({ allowRagonBin = false } = {}): string | null {
  const named = process.env.RAGON_REAL_BIN?.trim() || (allowRagonBin ? process.env.RAGON_BIN?.trim() : undefined);
  const found = named
    ? fs.existsSync(named) ? named : null
    // Windows stores the variable as `Path`, and a copy reads it by that name only.
    : findRagon({ ...process.env, PATH: process.env.PATH, RAGON_BIN: undefined, RAGON_RELEASE_GATE: undefined });
  const sources = allowRagonBin ? "RAGON_REAL_BIN, RAGON_BIN, or a checkout build on PATH" : "RAGON_REAL_BIN or a checkout build on PATH";
  if (!found && (requireReal() || requireRealDocs())) {
    const why = requireReal() ? "RAGON_REQUIRE_REAL=1" : "RAGON_REAL_DOCS=1";
    throw new Error(`${why} but no real ragon was found (${sources})`);
  }
  if (!found) console.info(`Real launcher tests skipped: no launcher from ${sources}`);
  return found;
}

/**
 * The real `ragon-docs` binary (Linux local file index), resolved before any scratch HOME hides the
 * install directory; fails closed when `RAGON_REAL_DOCS=1`.
 */
export function realRagonDocs(ragon: string | null = realRagon()): string | null {
  const named = process.env.RAGON_DOCS_BIN?.trim();
  let found: string | null = null;
  if (named) {
    if (fs.existsSync(named)) found = fs.realpathSync.native(named);
  } else if (process.platform === "linux") {
    const candidates: string[] = [];
    if (ragon && fs.existsSync(ragon)) {
      candidates.push(path.join(path.dirname(fs.realpathSync.native(ragon)), "ragon-docs"));
    }
    candidates.push(path.join(INITIAL_HOME, ".local", "share", "dreamference", "ragon", "bin", "ragon-docs"));
    for (const dir of (process.env.PATH ?? "").split(path.delimiter).filter(Boolean)) {
      candidates.push(path.join(dir, "ragon-docs"));
    }
    const hit = candidates.find((file) => fs.existsSync(file));
    if (hit) found = fs.realpathSync.native(hit);
  }
  if ((!ragon || !found) && requireRealDocs()) {
    throw new Error("RAGON_REAL_DOCS=1 but real ragon or ragon-docs was not found (RAGON_REAL_BIN / RAGON_DOCS_BIN)");
  }
  return found;
}

/** Whether PDFium, ONNX Runtime and the embedding model are installed beside `ragonDocs`. */
export function docsRuntimeInstalled(ragonDocs: string): boolean {
  const binDir = path.dirname(fs.realpathSync.native(ragonDocs));
  const libDir = process.env.RAGON_DOCS_LIB_DIR?.trim() || path.resolve(binDir, "..", "lib", "ragon-docs");
  const modelDir = process.env.RAGON_DOCS_MODEL_DIR?.trim() || path.resolve(binDir, "..", "models", "snowflake-arctic-embed-m-v2.0-int8");
  return (
    ["libpdfium.so", "libonnxruntime.so"].every((name) => fs.existsSync(path.join(libDir, name))) &&
    ["model.onnx", "tokenizer.json"].every((name) => fs.existsSync(path.join(modelDir, name)))
  );
}

/**
 * Whether `ragonDocs` can index here: `ragon-admin docs setup` installed what it loads, and its workers
 * can run under bubblewrap in memory-capped scopes of the user's systemd. The program that ships has no
 * way round either. Fails closed when `RAGON_REAL_DOCS=1`.
 */
export function docsIndexes(ragonDocs: string): boolean {
  if (!docsRuntimeInstalled(ragonDocs)) {
    if (requireRealDocs()) throw new Error("RAGON_REAL_DOCS=1 but PDFium, ONNX Runtime or the embedding model is not installed (ragon-admin docs setup)");
    return false;
  }
  const scope = ["--user", "--scope", "--quiet", "--collect", "--", "bwrap", "--unshare-net", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc", "true"];
  try {
    readProgram("systemd-run", scope, { timeout: 30_000 });
    return true;
  } catch (error) {
    if (requireRealDocs()) {
      throw new Error(`RAGON_REAL_DOCS=1 but ragon-docs cannot run its workers here (bwrap in a systemd user scope): ${(error as Error).message}`);
    }
  }
  return false;
}

/** The real launcher's version line; shows in a failing run which build was tested. */
export function realVersion(ragon: string): string {
  return readProgram(ragon, ["--version"], { timeout: 10_000 }).trim();
}

/**
 * The packaged Ragon executable for real-app e2e specs: `RAGON_GATE_APP` when set, else the binary
 * `npm run package` left under `<electronDir>/out/` on Linux, macOS or Windows.
 */
export function packagedRealApp(electronDir: string = path.join(__dirname, ".."), env: NodeJS.ProcessEnv = process.env): string | null {
  const named = env.RAGON_GATE_APP?.trim();
  let found: string | null = null;
  if (named && fs.existsSync(named)) {
    found = named;
  } else if (!named) {
    const out = path.join(electronDir, "out");
    try {
      for (const dir of fs.readdirSync(out).sort()) {
        const candidates: string[] = [];
        if (dir.startsWith("Ragon-linux-")) candidates.push(path.join(out, dir, "Ragon"));
        else if (dir.startsWith("Ragon-darwin-")) candidates.push(path.join(out, dir, "Ragon.app", "Contents", "MacOS", "Ragon"));
        else if (dir.startsWith("Ragon-win32-")) candidates.push(path.join(out, dir, "Ragon.exe"));
        const hit = candidates.find((file) => fs.existsSync(file));
        if (hit) {
          found = hit;
          break;
        }
      }
    } catch {
      // No out/ folder yet.
    }
  }
  if (!found && env.RAGON_REQUIRE_REAL === "1") {
    throw new Error("RAGON_REQUIRE_REAL=1 but no packaged Ragon app was found (RAGON_GATE_APP or out/)");
  }
  return found;
}

/**
 * Verifies that Revert restored `filePath` on disk to `expectedContent`; throws when the file is
 * missing or still holds un-reverted content so a no-op Revert always fails the spec.
 */
export function assertDiskRestored(filePath: string, expectedContent: string): void {
  let actual: string;
  try {
    actual = fs.readFileSync(filePath, "utf8");
  } catch {
    throw new Error(`Revert did not restore ${filePath} on disk (file missing)`);
  }
  if (actual !== expectedContent) {
    throw new Error(`Revert did not restore ${filePath} on disk`);
  }
}

/**
 * The packaged app executable for real-ragon specs (`RAGON_GATE_APP`, else the `Ragon` binary
 * `npm run package` wrote under `outDir/Ragon-linux-*`), or null when none has been built yet.
 */
export function packagedAppExecutable(outDir: string, env: NodeJS.ProcessEnv = process.env): string | null {
  if (env.RAGON_GATE_APP) return env.RAGON_GATE_APP;
  try {
    for (const dir of fs.readdirSync(outDir).filter((name) => name.startsWith("Ragon-linux-"))) {
      const exe = path.join(outDir, dir, "Ragon");
      if (fs.existsSync(exe)) return exe;
    }
  } catch {
    // No out/ folder.
  }
  return null;
}

/**
 * Removes a scratch home that a program may still be writing into: a `ragon desk look-hook` outlives the
 * server that started it by a moment and makes `.ragon/desk` again (#4708). The WHOLE removal is repeated
 * (`rmSync`'s own retries repeat only the rmdir, not the emptying) until the home is gone and has stayed
 * gone for `quietMs`, all within `limitMs`; else it throws. (`rmSync`'s ten retries gave up after 16.5 s.)
 */
export async function removeHome(home: string, { quietMs = 300, limitMs = 30_000 } = {}): Promise<void> {
  const end = Date.now() + limitMs;
  const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  for (;;) {
    let why: unknown = "a program makes it again";
    try {
      fs.rmSync(home, { recursive: true, force: true });
      const quiet = Date.now() + quietMs;
      while (!fs.existsSync(home)) {
        const now = Date.now();
        if (now >= end) {
          why = "the limit came before it had stayed away long enough";
          break;
        }
        if (now >= quiet) return;
        await pause(20);
      }
    } catch (error) {
      why = error;
    }
    if (Date.now() >= end) throw new Error(`the scratch home ${home} could not be removed in ${limitMs} ms`, { cause: why });
    await pause(50);
  }
}

/**
 * Runs `body` with the process's environment isolated from this machine's own Ragon settings (a
 * scratch HOME and CODEX_HOME, no level or config path set), as the launcher would see a fresh user.
 */
export async function withCleanHome<T>(body: (home: string) => Promise<T>): Promise<T> {
  const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-")));
  const names = [
    "HOME",
    "USERPROFILE",
    "CODEX_HOME",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "DREAMFERENCE_RAGON_AIRGAPPED",
    "DREAMFERENCE_CONFIG_PATH",
    "DREAMFERENCE_RAGON_NODE",
    "RAGON_DOCS_BIN",
  ];
  const saved = names.map((name) => [name, process.env[name]] as const);
  try {
    process.env.HOME = home;
    process.env.USERPROFILE = home;
    process.env.CODEX_HOME = path.join(home, ".ragon");
    process.env.XDG_DATA_HOME = path.join(home, ".local", "share");
    process.env.XDG_CONFIG_HOME = path.join(home, ".config");
    fs.mkdirSync(process.env.CODEX_HOME, { recursive: true });
    for (const name of names.slice(5)) delete process.env[name];
    return await body(home);
  } finally {
    for (const [name, value] of saved) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    await removeHome(home);
  }
}

/** Runs `body` in a scratch home wired to the real `ragonDocs` binary, which indexes as it ships: see `docsIndexes`. */
export async function withCleanDocsHome<T>(ragonDocs: string, body: (home: string, codexHome: string) => Promise<T>): Promise<T> {
  return withCleanHome(async (home) => {
    const codexHome = process.env.CODEX_HOME!;
    process.env.RAGON_DOCS_BIN = ragonDocs;
    return body(home, codexHome);
  });
}
