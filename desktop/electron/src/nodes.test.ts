// Settings › Node's calls (nodes.ts) through a stand-in `ragon node`: the list read from its JSON,
// and a choice sent back only when the last list offered it, never an address.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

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

  it("says which machines can take a node in, and none when ragon does not say (#1413)", () => {
    const nodes = [{ ...LIST.nodes[0], takesNodes: true }, { ...LIST.nodes[1], takesNodes: false }, LIST.nodes[2]];
    expect(parseList(JSON.stringify({ ...LIST, nodes })).nodes.map((node) => node.takesNodes)).toEqual([true, false, false]);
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
      write(path.join(root, "Program Files/Ragon/node-install"), "tag=v0.9.12\r\nservice=ragon-node\r\n");
      write(path.join(root, "Program Files/Ragon/current/bin/ragon.exe"), "");
    }
    return {
      platform, home: path.join(root, "home"), user: "someone",
      env: { ProgramData: programData, ProgramFiles: path.join(root, "Program Files") }, root,
      jobProfile: async () => path.join(root, "Users/RagonJob"),
      serviceCommand: async () => null,
    };
  };

  it("asks on a Mac and a Windows node, and names what the primary runs", async () => {
    expect(await installQuestion(machine("darwin", true))).toEqual({ ask: true, self: ID, command: `ragon-admin node add ${ID} --user someone` });
    expect(await installQuestion(machine("win32", true))).toEqual({ ask: true, self: ID, command: `ragon-admin node add ${ID} --user RagonJob` });
  });

  it("asks no client and no Linux machine", async () => {
    for (const each of [machine("darwin", false), machine("win32", false), machine("linux", true), { ...machine("win32", true), env: {} }]) {
      expect(await installQuestion(each)).toEqual({ ask: false, self: null, command: null });
    }
  });

  it("names no command that would fail for a Mac without a node id (#1455), and keeps shell characters out of the others", async () => {
    expect(await installQuestion(machine("darwin", true, false))).toEqual({ ask: true, self: null, command: null });
    expect((await installQuestion({ ...machine("darwin", true), user: "$(id)" })).command).toBe(`ragon-admin node add ${ID} --user <account>`);
  });

  describe("on a PC whose node id only administrators may read (#1494)", () => {
    const closed = (pc: Machine) => {
      const id = path.join(pc.env.ProgramData!, "Ragon", "node-id");
      const read = fs.readFileSync;
      return vi.spyOn(fs, "readFileSync").mockImplementation(((file: fs.PathOrFileDescriptor, ...rest: [BufferEncoding]) => {
        if (file === id) throw Object.assign(new Error(`EPERM: operation not permitted, open '${id}'`), { code: "EPERM" });
        return read(file, ...rest);
      }) as typeof fs.readFileSync);
    };
    afterEach(() => vi.restoreAllMocks());

    /** The service's command line as `server install` writes it, with `options` before the model server's own words. */
    const line = (options: string, engine = "") => String.raw`"C:\Program Files\Ragon\current\bin\ragon.exe" server run --service --name ragon-node`
      + String.raw` --state-dir "C:\Program Data\Ragon\node\\" --host 127.0.0.1 --port 8000 --jobs-dir C:\ProgramData\Ragon\jobs${options}`
      + String.raw` -- "C:\Program Files\Ragon\current\engine\ragon-serve.exe" --model D:\m --host 0.0.0.0${engine}`;
    const NAMED = { ask: true, self: ID, command: `ragon-admin node add ${ID} --user RagonJob` };

    it("reads the id from the service's command line, also on a node that an older version installed", async () => {
      const pc = { ...machine("win32", true), serviceCommand: async (service: string) => (service === "ragon-node" ? line(` --advertise ${ID}`) : null) };
      // The record as v0.9.11 wrote it, with the tag of the update; nothing else was left for users.
      write(path.join(pc.env.ProgramFiles!, "Ragon", "node-install"), "tag=v0.9.12\r\nservice=ragon-node\r\ncreated=user:RagonJob,service:ragon-node\r\nport=8000\r\n");
      const spy = closed(pc);
      expect(await installQuestion(pc)).toEqual(NAMED);
      expect(spy).toHaveBeenCalled();
    });

    it("asks for the service that the install record names, and for nothing that is no plain name", async () => {
      const asked: string[] = [];
      const pc = { ...machine("win32", true), serviceCommand: async (service: string) => { asked.push(service); return line(` --advertise ${ID}`); } };
      const record = path.join(pc.env.ProgramFiles!, "Ragon", "node-install");
      closed(pc);
      for (const service of ["office-node", "-office", "_office"]) {
        write(record, `tag=v0.9.12\r\nservice=${service}\r\n`);
        expect(await installQuestion(pc)).toEqual(NAMED);
      }
      write(record, "tag=v0.9.12\r\nservice=x'; calc '\r\n");
      expect((await installQuestion(pc)).self).toBeNull();
      expect(asked).toEqual(["office-node", "-office", "_office"]);
    });

    it("names how an administrator reads it when the service names no id", async () => {
      const pc = machine("win32", true);
      closed(pc);
      // Not readable, not advertised, the model server's own word, no id at all.
      for (const text of [null, line(""), line("", ` --advertise ${ID}`), line(" --advertise")]) {
        expect(await installQuestion({ ...pc, serviceCommand: async () => text })).toEqual({
          ask: true, self: null, command: "ragon-admin node add <node id> --user RagonJob",
          readId: `Get-Content -LiteralPath '${path.join(pc.env.ProgramData!, "Ragon", "node-id")}'`,
        });
      }
    });

    it("still says that there is none when the file is missing", async () => {
      const pc = machine("win32", true);
      fs.rmSync(path.join(pc.env.ProgramData!, "Ragon", "node-id"));
      expect(await installQuestion(pc)).toEqual({ ask: true, self: null, command: null });
    });
  });

  it("asks once: a saved answer, the installer's or the app's, ends it, and a damaged one does not", async () => {
    const mac = machine("darwin", true);
    // The installer was answered "Add to my cluster" and goes on with it: the app does not ask again.
    const joining = path.join(path.dirname(installKindFile(mac.home)), "joins-cluster");
    write(joining, "");
    expect((await installQuestion(mac)).ask).toBe(false);
    fs.rmSync(joining);
    write(installKindFile(mac.home), "both\n");
    expect((await installQuestion(mac)).ask).toBe(true);
    saveInstallKind(mac.home, "join");
    expect(fs.readFileSync(installKindFile(mac.home), "utf8")).toBe("join\n");
    expect((await installQuestion(mac)).ask).toBe(false);
    expect(() => saveInstallKind(mac.home, "both")).toThrow("unknown kind of install");
  });

  const KEY = ".config/dreamference/primary-jwt.pub.pem";
  const NOTHING = { ask: false, self: null, command: null };

  it("does not ask a node that was paired before the installers kept an answer (#1411)", async () => {
    const mac = machine("darwin", true);
    write(path.join(mac.home, KEY), "Primary-Node: 11111111-aaaa\n");
    expect(await installQuestion(mac)).toEqual(NOTHING);
    const pc = machine("win32", true);
    write(path.join(pc.root!, "Users/RagonJob", KEY), "Primary-Node: 11111111-aaaa\n");
    expect(await installQuestion(pc)).toEqual(NOTHING);
    // No such account, or it never logged in: not paired.
    expect((await installQuestion({ ...machine("win32", true), jobProfile: async () => null })).ask).toBe(true);
  });

  it("knows a PC by the key its service keeps, which this person may not read (#1568)", async () => {
    const pc = machine("win32", true);
    const kept = path.join(pc.env.ProgramData!, "Ragon", "node", KEY);
    write(kept.replace(/pem$/, "lock"), "");
    expect((await installQuestion(pc)).ask).toBe(true);
    write(kept, "Primary-Node: 11111111-aaaa\n");
    expect(await installQuestion(pc)).toEqual(NOTHING);
    // As Windows answers a standard user: refused when it is there, missing when it is not.
    const stat = fs.statSync;
    const spy = vi.spyOn(fs, "statSync").mockImplementation(((file: fs.PathLike, ...rest: []) => {
      if (file === kept) throw Object.assign(new Error("EPERM: operation not permitted"), { code: "EPERM" });
      return stat(file, ...rest);
    }) as typeof fs.statSync);
    try {
      expect(await installQuestion({ ...pc, jobProfile: async () => null })).toEqual(NOTHING);
      expect(spy).toHaveBeenCalledWith(kept);
    } finally {
      spy.mockRestore();
    }
  });

  it("knows a Mac that its primary added by the key the service keeps (#1411)", async () => {
    const mac = machine("darwin", true);
    const kept = path.join(mac.root!, "Library/Application Support/Ragon/node", KEY);
    // A refused pairing leaves the folder, open and with its lock only.
    write(kept.replace(/pem$/, "lock"), "");
    expect((await installQuestion(mac)).ask).toBe(true);
    write(kept, "Primary-Node: 11111111-aaaa\n");
    expect(await installQuestion(mac)).toEqual(NOTHING);
  });

  // Another account's key: the system says no more than that it may not be read. Root may read everything.
  it.skipIf(process.platform === "win32" || process.getuid?.() === 0)("takes a key it may not read for a key (#1411)", async () => {
    const mac = machine("darwin", true);
    const folder = path.join(mac.root!, "Library/Application Support/Ragon/node", path.dirname(KEY));
    write(path.join(folder, path.basename(KEY)), "Primary-Node: 11111111-aaaa\n");
    fs.chmodSync(folder, 0o000);
    try {
      expect(await installQuestion(mac)).toEqual(NOTHING);
    } finally {
      fs.chmodSync(folder, 0o700);
    }
  });

  it("does not ask on a PC whose node was uninstalled and left its id behind (#1414)", async () => {
    const pc = machine("win32", true);
    fs.rmSync(path.join(pc.root!, "Program Files/Ragon"), { recursive: true });
    expect(fs.existsSync(path.join(pc.root!, "ProgramData/Ragon/node-id"))).toBe(true);
    expect(await installQuestion(pc)).toEqual(NOTHING);
    // Half of an install is no node either.
    write(path.join(pc.root!, "Program Files/Ragon/node-install"), "tag=v0.9.12\r\n");
    expect(await installQuestion(pc)).toEqual(NOTHING);
  });
});
