// Row 105 of the fake-tests audit: Settings › Connections' node list through the REAL
// `ragon node list --json` (nodes.test.ts uses a six-line script that prints a fixed list). Whatever
// this network answers, the launcher's own output must be what `parseList` and `Nodes` accept. On a
// client (`thisMachine: "client"`, the Windows and Mac desktops of the release check) a listed node
// is then chosen with the real `ragon node use`, which writes `node.json` in the Codex home.
// The nodes seen depend on the machine, so the checks hold for any answer (a node, a configured host,
// a client with no node found); the choice itself runs where RAGON_REAL_NODE_USE=1.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { Nodes, parseList, type NodeList } from "./nodes";
import { realRagon, withCleanHome } from "./real-ragon";

const ragon = realRagon();
const requireNodeUse = process.env.RAGON_REAL_NODE_USE === "1";
if (requireNodeUse && !ragon) throw new Error("RAGON_REAL_NODE_USE=1 requires a real launcher");

function requiredChoice(list: NodeList): string {
  const choice = list.thisMachine === "client" && list.nodes.find((node) => node.choice)?.choice;
  if (!choice) throw new Error("RAGON_REAL_NODE_USE=1 requires a client with a selectable node");
  return choice;
}

it.each(["client", "configured", "node"])("rejects a node-use run with no eligible choice on a %s", (machine) => {
  const nodes = machine === "client" ? [] : [{ name: "available" }];
  const list = parseList(JSON.stringify({ thisMachine: machine, nodes }));
  expect(() => requiredChoice(list)).toThrow("requires a client with a selectable node");
});

describe.skipIf(!ragon)("Settings › Connections against the real ragon node", () => {
  it("reads what `ragon node list --json` prints, and offers a choice only on a client", async () => {
    await withCleanHome(async () => {
      const nodes = new Nodes();
      const list = await nodes.list(ragon as string);
      expect(["client", "node", "configured"]).toContain(list.thisMachine);
      for (const node of list.nodes) {
        expect(typeof node.id).toBe("string");
        expect(typeof node.state).toBe("string");
        // The launcher's own `choice` is one `ragon node use` takes, or null.
        if (node.choice !== null) expect(node.choice).toMatch(/^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/);
      }
      // Nothing outside the list can be chosen, whatever the machine is.
      await expect(nodes.use(ragon as string, "no-such-node-here")).rejects.toThrow("from the list");
      if (list.thisMachine !== "client") await expect(nodes.use(ragon as string, list.nodes[0]?.choice ?? "x")).rejects.toThrow("from the list");
    });
  }, 60_000);

  it("parses every field of the launcher's own JSON, whatever nodes answered", async () => {
    await withCleanHome(async () => {
      const stdout = execFileSync(ragon as string, ["node", "list", "--json"], { encoding: "utf8", timeout: 30_000, shell: process.platform === "win32" });
      const raw = JSON.parse(stdout.split("\n").filter((line) => line.trim().startsWith("{")).pop() as string) as { thisMachine: string; nodes: Record<string, unknown>[] };
      const parsed = parseList(stdout);
      expect(parsed.thisMachine).toBe(raw.thisMachine);
      expect(parsed.nodes).toHaveLength(raw.nodes.length);
      parsed.nodes.forEach((node, index) => {
        const source = raw.nodes[index];
        expect([node.name, node.id, node.state, node.version, node.inUse, node.coding, node.model, node.contextTokens]).toEqual(
          [source.name, source.id, source.state, source.version, source.inUse, source.coding, source.model, source.contextTokens],
        );
      });
    });
  }, 60_000);

  // A node can leave the network between the browse and the choice, so this one is for the release
  // check's QA client (RAGON_REAL_NODE_USE=1, a client with a stable node), not for every LAN.
  it.skipIf(!requireNodeUse)("chooses a listed node with the real `ragon node use`, which remembers it", async () => {
    await withCleanHome(async () => {
      const nodes = new Nodes();
      const list = await nodes.list(ragon as string);
      const printed = await nodes.use(ragon as string, requiredChoice(list));
      expect(printed.length).toBeGreaterThan(0);
      expect(fs.existsSync(path.join(process.env.CODEX_HOME as string, "node.json"))).toBe(true);
    });
  }, 60_000);
});
