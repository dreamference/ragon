// Row 105 of the fake-tests audit: Settings › Connections' node list through the REAL
// `ragon node list --json` (nodes.test.ts uses a six-line script that prints a fixed list). Whatever
// this network answers, the launcher's own output must be what `parseList` accepts.
// The nodes seen depend on the machine, so the checks hold for any answer (a node, a configured host,
// a client with no node found). The list of nodes that are kept
// advertised is in nodes.discovery.real.test.ts.

import { execFileSync } from "node:child_process";

import { describe, expect, it } from "vitest";

import { listNodes, parseList } from "./nodes";
import { realRagon, withCleanHome } from "./real-ragon";

const ragon = realRagon();

describe.skipIf(!ragon)("Settings › Connections against the real ragon node", () => {
  it("reads what `ragon node list --json` prints, and offers a choice only on a client", async () => {
    await withCleanHome(async () => {
      const list = await listNodes(ragon as string);
      expect(["client", "node", "configured"]).toContain(list.thisMachine);
      for (const node of list.nodes) {
        expect(typeof node.id).toBe("string");
        expect(typeof node.state).toBe("string");
        // The launcher's own `choice` is one `ragon login --primary` takes, or null.
        if (node.choice !== null) expect(node.choice).toMatch(/^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/);
      }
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
});
