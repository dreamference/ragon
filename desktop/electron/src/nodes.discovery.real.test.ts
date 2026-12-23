// Advertise disposable nodes for the real launcher. The Linux release gate uses a private
// network namespace so the app-server refusal can only be caused by the fixture nodes.
import { execFile, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import dgram from "node:dgram";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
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
const FIXTURE_ADDRESS = "192.0.2.1";

/** Another multicast DNS responder on the fixture's interface. */
async function announcer(): Promise<Bonjour> {
  const interfaces = os.networkInterfaces();
  const address = isolated
    ? interfaces["ragon-fixture"]?.find((i) => i.family === "IPv4")?.address
    : Object.values(interfaces).flat().find((i) => i?.internal && i.family === "IPv4")?.address;
  if (!address) throw new Error("the discovery fixture requires its IPv4 interface");
  const socket = dgram.createSocket({ type: "udp4", reuseAddr: true });
  const options = { port: 5353, socket, bind: false, interface: address };
  const bonjour = new Bonjour(options);
  socket.bind(options.port);
  await once(socket, "listening");
  return bonjour;
}

/** A model server that counts the connections it accepts, whatever is asked over them. */
async function countingModel(port: number) {
  const seen = { connections: 0, turns: 0 };
  const server = http.createServer((req, res) => {
    req.resume().on("end", () => {
      if (req.method === "GET" && req.url?.startsWith("/v1/models")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ object: "list", data: [{ id: "stub-model", object: "model", owned_by: "ragon", max_model_len: 32768 }] }));
      } else if (req.method === "POST" && req.url?.startsWith("/v1/responses")) {
        seen.turns += 1;
        const usage = { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 };
        const item = { type: "message", role: "assistant", id: "msg-1", content: [{ type: "output_text", text: "from the primary" }] };
        res.writeHead(200, { "content-type": "text/event-stream" });
        res.end([
          { type: "response.created", response: { id: "resp-1" } },
          { type: "response.output_item.added", item: { ...item, content: [] } },
          { type: "response.output_text.delta", item_id: item.id, delta: "from the primary" },
          { type: "response.output_item.done", item },
          { type: "response.completed", response: { id: "resp-1", usage } },
        ].map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join(""));
      } else {
        res.writeHead(404, { "content-type": "application/json" }).end("{}");
      }
    });
  });
  server.on("connection", () => { seen.connections += 1; });
  server.listen(port, "0.0.0.0");
  await once(server, "listening");
  const close = async () => {
    if (!server.listening) return;
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
  };
  return { seen, close };
}
if (!RAGON && (isolated || process.env.RAGON_RELEASE_GATE === "1")) {
  throw new Error("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN or PATH)");
}

describe.skipIf(!RAGON)("Settings › Node against the real ragon", () => {
  const names = Array.from({ length: isolated ? 2 : 1 }, () => `fixture-${randomUUID()}`);
  const [name, other] = names;
  const [office, member, lab, box] = ["office", "member", "lab", "box"].map((kind) => `${kind}-${randomUUID()}`);
  const clusters = {
    [office]: { cluster: "office" }, [member]: { role: "node", primary: office }, [lab]: { cluster: "lab" }, [box]: { role: "unpaired" },
  };
  let publisher: Bonjour | undefined;
  let home: string;

  beforeAll(async () => {
    publisher = await announcer();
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
    // A node of a cluster stands for the cluster's primary, for who types its name too.
    await nodes.use(RAGON as string, name);
    await run(RAGON as string, ["node", "use", member], { timeout: 15_000 });
    await listed(office);
    // So it does for a client that remembers it from before it joined.
    fs.writeFileSync(path.join(home, ".ragon", "node.json"), JSON.stringify({ node: member, name: member, address: FIXTURE_ADDRESS, model_port: 9 }));
    await listed(office);
  }, 60_000);

  // Tracker #1109: the node's stub is on 8000, which is also "this machine's own model server" for
  // the ragon that runs on the node. One connection to it, whatever it asks, is a failure.
  it.runIf(isolated)("sends every client's requests to the primary and none to a node", async () => {
    const [primaryId, nodeId] = [`primary-${randomUUID()}`, `node-${randomUUID()}`];
    const node = await countingModel(8000);
    const primary = await countingModel(8100);
    // One responder for each machine: to stop one service of a responder takes its others off the network too.
    const publish = async (id: string, port: number, place: Record<string, string>) => {
      const machine = await announcer();
      const txt = { proto: "1", node: id, state: "ready", main: "1", ...place };
      await once(machine.publish({ name: id, host: `${id}.local`, type: "ragon-node", port, txt, probe: false }), "up");
      return () => new Promise<void>((done) => machine.unpublishAll(() => machine.destroy(done)));
    };
    const primaryOff = await publish(primaryId, 8100, { cluster: "acceptance" });
    const nodeOff = await publish(nodeId, 8000, { role: "node", primary: primaryId });

    // Each client has a home of its own: the first four remember the node, the last two are the node.
    const exec = ["exec", "--skip-git-repo-check", "say hello"];
    const clients = {
      terminal: { args: exec, onNode: false },
      desktop: { args: ["app-server"], onNode: false },
      ide: { args: ["-c", "features.code_mode_host=true", "app-server"], onNode: false },
      web: { args: ["web", "ask", "--port", "3190", "say hello"], onNode: false },
      node: { args: exec, onNode: true },
      // The node's own address, saved in the settings from before it joined.
      saved: { args: exec, onNode: true },
    };
    const homeOf = (client: string) => path.join(home, client);
    for (const [client, { onNode }] of Object.entries(clients)) {
      const settings = path.join(homeOf(client), ".config", "dreamference");
      fs.mkdirSync(settings, { recursive: true });
      fs.mkdirSync(path.join(homeOf(client), ".ragon"));
      if (onNode) {
        fs.writeFileSync(path.join(settings, "node-id"), `${nodeId}\n`);
        fs.writeFileSync(path.join(settings, "node-advertise.json"), JSON.stringify({ advertise: true, primary: primaryId }));
      } else {
        fs.writeFileSync(path.join(homeOf(client), ".ragon", "node.json"),
          JSON.stringify({ node: nodeId, name: nodeId, address: FIXTURE_ADDRESS, model_port: 8000 }));
      }
    }
    fs.writeFileSync(path.join(homeOf("saved"), "dreamference.toml"), `vllm_host = "http://${FIXTURE_ADDRESS}:8000"\n`);
    const placeOf = (client: string) => {
      const own = homeOf(client);
      return { cwd: own, env: { ...process.env, HOME: own, USERPROFILE: own, CODEX_HOME: path.join(own, ".ragon"), DREAMFERENCE_CONFIG_PATH: path.join(own, "dreamference.toml") } };
    };
    const start = async (client: keyof typeof clients, timeout = 60_000) => {
      const started = run(RAGON as string, clients[client].args, { ...placeOf(client), timeout });
      const hello = { id: 0, method: "initialize", params: { clientInfo: { name: "acceptance", title: null, version: "1" } } };
      started.child.stdin?.end(clients[client].args[0] !== "app-server" && client !== "ide" ? "" : `${JSON.stringify(hello)}\n`);
      return started.then(({ stdout, stderr }) => ({ code: 0 as unknown, text: stdout + stderr }),
        (error) => ({ code: error.code ?? error.signal, text: `${error.stdout}${error.stderr}` }));
    };
    const names = Object.keys(clients) as (keyof typeof clients)[];
    const remembered = (client: string) => JSON.parse(fs.readFileSync(path.join(homeOf(client), ".ragon", "node.json"), "utf8")).node;
    // The page's server; `ragon web ask` sends one question through it, as the page does.
    const page = spawn(RAGON as string, ["web", "serve", "--port", "3190"], { ...placeOf("web"), stdio: "ignore" });
    try {
      await vi.waitFor(() => fetch("http://127.0.0.1:3190/"), { timeout: 30_000, interval: 200 });
      for (const client of names) {
        const before = { ...primary.seen };
        const { code, text } = await start(client);
        expect(primary.seen.connections, `${client}: ${text}`).toBeGreaterThan(before.connections);
        if (clients[client].args === exec || client === "web") {
          expect(code, text).toBe(0);
          expect(primary.seen.turns, text).toBeGreaterThan(before.turns);
        }
        expect(node.seen.connections, `${client}: ${text}`).toBe(0);
        expect(remembered(client), client).toBe(primaryId);
      }
      // The primary's server is stopped, then the whole machine is off: every client says so.
      await primary.close();
      // The page's server keeps trying a silent primary for minutes; ten seconds show where it goes.
      const failing = () => Promise.all(names.map((client) => start(client, client === "web" ? 10_000 : undefined)));
      const down = await failing();
      await primaryOff();
      const off = await failing();
      for (const [index, { code, text }] of [...down, ...off].entries()) {
        const what = `${names[index % names.length]}, ${index < names.length ? "server stopped" : "machine off"}: ${text}`;
        expect(code, what).not.toBe(0);
        if (names[index % names.length] !== "web") expect(text, what).toMatch(/did not answer|does not answer|not answering|is not up|not running/);
      }
      expect(node.seen.connections).toBe(0);
      // The node now has the address where a client last saw the primary.
      fs.writeFileSync(path.join(homeOf("terminal"), ".ragon", "node.json"),
        JSON.stringify({ node: primaryId, name: "primary", address: FIXTURE_ADDRESS, model_port: 8000 }));
      const heir = await start("terminal");
      expect(heir.code, heir.text).not.toBe(0);
      expect(heir.text).toContain("is now that of");
      expect(node.seen.connections, heir.text).toBe(0);
    } finally {
      page.kill();
      await Promise.all([node.close(), primary.close(), primaryOff(), nodeOff()]);
    }
  }, 240_000);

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

  // Last: it takes every other machine off the network.
  it.runIf(isolated)("does not use this machine's own model when only a node of a cluster answers", async () => {
    await new Promise<void>((done) => publisher!.unpublishAll(() => done()));
    const own = await countingModel(8000);
    const txt = { proto: "1", node: member, state: "ready", main: "1", role: "node", primary: office };
    await once(publisher!.publish({ name: member, host: `${member}.local`, type: "ragon-node", port: 9, txt, probe: false }), "up");
    try {
      const failure = await run(RAGON as string, ["exec", "--skip-git-repo-check", "say hello"], { cwd: home, timeout: 30_000 }).then(
        ({ stdout, stderr }) => { throw new Error(`answered: ${stdout}${stderr}`); }, (error) => error as { stderr: string });
      expect(failure.stderr).toContain("through the primary only");
      expect(own.seen.connections, failure.stderr).toBe(0);
    } finally {
      await own.close();
    }
  }, 60_000);
});
