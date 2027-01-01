// Windows commands run in the elevated sandbox only where `ragon sandbox setup --elevated` has made its
// two accounts, and a CODEX_HOME counts as set up when it holds these two files. A scratch home has
// neither, so its commands would run with no sandbox at all. Running the setup for each scratch home
// would give this PC's accounts new passwords every time; the files of the account that runs the specs
// are copied instead. They go away with the scratch home.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export const SANDBOX_FILES = [path.join(".sandbox", "setup_marker.json"), path.join(".sandbox-secrets", "sandbox_users.json")];

/** The CODEX_HOME of the account that runs the specs. */
function ownCodexHome(): string {
  return process.env.CODEX_HOME || path.join(os.homedir(), ".ragon");
}

/** For `prepare`: on Windows the scratch `home` gets this PC's sandbox setup; throws when there is none. */
export function withWindowsSandbox(home: string, platform: NodeJS.Platform = process.platform, own = ownCodexHome()): void {
  if (platform !== "win32") return;
  const missing = SANDBOX_FILES.filter((file) => !fs.existsSync(path.join(own, file)));
  if (missing.length > 0) {
    throw new Error(`the Windows sandbox is not set up for this account (no ${missing.join(", ")}): run \`ragon sandbox setup --elevated\` as an administrator first`);
  }
  for (const file of SANDBOX_FILES) {
    const copy = path.join(home, ".ragon", file);
    fs.mkdirSync(path.dirname(copy), { recursive: true });
    fs.copyFileSync(path.join(own, file), copy);
  }
}
