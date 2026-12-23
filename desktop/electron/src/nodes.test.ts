// Settings › Node's calls (nodes.ts) through a stand-in `ragon node`: the list read from its JSON,
// and a choice sent back only when the last list offered it, never an address.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { Nodes, installKindFile, installQuestion, isStatusKind, parseList, saveInstallKind, statusText, type Machine } from "./nodes";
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

describe("the installer's question at the first start (FRONTDOOR R2, OP25, OP26)", () => {
  const ID = "33333333-cccc";
  const write = (file: string, text: string) => {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
  };
  /** A machine with or without the node of its platform installed, all in one temporary folder. */
  const machine = (platform: NodeJS.Platform, installed: boolean, advertised = true): Machine => {
    const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-install-")));
    const programData = path.join(root, "ProgramData");
    if (installed) {
      write(path.join(root, "Library/LaunchDaemons/ai.dreamference.ragon-node.plist"), "<plist/>");
      if (advertised) write(path.join(root, "Library/Application Support/Ragon/.config/dreamference/node-id"), `${ID}\n`);
      write(path.join(programData, "Ragon", "node-id"), `${ID}\r\n`);
    }
    return { platform, home: path.join(root, "home"), hostname: "desk-mac.local", user: "someone", env: { ProgramData: programData }, root };
  };

  it("asks on a Mac and a Windows node, and names what the primary runs", () => {
    expect(installQuestion(machine("darwin", true))).toEqual({ ask: true, self: ID, command: `ragon-admin node add ${ID} --user someone` });
    expect(installQuestion(machine("win32", true))).toEqual({ ask: true, self: ID, command: `ragon-admin node add ${ID} --user RagonJob` });
  });

  it("asks no client and no Linux machine", () => {
    for (const each of [machine("darwin", false), machine("win32", false), machine("linux", true), { ...machine("win32", true), env: {} }]) {
      expect(installQuestion(each)).toEqual({ ask: false, self: null, command: null });
    }
  });

  it("names a Mac that is not advertised by its host name, and keeps shell characters out of the command", () => {
    const quiet = machine("darwin", true, false);
    expect(installQuestion(quiet)).toMatchObject({ self: null, command: "ragon-admin node add desk-mac.local --user someone" });
    expect(installQuestion({ ...quiet, hostname: "a; rm", user: "$(id)" }).command).toBe("ragon-admin node add <this machine> --user <account>");
  });

  it("asks once: a saved answer, the installer's or the app's, ends it, and a damaged one does not", () => {
    const mac = machine("darwin", true);
    // The installer was answered "Add to my cluster" and goes on with it: the app does not ask again.
    const joining = path.join(path.dirname(installKindFile(mac.home)), "joins-cluster");
    write(joining, "");
    expect(installQuestion(mac).ask).toBe(false);
    fs.rmSync(joining);
    write(installKindFile(mac.home), "both\n");
    expect(installQuestion(mac).ask).toBe(true);
    saveInstallKind(mac.home, "join");
    expect(fs.readFileSync(installKindFile(mac.home), "utf8")).toBe("join\n");
    expect(installQuestion(mac).ask).toBe(false);
    expect(() => saveInstallKind(mac.home, "both")).toThrow("unknown kind of install");
  });
});
