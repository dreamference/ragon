// Keep a test node advertised over loopback while the real list and use commands browse for it.
// Both commands run with a throwaway client home. A release gate requires the real binary.
import { randomUUID } from "node:crypto";
import dgram from "node:dgram";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { Bonjour } from "bonjour-service";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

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
  const name = `fixture-${randomUUID()}`;
  let publisher: Bonjour | undefined;
  let home = "";

  beforeAll(async () => {
    home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.homedir(), ".ragon-nodes-real-")));
    fs.mkdirSync(path.join(home, ".ragon"));
    vi.stubEnv("HOME", home);
    vi.stubEnv("USERPROFILE", home);
    vi.stubEnv("CODEX_HOME", path.join(home, ".ragon"));
    vi.stubEnv("ProgramData", home);
    vi.stubEnv("DREAMFERENCE_VLLM_HOST", "");
    vi.stubEnv("DREAMFERENCE_CONFIG_PATH", path.join(home, "dreamference.toml"));

    const loopback = Object.values(os.networkInterfaces()).flat().find((i) => i?.internal && i.family === "IPv4");
    if (!loopback) throw new Error("the discovery fixture requires an IPv4 loopback interface");
    const socket = dgram.createSocket({ type: "udp4", reuseAddr: true });
    const options = { port: 5353, socket, bind: false, interface: loopback.address };
    publisher = new Bonjour(options);
    socket.bind(options.port);
    await once(socket, "listening");
    const service = publisher.publish({ name, host: `${name}.local`, type: "ragon-node", port: 9, txt: { node: name, state: "stopped" }, probe: false });
    await once(service, "up");
  });

  afterAll(async () => {
    const active = publisher;
    try {
      if (active) await new Promise<void>((done) => active.unpublishAll(() => active.destroy(done)));
    } finally {
      vi.unstubAllEnvs();
      if (home) fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("lists with the real `ragon node list --json` and chooses only a listed node", async () => {
    const nodes = new Nodes();
    const list = await nodes.list(RAGON as string);
    expect(list.thisMachine).toBe("client");
    for (const node of list.nodes) {
      expect(typeof node.name).toBe("string");
      expect(typeof node.id).toBe("string");
      expect(node.choice === null || typeof node.choice === "string").toBe(true);
      expect(typeof node.inUse).toBe("boolean");
      expect(typeof node.state).toBe("string");
      expect(typeof node.coding).toBe("boolean");
    }
    await expect(nodes.use(RAGON as string, "no-such-node-in-this-list")).rejects.toThrow("from the list");
    const fixture = list.nodes.find((node) => node.id === name);
    expect(fixture?.choice).toBe(name);
    await expect(nodes.use(RAGON as string, name)).resolves.toContain(name);
    const remembered = JSON.parse(fs.readFileSync(path.join(home, ".ragon", "node.json"), "utf8"));
    expect(remembered.node).toBe(name);
  }, 120_000);
});
