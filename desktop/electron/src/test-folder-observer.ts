import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export async function observeFolder(folder: string) {
  const marker = path.join(os.tmpdir(), path.basename(folder) + "-watch");
  const child = spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-File",
    path.resolve("src/test-folder-holders.ps1"), "-Folder", folder, "-Marker", marker], { stdio: "inherit" });
  const done = new Promise((resolve) => child.once("close", resolve));
  const until = Date.now() + 20_000;
  while (!fs.existsSync(marker + ".ready") && Date.now() < until) await new Promise((resolve) => setTimeout(resolve, 50));
  if (!fs.existsSync(marker + ".ready")) throw new Error("Windows folder observer did not start");
  return {
    async finish(remove: () => Promise<void>) {
      fs.writeFileSync(marker + ".remove", "");
      console.error("REMOVE START", path.basename(folder), Date.now());
      try { await remove(); } finally {
        console.error("REMOVE END", path.basename(folder), Date.now());
        await new Promise((resolve) => setTimeout(resolve, 1000));
        fs.writeFileSync(marker + ".done", "");
        await done;
        for (const suffix of [".remove", ".ready", ".done"]) fs.unlinkSync(marker + suffix);
      }
    },
  };
}

export async function inspectCleanup(folder: string, remove: () => void): Promise<void> {
  try {
    remove();
  } catch (error) {
    const failure = error as NodeJS.ErrnoException;
    console.error("cleanup failed", failure.code, failure.path, Date.now());
    const probe = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-File",
      path.resolve("src/test-folder-holders.ps1"), folder, failure.path ?? folder],
      { stdio: "inherit", timeout: 45_000 });
    console.error("holder probe", probe.status, probe.error?.message);
    const start = Date.now();
    await new Promise((resolve) => setTimeout(resolve, 5000));
    try {
      fs.rmSync(folder, { recursive: true, force: true });
      console.error("cleanup after event-loop yield succeeded", Date.now() - start);
    } catch (retry) {
      console.error("cleanup after event-loop yield failed", Date.now() - start, retry);
    }
    throw error;
  }
}

