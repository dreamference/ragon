import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { checkCompat, type Compat } from "./compat";

const exec = promisify(execFile);

export async function sessionCompatibility(file: string, env: NodeJS.ProcessEnv): Promise<Compat> {
  try {
    const { stdout } = await exec(file, ["--version"], { env, timeout: 5000, maxBuffer: 4096, windowsHide: true });
    return checkCompat(stdout.trim().split("\n").pop());
  } catch {
    return { level: "refuse", message: "Ragon could not run the selected executable's version check, so the session cannot start." };
  }
}
