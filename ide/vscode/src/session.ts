/** What the host checks before a session starts: the Ragon switch and the selected executable's version (IE-5). */

import { execFile } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { promisify } from "node:util";
import { ideVersionCheckEnabled } from "../../../desktop/electron/src/ask";
import { codexHome } from "../../../desktop/electron/src/bridge";
import { command } from "../../../desktop/electron/src/platform";
import { checkCompat, PROTOCOL, type Compat } from "./compat";
import { childEnvironment } from "./node";

const exec = promisify(execFile);

/** Whether `[features] ide_version_check` switches the check on for the home this environment names. */
export function versionCheckEnabled(env: NodeJS.ProcessEnv): boolean {
  const home = codexHome(env);
  return home !== null && ideVersionCheckEnabled(home);
}

/** Reads the packaged release. Unpacked development builds use the extension manifest. */
export function extensionReleaseVersion(extensionPath: string | undefined, manifestVersion: string | undefined): string | undefined {
  if (extensionPath === undefined) return manifestVersion;
  const release = join(extensionPath, "dist", "release-version.txt");
  return existsSync(release) ? readFileSync(release, "utf8").trim() : manifestVersion;
}

/** Asks the selected executable for its version and judges it against the extension's own release. */
export async function sessionCompatibility(
  file: string,
  env: NodeJS.ProcessEnv,
  own: string = PROTOCOL.own,
  platform: NodeJS.Platform = process.platform,
): Promise<Compat> {
  let stdout: string;
  try {
    const run = command(file, ["--version"], platform);
    ({ stdout } = await exec(run.file, run.args, {
      env: childEnvironment(env),
      shell: run.shell,
      timeout: 5000,
      maxBuffer: 4096,
      windowsHide: true,
    }));
  } catch {
    return { level: "refuse", message: "Ragon could not run the selected executable's version check, so the session cannot start." };
  }
  return checkCompat(stdout.trim().split("\n").pop(), { ...PROTOCOL, own });
}
