// Which `ragon` a live test runs (tracker #1817), by the rule of tests/built_ragon.py: the one a
// run names in RAGON_BIN, else the installed one on PATH, and that one only when it was built from
// this checkout (a release gate has just made it).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const CHECKOUT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../../..");

/** The build key `ragon-admin codex build` would write for this checkout, or null where it cannot be told. */
export function checkoutKey(): string | null {
  try {
    return execFileSync(process.platform === "win32" ? "python" : "python3", ["-c", "from scripts.engine_hand_run import checkout_key; print(checkout_key())"],
      { cwd: CHECKOUT, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 30_000 }).trim() || null;
  } catch {
    return null;
  }
}

/** Whether the installed `program` carries this checkout's build key, beside its `bin` folder. */
function builtHere(program: string, own: () => string | null): boolean {
  try {
    const stamp = path.join(fs.realpathSync(program), "..", "..", "build-key");
    return fs.readFileSync(stamp, "utf8").trim() === own();
  } catch {
    return false;
  }
}

export function findRagon(env: NodeJS.ProcessEnv = process.env, own: () => string | null = checkoutKey): string | null {
  const configured = env.RAGON_BIN;
  if (configured) return fs.existsSync(configured) ? configured : null;
  for (const dir of (env.PATH ?? "").split(path.delimiter)) {
    const candidate = path.join(dir, process.platform === "win32" ? "ragon.exe" : "ragon");
    // The first one on PATH is the installed one; a later one is not looked for.
    if (dir && fs.existsSync(candidate)) return env.RAGON_RELEASE_GATE === "1" || builtHere(candidate, own) ? candidate : null;
  }
  return null;
}
