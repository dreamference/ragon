// Which `ragon` a live test runs (tracker #1817), by the rule of tests/built_ragon.py: the one a
// run names in RAGON_BIN, else the installed one on PATH, and that one only when it was built from
// this checkout (a release gate has just made it).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const CHECKOUT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../../..");

/**
 * The Python the scripts of `checkout` run on, 3.11 or newer: the checkout's own, else the one on PATH (ragon-tracker#3026:
 * it may be older, and does not read them). Null where there is none.
 */
export function checkoutPython(checkout: string = CHECKOUT, env: NodeJS.ProcessEnv = process.env): string | null {
  const windows = process.platform === "win32";
  const own = path.join(checkout, ".venv", ...(windows ? ["Scripts", "python.exe"] : ["bin", "python"]));
  return [own, ...(windows ? ["python", "python3"] : ["python3", "python"])].find((python) => {
    try {
      const [major, minor] = execFileSync(python, ["-c", "import sys; print(*sys.version_info[:2])"],
        { env, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 30_000 }).trim().split(" ").map(Number);
      return major > 3 || (major === 3 && minor >= 11);
    } catch {
      return false;
    }
  }) ?? null;
}

/** The build key `ragon-admin codex build` would write for this checkout, or null where it cannot be told. */
export function checkoutKey(): string | null {
  const python = checkoutPython();
  if (!python) return null;
  try {
    return execFileSync(python, ["-c", "from scripts.engine_hand_run import checkout_key; print(checkout_key())"],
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
