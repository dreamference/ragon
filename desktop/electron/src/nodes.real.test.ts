// Settings › Node against the real `ragon`: Nodes.list reads what `ragon node list --json`
// actually prints (no stand-in script), and Nodes.use sends a listed choice to the real
// `ragon node use` in a throwaway home. The network may list no nodes (an empty LAN is a valid
// answer); the shape of whatever it lists is checked field by field. Needs RAGON_BIN or a
// `ragon` on PATH (the throwaway home sits under the real one: ragon refuses helpers under /tmp); a release-gate run (RAGON_RELEASE_GATE=1) fails, not skips, without one.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { Nodes } from "./nodes";

function findRagon(): string | null {
  const configured = process.env.RAGON_BIN;
  if (configured) return fs.existsSync(configured) ? configured : null;
  for (const dir of (process.env.PATH ?? "").split(path.delimiter)) {
    const candidate = path.join(dir, process.platform === "win32" ? "ragon.exe" : "ragon");
    if (dir && fs.existsSync(candidate)) return candidate;
  }
  return null;
}

const RAGON = findRagon();
if (!RAGON && process.env.RAGON_RELEASE_GATE === "1") {
  throw new Error("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN or PATH)");
}

describe.skipIf(!RAGON)("Settings › Node against the real ragon", () => {
  const saved = { HOME: process.env.HOME, USERPROFILE: process.env.USERPROFILE, CODEX_HOME: process.env.CODEX_HOME };
  let home = "";

  beforeAll(() => {
    home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.homedir(), ".ragon-nodes-real-")));
    fs.mkdirSync(path.join(home, ".ragon"));
    process.env.HOME = home;
    process.env.USERPROFILE = home;
    process.env.CODEX_HOME = path.join(home, ".ragon");
  });

  afterAll(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    fs.rmSync(home, { recursive: true, force: true });
  });

  it("lists with the real `ragon node list --json` and chooses only a listed node", async () => {
    const nodes = new Nodes();
    const list = await nodes.list(RAGON as string);
    expect(["client", "node", "configured"]).toContain(list.thisMachine);
    for (const node of list.nodes) {
      expect(typeof node.name).toBe("string");
      expect(typeof node.id).toBe("string");
      expect(node.choice === null || typeof node.choice === "string").toBe(true);
      expect(typeof node.inUse).toBe("boolean");
      expect(typeof node.state).toBe("string");
      expect(typeof node.coding).toBe("boolean");
    }
    await expect(nodes.use(RAGON as string, "no-such-node-in-this-list")).rejects.toThrow("from the list");
    const first = list.thisMachine === "client" ? list.nodes.find((node) => node.choice) : undefined;
    if (first?.choice) {
      expect(await nodes.use(RAGON as string, first.choice)).toMatch(/node/i);
    }
  }, 120_000);
});
