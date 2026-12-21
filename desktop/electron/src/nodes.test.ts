// Settings › Node's calls (nodes.ts) through a stand-in `ragon node`: the list read from its JSON,
// and a choice sent back only when the last list offered it, never an address.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { Nodes, isStatusKind, parseList, statusText } from "./nodes";
import { nodeScript } from "./test-ragon";

const LIST = {
  thisMachine: "client",
  nodes: [
    { name: "spark-1", id: "11111111-aaaa", choice: "spark-1", inUse: true, model: "RadixArk/Qwen3.8-27B-NVFP4", contextTokens: 262144, state: "ready", version: "0.9.1", coding: true },
    { name: "", id: "22222222-bbbb", choice: "22222222-bbbb", inUse: false, model: null, contextTokens: null, state: "stopped", version: "0.9.1", coding: true },
    { name: "lab box.local", id: "", choice: "lab box.local", inUse: false, model: null, contextTokens: null, state: "", version: "", coding: false },
  ],
  rememberedAway: null,
  hint: null,
};

describe("Settings › Node", () => {
  it("reads the list from the last JSON line, and keeps only plain names and ids as choices", () => {
    const list = parseList(`Note: node spark-1 runs Ragon 0.9.0, this machine 0.9.1.\n${JSON.stringify(LIST)}\n`);
    expect(list.thisMachine).toBe("client");
    expect(list.nodes.map((node) => node.choice)).toEqual(["spark-1", "22222222-bbbb", null]);
    expect(list.nodes[0].inUse).toBe(true);
    expect(() => parseList("No Ragon node answered on this network.\n")).toThrow("older than the app");
  });

  it("runs ragon node list --json and ragon node use <name>, and refuses what the list did not offer", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-nodes-")));
    const log = path.join(home, "calls.txt");
    const ragon = nodeScript(home, "ragon", `require("fs").appendFileSync(${JSON.stringify(log)}, process.argv.slice(2).join(" ") + "\\n");
if (process.argv[3] === "list") console.log(${JSON.stringify(JSON.stringify(LIST))});
else console.log("Using node " + process.argv[4] + " at http://192.168.50.106:8000.");
`);
    const nodes = new Nodes();
    // Nothing listed yet: nothing may be chosen.
    await expect(nodes.use(ragon, "spark-1")).rejects.toThrow("from the list");
    const list = await nodes.list(ragon);
    expect(list.nodes).toHaveLength(3);
    await expect(nodes.use(ragon, "22222222-bbbb")).resolves.toContain("Using node");
    for (const refused of ["192.168.50.106", "spark-9", "--help", "spark-1 ; rm", "lab box.local", 7]) {
      await expect(nodes.use(ragon, refused)).rejects.toThrow("from the list");
    }
    expect(fs.readFileSync(log, "utf8").trim().split("\n")).toEqual(["node list --json", "node use 22222222-bbbb"]);
  });

  it("discovers the node join feature through ragon-admin", async () => {
    const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-features-")));
    try {
      const ragon = nodeScript(dir, "ragon", `console.log(${JSON.stringify(JSON.stringify(LIST))});`);
      const nodes = new Nodes();
      expect((await nodes.list(ragon)).features.node_join_code).toBe(false);
      for (const [label, value, enabled] of [
        ["absent", {}, false],
        ["off", { node_join_code: false }, false],
        ["on", { node_join_code: true }, true],
        ["string", { node_join_code: "true" }, false],
      ] as const) {
        const admin = nodeScript(dir, `admin-${label}`, `
if (process.argv.slice(2).join(" ") !== "node features") process.exit(2);
console.log(${JSON.stringify(JSON.stringify(value))});
`);
        const list = await nodes.list(ragon, admin);
        expect(list.features.node_join_code, label).toBe(enabled);
        expect(list.nodes).toHaveLength(LIST.nodes.length);
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("offers no choice on a node or with a configured host", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-nodes-")));
    const ragon = nodeScript(home, "ragon", `console.log(${JSON.stringify(JSON.stringify({ ...LIST, thisMachine: "node" }))});\n`);
    const nodes = new Nodes();
    expect((await nodes.list(ragon)).thisMachine).toBe("node");
    await expect(nodes.use(ragon, "spark-1")).rejects.toThrow("from the list");
  });
});

describe("Settings › Notifications and Connections: status text", () => {
  it("runs only the fixed read-only commands and keeps a failure as text", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "status-"));
    const ragon = nodeScript(dir, "ragon", 'const a = process.argv.slice(2).join(" "); if (a === "signal status") { process.stderr.write("no bridge\\n"); process.exit(1); } console.log("said " + a);');
    const text = await statusText(ragon, "messengers");
    expect(text).toContain("ragon chat status\nsaid chat status");
    expect(text).toContain("ragon signal status\nnot available: no bridge");
    expect(await statusText(ragon, "devices")).toContain("said web devices");
    await expect(statusText(ragon, "rm -rf")).rejects.toThrow("unknown status");
    expect(isStatusKind("constructor")).toBe(false);
  });
});
