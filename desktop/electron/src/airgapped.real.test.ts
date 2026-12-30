// Row 106 of the fake-tests audit: the air-gap gate against the REAL `ragon airgapped --json`, in a
// scratch repository whose `dreamference.toml` says `ragon_airgapped = "on"` while the user-level
// configuration says nothing (off). `airgapped.test.ts` injects the answers; this one proves the
// folder the refusal runs the launcher in (`cwd`) really reaches it: drop `cwd` from the `execFile`
// in `airgapped.ts` and the repository's `on` is never seen.

import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { airgapped, airgappedLevel, airgappedOn, setDefault } from "./airgapped";
import { realRagon, realVersion, withCleanHome } from "./real-ragon";

const windowsRelease = process.platform === "win32" && process.env.RAGON_RELEASE_GATE === "1";
const ragon = realRagon({ allowRagonBin: windowsRelease });
if (windowsRelease && !ragon) throw new Error("The Windows release tests require the bundled launcher.");

function repo(home: string, name: string, toml: string | null): string {
  const dir = path.join(home, name);
  fs.mkdirSync(dir, { recursive: true });
  execFileSync("git", ["init", "-q", dir], { stdio: "ignore" });
  if (toml !== null) fs.writeFileSync(path.join(dir, "dreamference.toml"), toml);
  return dir;
}

// Whether `ragon airgapped default on` must be refused on this Linux machine, found as the
// launcher finds it (userns.rs `probe_now`, `outcome`, `inside_sandbox`) but by this test itself:
// no `bwrap` on PATH, or the first one complains ("bwrap: ...") about a user and a network
// namespace around /bin/true. Inside a ragon sandbox the launcher does not probe.
function linuxSandboxRefused(): string | null {
  if (["CODEX_THREAD_ID", "CODEX_SANDBOX"].some((name) => (process.env[name] ?? "") !== "")) return null;
  const bwrap = (process.env.PATH ?? "")
    .split(path.delimiter)
    .filter(Boolean)
    .map((dir) => path.join(dir, "bwrap"))
    .find((candidate) => fs.existsSync(candidate) && fs.statSync(candidate).isFile());
  if (!bwrap) return "bubblewrap is not installed";
  const found = fs.realpathSync(bwrap);
  const run = spawnSync(bwrap, ["--unshare-user", "--unshare-net", "--ro-bind", "/", "/", "/bin/true"], { encoding: "utf8", timeout: 2000 });
  if (run.status === 0) return null;
  const complaint = String(run.stderr ?? "").split("\n").find((line) => line.startsWith("bwrap:"));
  return complaint ? `${found} is refused a user namespace (${complaint})` : null;
}

// A refused `on` (non-zero exit, tracker #4629) saves nothing, and `off` is still saved: over a file
// that says on, it reads back from the file.
async function refusedOnAndOffSaved(launcher: string, config: string, reason: RegExp): Promise<void> {
  await expect(setDefault(launcher, "on")).rejects.toThrow(reason);
  expect(fs.existsSync(config)).toBe(false);
  expect(await airgapped(launcher, null)).toMatchObject({ level: "off", source: "default" });
  fs.mkdirSync(path.dirname(config), { recursive: true });
  fs.writeFileSync(config, 'ragon_airgapped = "on"\n');
  expect(await airgapped(launcher, null)).toMatchObject({ level: "on", source: expect.stringContaining("config.toml") });
  await setDefault(launcher, "off");
  expect(await airgapped(launcher, null)).toMatchObject({ level: "off", source: expect.stringContaining("config.toml") });
}

describe.skipIf(!ragon)("the air-gap gate against the real ragon airgapped", () => {
  it("sees a repository's `ragon_airgapped = \"on\"` through the thread's folder, with the user-level level off", async () => {
    await withCleanHome(async (home) => {
      const launcher = ragon as string;
      expect(realVersion(launcher)).toMatch(/^ragon \d/);
      const sealed = repo(home, "sealed", 'ragon_airgapped = "on"\n');
      const open = repo(home, "open", null);
      // Here (a scratch HOME, no repository): off, from the real reader.
      expect(await airgapped(launcher, null)).toMatchObject({ level: "off" });
      // The repository's own level binds only when the run is made in its folder.
      expect(await airgappedOn(launcher, null, sealed)).toBe(true);
      expect(await airgappedLevel(launcher, null, sealed)).toMatchObject({ level: "on", source: expect.stringContaining("dreamference.toml") });
      expect(await airgappedOn(launcher, null, open)).toBe(false);
      // A thread id is passed through to the real command (an unknown thread is not an error).
      expect(await airgappedOn(launcher, "t-1", sealed)).toBe(true);
      expect(await airgappedOn(launcher, "t-1", open)).toBe(false);
      // A broken repository file counts as on (the reader fails closed), as the gate must show it.
      const broken = repo(home, "broken", "ragon_airgapped = [\n");
      expect(await airgappedOn(launcher, null, broken)).toBe(true);
    });
  });

  it("saves the default the app's `/airgapped default` sets, and reads it back", async () => {
    await withCleanHome(async (home) => {
      const launcher = ragon as string;
      const config = path.join(home, ".config", "dreamference", "config.toml");
      if (process.platform === "win32") {
        // A clean home has no Windows sandbox set up, so `on` is refused there on purpose. The
        // launcher's own test sets one up.
        await refusedOnAndOffSaved(launcher, config, /^Airgapped not changed: no Windows sandbox is set up/);
        return;
      }
      const refused = process.platform === "linux" ? linuxSandboxRefused() : null;
      if (refused) {
        // Where the run says the sandbox is in place (release-build.yml), its absence is the failure.
        expect(process.env.RAGON_REQUIRE_SANDBOX, `the sandbox cannot start here: ${refused}`).not.toBe("1");
        const said = `Airgapped not changed: ${refused}, so \`on\` could not be enforced.`;
        await refusedOnAndOffSaved(launcher, config, new RegExp(`^${said.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`));
        return;
      }
      await setDefault(launcher, "on");
      expect(await airgapped(launcher, null)).toMatchObject({ level: "on", source: expect.stringContaining("config.toml") });
      await setDefault(launcher, "off");
      expect(await airgapped(launcher, null)).toMatchObject({ level: "off", source: expect.stringContaining("config.toml") });
    });
  });

  it("rejects a default that cannot be saved, with the launcher's reason, and leaves the file as it was", async () => {
    await withCleanHome(async (home) => {
      const launcher = ragon as string;
      const config = path.join(home, ".config", "dreamference", "config.toml");
      fs.mkdirSync(path.dirname(config), { recursive: true });
      fs.writeFileSync(config, "model = [\n");
      // `off` is never refused for want of a sandbox, so this is the save failing on every system.
      await expect(setDefault(launcher, "off")).rejects.toThrow(/^Could not update /);
      expect(fs.readFileSync(config, "utf8")).toBe("model = [\n");
    });
  });

  it("fails closed for a launcher that is not there", async () => {
    expect(await airgappedOn(path.join(os.tmpdir(), "no-such-ragon-here"), null, null)).toBe(true);
  });
});
