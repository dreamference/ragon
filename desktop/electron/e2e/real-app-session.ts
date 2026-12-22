// What the packaged-app specs that hold a session share (real-app-*.e2e.ts): where the packaged app
// is, and starting it on a scratch profile against our model server.
import fs from "node:fs";
import path from "node:path";
import { launchOverCdp, type DrivenApp } from "./debug-port";

const out = path.join(__dirname, "..", "out");

/** The packaged executable: RAGON_GATE_APP, else the Linux build `npm run package` left. */
export function packagedExe(): string {
  if (process.env.RAGON_GATE_APP) return process.env.RAGON_GATE_APP;
  const dir = (fs.existsSync(out) ? fs.readdirSync(out) : []).find((name) => name.startsWith("Ragon-linux-"));
  if (!dir) throw new Error("no packaged app: run `npm run package` first");
  return path.join(out, dir, "Ragon");
}

/** The scratch profile's preferences: the first-run page (its own spec) is marked seen. */
export function welcomed(home: string): void {
  const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
  fs.mkdirSync(prefs, { recursive: true });
  fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
  fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
}

/** What the app is started with: `modelUrl` is the only model server it can reach. */
export const appEnv = (modelUrl: string): Record<string, string> => ({ DREAMFERENCE_VLLM_HOST: modelUrl, RAGON_HIDDEN: "1" });

export function startApp(modelUrl: string, prepare: (home: string) => void = welcomed): Promise<DrivenApp> {
  return launchOverCdp(packagedExe(), appEnv(modelUrl), 90_000, prepare);
}

/** Every file under `root` that holds `text`, as paths relative to it. */
export function filesHolding(root: string, text: string): string[] {
  const found: string[] = [];
  const walk = (dir: string) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile() && fs.readFileSync(full).includes(text)) found.push(path.relative(root, full));
    }
  };
  walk(root);
  return found;
}
