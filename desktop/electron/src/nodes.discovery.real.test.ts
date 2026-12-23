// Advertise disposable nodes for the real launcher. The Linux release gate uses a private
// network namespace so the app-server refusal can only be caused by the fixture nodes.
import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import dgram from "node:dgram";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";

import { Bonjour } from "bonjour-service";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { needsNodeChoice } from "../../ui/src/nodechoice";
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
const isolated = process.env.RAGON_NODE_TEST_ISOLATED === "1";
const run = promisify(execFile);
if (!RAGON && (isolated || process.env.RAGON_RELEASE_GATE === "1")) {
  throw new Error("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN or PATH)");
}

describe.skipIf(!RAGON)("Settings › Node against the real ragon", () => {
  const names = Array.from({ length: isolated ? 2 : 1 }, () => `fixture-${randomUUID()}`);
  const [name, other] = names;
  const [office, member, lab, box] = ["office", "member", "lab", "box"].map((kind) => `${kind}-${randomUUID()}`);
  const clusters = {
    [office]: { cluster: "office" }, [member]: { role: "node" }, [lab]: { cluster: "lab" }, [box]: { role: "unpaired" },
  };
  let publisher: Bonjour | undefined;
  let home: string;

  beforeAll(async () => {
    const interfaces = os.networkInterfaces();
    const address = isolated
      ? interfaces["ragon-fixture"]?.find((i) => i.family === "IPv4")?.address
      : Object.values(interfaces).flat().find((i) => i?.internal && i.family === "IPv4")?.address;
    if (!address) throw new Error("the discovery fixture requires its IPv4 interface");

    const socket = dgram.createSocket({ type: "udp4", reuseAddr: true });
    const options = { port: 5353, socket, bind: false, interface: address };
    publisher = new Bonjour(options);
    socket.bind(options.port);
    await once(socket, "listening");
    await Promise.all(names.map((name) => {
      const service = publisher!.publish({ name, host: `${name}.local`, type: "ragon-node", port: 9, txt: { node: name, state: "stopped" }, probe: false });
      return once(service, "up");
    }));
    if (isolated) {
      // Two clusters and a box nobody has paired yet, as 0.9.12 advertises them (tracker #1107).
      await Promise.all(Object.entries(clusters).map(([id, role]) => {
        const txt = { node: id, state: "stopped", ...role };
        return once(publisher!.publish({ name: id, host: `${id}.local`, type: "ragon-node", port: 9, txt, probe: false }), "up");
      }));
    }
  });

  afterAll(async () => {
    const active = publisher;
    if (active) await new Promise<void>((done) => active.unpublishAll(() => active.destroy(done)));
  });

  beforeEach(() => {
    // Keep the scratch home inside the test user's home so the launcher can use it in CI.
    home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.homedir(), ".ragon-nodes-real-")));
    fs.mkdirSync(path.join(home, ".ragon"));
    vi.stubEnv("HOME", home);
    vi.stubEnv("USERPROFILE", home);
    vi.stubEnv("CODEX_HOME", path.join(home, ".ragon"));
    vi.stubEnv("ProgramData", home);
    vi.stubEnv("DREAMFERENCE_VLLM_HOST", "");
    vi.stubEnv("RAGON_NODE", undefined);
    vi.stubEnv("DREAMFERENCE_CONFIG_PATH", path.join(home, "dreamference.toml"));
  });

  afterEach(() => {
    vi.unstubAllEnvs();
    if (home) fs.rmSync(home, { recursive: true, force: true });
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

  it.runIf(isolated)("switches between advertised nodes and updates the Connections list", async () => {
    const nodes = new Nodes();
    // The primaries only: those of a cluster by its name, those of 0.9.11 by their own.
    const entries = [...names.map((name) => ({ name, id: name, choice: name, state: "stopped" })),
      { name: "office", id: office, choice: "office", state: "stopped" },
      { name: "lab", id: lab, choice: "lab", state: "stopped" }];
    const listed = async (active?: string) => {
      const list = await nodes.list(RAGON as string);
      expect(list.thisMachine).toBe("client");
      expect(list.nodes).toMatchObject(entries
        .map((entry) => ({ ...entry, inUse: entry.id === active }))
        .sort((a, b) => a.name.localeCompare(b.name)));
    };

    await listed();
    await nodes.use(RAGON as string, name);
    await listed(name);
    await nodes.use(RAGON as string, other);
    await listed(other);
    await nodes.use(RAGON as string, "office");
    await listed(office);
    // A machine that is not listed is still there for who types its name.
    await run(RAGON as string, ["node", "use", member], { timeout: 15_000 });
    const list = await nodes.list(RAGON as string);
    expect(list.nodes.find((node) => node.inUse)?.id).toBe(member);
  }, 60_000);

  it.runIf(isolated)("triggers NodePicker on the real non-interactive app-server refusal", async () => {
    const failure = await run(RAGON as string, ["app-server"], { timeout: 15_000 }).then(
      () => null,
      (error) => error as { code: unknown; stderr: string },
    );
    expect(failure?.code).toBe(1);
    const stderr = failure!.stderr;
    for (const name of [...names, office, lab]) expect(stderr).toContain(name);
    for (const name of [member, box]) expect(stderr).not.toContain(name);
    expect(needsNodeChoice(stderr.split(/\r?\n/)), stderr).toBe(true);
    expect(fs.existsSync(path.join(home, ".ragon", "node.json"))).toBe(false);
  }, 20_000);
});
