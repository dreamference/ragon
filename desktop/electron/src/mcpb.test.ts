import { spawn } from "node:child_process";
import fs from "node:fs";
import files from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { BUNDLE_NAME, bundleName, bundleServer, entryPath, fetchingCommand, installBundle, listBundles, readArchive, readBundle, removeBundle, settingValues, substitute, ENTRY_LIMIT } from "./mcpb";
import { makeZip, manifestText, type FixtureEntry } from "./test-zip";

let scratch: string;
let codexHome: string;
let places: { home: string; desktop: string; documents: string; downloads: string };

beforeEach(() => {
  scratch = fs.mkdtempSync(path.join(os.tmpdir(), "mcpb-test-"));
  codexHome = path.join(scratch, ".ragon");
  places = { home: path.join(scratch, "home"), desktop: path.join(scratch, "home", "Desktop"), documents: path.join(scratch, "home", "Documents"), downloads: path.join(scratch, "home", "Downloads") };
});
afterEach(() => fs.rmSync(scratch, { recursive: true, force: true }));

/** Writes a crafted bundle into the scratch folder and returns its path. */
function bundle(entries: FixtureEntry[], signature?: Buffer, name = "b.mcpb"): string {
  const file = path.join(scratch, name);
  fs.writeFileSync(file, makeZip(entries, signature));
  return file;
}
const good = (extra: Record<string, unknown> = {}): FixtureEntry[] => [
  { name: "manifest.json", data: manifestText(extra) },
  { name: "server/" },
  { name: "server/index.js", data: "console.log('hi')\n" },
];

describe("entryPath", () => {
  it("keeps a plain relative path and drops a folder's trailing slash", () => {
    expect(entryPath("server/index.js")).toBe("server/index.js");
    expect(entryPath("server/")).toBe("server");
  });
  it.each(["/etc/passwd", "C:/x", "c:x", "../x", "a/../../x", "a/./b", "a//b", "a\\..\\b", "a\u0000b", ""])("refuses %j", (name) => {
    expect(() => entryPath(name)).toThrow();
  });
});

describe("readArchive", () => {
  it("lists a good bundle's entries, unsigned", async () => {
    const archive = await readArchive(bundle(good()));
    expect(archive.signed).toBe(false);
    expect(archive.entries.map((entry) => [entry.path, entry.directory])).toEqual([["manifest.json", false], ["server", true], ["server/index.js", false]]);
  });
  it("finds the zip before a signature block and says the bundle is signed", async () => {
    const archive = await readArchive(bundle(good(), Buffer.from("not really DER")));
    expect(archive.signed).toBe(true);
    expect(archive.entries).toHaveLength(3);
  });
  it("refuses a damaged signature block", async () => {
    const file = bundle(good(), Buffer.from("x"));
    const bytes = fs.readFileSync(file);
    const at = bytes.lastIndexOf(Buffer.from("MCPB_SIG_V1")) + 11;
    bytes.writeUInt32LE(999, at);
    fs.writeFileSync(file, bytes);
    await expect(readArchive(file)).rejects.toThrow(/signature block/);
  });
  it("refuses a file that is not a zip", async () => {
    const file = path.join(scratch, "x.mcpb");
    fs.writeFileSync(file, "hello, this is not a zip at all".repeat(4));
    await expect(readArchive(file)).rejects.toThrow(/not a zip/);
  });
  it.each([
    ["an absolute path", "/tmp/evil", /absolute/],
    ["a path with ..", "../evil", /leaves its folder/],
    ["a nested ..", "server/../../evil", /leaves its folder/],
    ["a Windows drive", "C:/evil", /absolute/],
    ["a backslash", "..\\evil", /unsafe/],
  ])("refuses %s", async (_what, name, message) => {
    await expect(readArchive(bundle([...good(), { name, data: "x" }]))).rejects.toThrow(message);
  });
  it("refuses a link, even one pointing inside", async () => {
    await expect(readArchive(bundle([...good(), { name: "server/link", data: "index.js", mode: 0o120777 }]))).rejects.toThrow(/link/);
  });
  it("refuses a device or other special file", async () => {
    await expect(readArchive(bundle([...good(), { name: "server/fifo", data: "", mode: 0o010644 }]))).rejects.toThrow(/not a file or a folder/);
  });
  it("refuses an encrypted entry and an unknown method", async () => {
    await expect(readArchive(bundle([...good(), { name: "secret", data: "x", flags: 1 }]))).rejects.toThrow(/encrypted/);
    await expect(readArchive(bundle([...good(), { name: "odd", data: "x", method: 12 }]))).rejects.toThrow(/method 12/);
  });
  it("refuses the same path twice, whatever its case", async () => {
    await expect(readArchive(bundle([...good(), { name: "Server/Index.js", data: "x" }]))).rejects.toThrow(/twice/);
  });
  it("refuses more files than the limit", async () => {
    const many = Array.from({ length: ENTRY_LIMIT + 1 }, (_, index) => ({ name: `f${index}`, data: "", deflate: false }));
    await expect(readArchive(bundle(many))).rejects.toThrow(/more than 20000 files/);
  });
  it("refuses a bundle whose declared sizes add up past the limit", async () => {
    await expect(readArchive(bundle([...good(), { name: "a", data: "x", size: 0x7fffffff }, { name: "b", data: "x", size: 0x7fffffff }]))).rejects.toThrow(/more than 1024 MB/);
  });
});

describe("readBundle", () => {
  it("shows the manifest: names, author, the command with the folder in it, the settings, unsigned", async () => {
    const { summary } = await readBundle(bundle(good()), codexHome, places, "linux");
    const dir = path.join(codexHome, "mcpb", "notes-search");
    expect(summary).toMatchObject({
      name: "notes-search", displayName: "Notes search", version: "1.2.0", author: "Example Tools", serverType: "node",
      command: "node", args: [`${dir}/server/index.js`, "--root", "${user_config.root}"], env: { NOTES_TOKEN: "${user_config.token}" },
      signed: false, files: 2, fetches: null, refusal: null, installed: false,
    });
    expect(summary.settings.map((setting) => [setting.key, setting.type, setting.required, setting.sensitive, setting.default])).toEqual([
      ["root", "directory", true, false, `${places.home}/notes`], ["token", "string", false, true, null], ["limit", "number", false, false, 10],
    ]);
  });
  it("refuses a bundle with no manifest, or a manifest that is not JSON", async () => {
    await expect(readBundle(bundle([{ name: "x", data: "y" }]), codexHome, places)).rejects.toThrow(/no manifest.json/);
    await expect(readBundle(bundle([{ name: "manifest.json", data: "{" }]), codexHome, places)).rejects.toThrow(/not JSON/);
  });
  it("says why a uv bundle or one for another platform is not installed here", async () => {
    expect((await readBundle(bundle(good({ server: { type: "uv", entry_point: "src/server.py" } })), codexHome, places, "linux")).summary.refusal).toMatch(/fetch its Python packages/);
    expect((await readBundle(bundle(good({ compatibility: { platforms: ["darwin", "win32"] } })), codexHome, places, "linux")).summary.refusal).toMatch(/only on darwin, win32/);
  });
  it("names a package runner as fetching", async () => {
    const { summary } = await readBundle(bundle(good({ server: { type: "node", mcp_config: { command: "npx", args: ["-y", "something"] } } })), codexHome, places);
    expect(summary.fetches).toBe("npx");
  });
});

describe("names, substitution and settings", () => {
  it("makes a manifest's name a server name", () => {
    expect(bundleName("My MCP Extension")).toBe("My-MCP-Extension");
    expect(bundleName("@scope/tool.v2")).toBe("scope-tool-v2");
    expect(BUNDLE_NAME.test(bundleName("x".repeat(200)))).toBe(true);
    expect(() => bundleName("../..")).toThrow();
  });
  it("substitutes the folder, the user's folders and the settings", () => {
    const where = { dir: "/b", ...places };
    expect(substitute("${__dirname}/a ${HOME} ${user_config.k} ${unknown}", where, { k: ["x", "y"] })).toBe(`/b/a ${places.home} x,y \${unknown}`);
    expect(substitute("${user_config.k}", where, null)).toBe("${user_config.k}");
    expect(substitute("${user_config.missing}", where, {})).toBe("");
  });
  it("expands a whole-argument setting with several values into one argument each, applies the platform's override", () => {
    const manifest = JSON.parse(manifestText({
      server: { type: "binary", mcp_config: { command: "server/tool", args: ["${user_config.dirs}"], env: {}, platform_overrides: { win32: { args: ["--win", "${user_config.dirs}"] } } } },
    }));
    expect(bundleServer(manifest, "/b", places, { dirs: ["/x", "/y"] }, "linux")).toEqual({ command: "/b/server/tool", args: ["/x", "/y"], cwd: "/b" });
    expect(bundleServer(manifest, "/b", places, { dirs: ["/x"] }, "win32").args).toEqual(["--win", "/x"]);
    expect(bundleServer(manifest, "/b", places, { dirs: ["/x"] }, "win32").command).toMatch(/tool\.exe$/);
  });
  it("runs node with the entry point when a bundle has no mcp_config", () => {
    const manifest = { name: "n", server: { type: "node", entry_point: "server/index.js" } };
    expect(bundleServer(manifest, "/b", places, {}, "linux")).toEqual({ command: "node", args: ["/b/server/index.js"], cwd: "/b" });
  });
  it("checks the settings: required, numbers in range, defaults", () => {
    const settings = [
      { key: "root", type: "directory" as const, title: "Root", description: "", required: true, sensitive: false, multiple: false, default: null, min: null, max: null },
      { key: "limit", type: "number" as const, title: "Limit", description: "", required: false, sensitive: false, multiple: false, default: 10, min: 1, max: 50 },
    ];
    expect(() => settingValues(settings, {})).toThrow(/Root is required/);
    expect(() => settingValues(settings, { root: "/n", limit: "99" })).toThrow(/between 1 and 50/);
    expect(settingValues(settings, { root: "/n", unasked: "x" })).toEqual({ root: "/n", limit: 10 });
  });
  it("knows the package runners", () => {
    expect(fetchingCommand("/usr/bin/npx")).toBe("npx");
    expect(fetchingCommand("C:\\tools\\uvx.exe")).toBe("uvx");
    expect(fetchingCommand("node")).toBeNull();
  });
});

describe("installBundle, listBundles, removeBundle", () => {
  it("unpacks into $CODEX_HOME/mcpb/<name>/ and returns the server config.toml gets", async () => {
    const file = bundle(good());
    const { name, dir, server } = await installBundle(file, codexHome, places, { expected: "notes-search", values: { root: "/notes", token: "s3cret" }, replace: false, platform: "linux" });
    expect(name).toBe("notes-search");
    expect(dir).toBe(path.join(codexHome, "mcpb", "notes-search"));
    expect(fs.readFileSync(path.join(dir, "server", "index.js"), "utf8")).toBe("console.log('hi')\n");
    expect(server).toEqual({ command: "node", args: [`${dir}/server/index.js`, "--root", "/notes"], env: { NOTES_TOKEN: "s3cret" }, cwd: dir });
    // Nothing is left beside it.
    expect(fs.readdirSync(path.join(codexHome, "mcpb"))).toEqual(["notes-search"]);
    expect(await listBundles(codexHome)).toEqual([{ name: "notes-search", displayName: "Notes search", version: "1.2.0", author: "Example Tools", dir }]);
  });
  it("refuses to overwrite an installed bundle unless asked, and replaces it when asked", async () => {
    const file = bundle(good());
    const options = { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" as const };
    await installBundle(file, codexHome, places, options);
    fs.writeFileSync(path.join(codexHome, "mcpb", "notes-search", "left.txt"), "x");
    await expect(installBundle(file, codexHome, places, options)).rejects.toThrow(/installed already/);
    expect((await readBundle(file, codexHome, places)).summary.installed).toBe(true);
    await installBundle(file, codexHome, places, { ...options, replace: true });
    expect(fs.existsSync(path.join(codexHome, "mcpb", "notes-search", "left.txt"))).toBe(false);
    expect(fs.readdirSync(path.join(codexHome, "mcpb"))).toEqual(["notes-search"]);
  });
  it("a failed replacement keeps the working bundle", async () => {
    const options = { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" as const };
    const installed = await installBundle(bundle(good()), codexHome, places, options);
    const config = path.join(codexHome, "config.toml");
    const configured = `[mcp_servers.notes-search]\nargs = [${JSON.stringify(installed.server.args[0])}]\n`;
    fs.writeFileSync(config, configured);

    const replacement = bundle([
      { name: "manifest.json", data: manifestText({
        server: { type: "node", entry_point: "server/new.js", mcp_config: { command: "node", args: ["${__dirname}/server/new.js"] } },
      }) },
      { name: "server/new.js", data: "// replacement server\n" },
    ], undefined, "replacement.mcpb");
    const staging = path.join(codexHome, "config.toml.tmp");
    fs.mkdirSync(staging);
    const failing = {
      ...options,
      replace: true,
      saveConfig: () => fs.promises.writeFile(staging, "[mcp_servers.notes-search]\nargs = []\n"),
    };
    await expect(installBundle(replacement, codexHome, places, failing)).rejects.toThrow();

    expect(fs.readFileSync(config, "utf8")).toBe(configured);
    expect(fs.readFileSync(installed.server.args[0]!, "utf8")).toBe("console.log('hi')\n");
    expect(fs.readdirSync(path.join(codexHome, "mcpb"))).toEqual(["notes-search"]);
  });
  it("leaves nothing behind when an entry fails its checksum", async () => {
    const file = bundle(good());
    const bytes = fs.readFileSync(file);
    // The central directory's CRC is the one checked: corrupt it there.
    const central = bytes.lastIndexOf(Buffer.from("server/index.js")) - 46;
    bytes.writeUInt32LE(0x12345678, central + 16);
    fs.writeFileSync(file, bytes);
    await expect(installBundle(file, codexHome, places, { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" })).rejects.toThrow(/checksum/);
    expect(fs.readdirSync(path.join(codexHome, "mcpb"))).toEqual([]);
  });
  it("refuses an entry that inflates past the size it declares (a zip bomb)", async () => {
    const file = bundle([...good(), { name: "bomb", data: Buffer.alloc(1024 * 1024), size: 10 }]);
    await expect(installBundle(file, codexHome, places, { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" })).rejects.toThrow(/size it declares/);
    expect(fs.readdirSync(path.join(codexHome, "mcpb"))).toEqual([]);
  });
  it("refuses a file that changed since it was shown, and a required setting left empty", async () => {
    const file = bundle(good());
    await expect(installBundle(file, codexHome, places, { expected: "other", values: { root: "/n" }, replace: false })).rejects.toThrow(/changed since/);
    const noDefault = bundle(good({ user_config: { root: { type: "directory", title: "Notes folder", required: true } } }), undefined, "c.mcpb");
    await expect(installBundle(noDefault, codexHome, places, { expected: "notes-search", values: {}, replace: false })).rejects.toThrow(/Notes folder is required/);
  });
  it("asks about a package runner a setting names, before anything is installed", async () => {
    const file = bundle(good({ user_config: { runner: { type: "string", title: "Runner", default: "npx" } }, server: { type: "node", mcp_config: { command: "${user_config.runner}", args: ["-y", "something"] } } }));
    expect((await readBundle(file, codexHome, places)).summary.fetches).toBeNull();
    const asked: string[] = [];
    const fetching = async (command: string) => {
      asked.push(command);
      throw new Error(`${command} fetches what it runs`);
    };
    await expect(installBundle(file, codexHome, places, { expected: "notes-search", values: {}, replace: false, platform: "linux", fetching })).rejects.toThrow(/npx fetches/);
    expect(asked).toEqual(["npx"]);
    expect(fs.existsSync(path.join(codexHome, "mcpb"))).toBe(false);
  });
  it("makes a binary command inside the bundle runnable", async () => {
    if (process.platform === "win32") return;
    const file = bundle([{ name: "manifest.json", data: manifestText({ server: { type: "binary", mcp_config: { command: "${__dirname}/bin/tool", args: [] } } }) }, { name: "bin/tool", data: "#!/bin/sh\n", mode: 0o100644 }]);
    const { dir } = await installBundle(file, codexHome, places, { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" });
    expect(fs.statSync(path.join(dir, "bin", "tool")).mode & 0o111).not.toBe(0);
  });
  it("removes a bundle's folder, and refuses a name that is not one", async () => {
    await installBundle(bundle(good()), codexHome, places, { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" });
    await removeBundle(codexHome, "notes-search");
    expect(await listBundles(codexHome)).toEqual([]);
    await removeBundle(codexHome, "notes-search");
    await expect(removeBundle(codexHome, "../x")).rejects.toThrow(/not a bundle name/);
  });
  it("#6791 sweeps what an interrupted install left, and brings the stranded bundle back", async () => {
    await installBundle(bundle(good()), codexHome, places, { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" });
    const root = path.join(codexHome, "mcpb");
    // Cut off between moving the old folder aside and moving the new one in.
    fs.renameSync(path.join(root, "notes-search"), path.join(root, ".notes-search.0b8f6a52-4c1d-4e7a-9a3b-2f6d1c0e9b47.old"));
    fs.mkdirSync(path.join(root, ".notes-search.5d2c9e10-7b3a-4f68-8c21-6a4e0d9f1b35.partial", "server"), { recursive: true });
    expect((await listBundles(codexHome)).map((entry) => entry.name)).toEqual(["notes-search"]);
    expect(fs.readdirSync(root)).toEqual(["notes-search"]);
  });
  it("#6791 an install and a removal put a stranded bundle back first", async () => {
    const options = { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" as const };
    await installBundle(bundle(good()), codexHome, places, options);
    const root = path.join(codexHome, "mcpb");
    const strand = () => fs.renameSync(path.join(root, "notes-search"), path.join(root, ".notes-search.0b8f6a52-4c1d-4e7a-9a3b-2f6d1c0e9b47.old"));
    strand();
    await expect(installBundle(bundle(good()), codexHome, places, options)).rejects.toThrow(/installed already/);
    strand();
    await removeBundle(codexHome, "notes-search");
    expect(await listBundles(codexHome)).toEqual([]);
    expect(fs.readdirSync(root)).toEqual([]);
  });
  it("#6791 a listing during a replacement leaves the folder it moved aside", async () => {
    const options = { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" as const };
    await installBundle(bundle(good()), codexHome, places, options);
    const root = path.join(codexHome, "mcpb");
    fs.writeFileSync(path.join(root, "notes-search", "left.txt"), "x");
    const saveConfig = async () => {
      await listBundles(codexHome);
      throw new Error("the configuration was not saved");
    };
    await expect(installBundle(bundle(good()), codexHome, places, { ...options, replace: true, saveConfig })).rejects.toThrow(/not saved/);
    expect(fs.existsSync(path.join(root, "notes-search", "left.txt"))).toBe(true);
    expect(fs.readdirSync(root)).toEqual(["notes-search"]);
  });
});

// Another process of the same store (two `ragon-app` with different data folders and one CODEX_HOME):
// it replaces the bundle and stops with the old folder moved aside and the new one not yet in place.
const SECOND_PROCESS = `
import fs from "node:fs/promises";
const [, module, file, codexHome, places] = process.argv;
const { installBundle } = await import(module);
const rename = fs.rename;
fs.rename = async (from, to) => {
  if (String(from).endsWith(".partial")) {
    process.stdout.write("paused\\n");
    await new Promise((resolve) => process.stdin.once("data", resolve));
  }
  return rename(from, to);
};
const saveConfig = ({ dir }) => fs.writeFile(codexHome + "/server.txt", dir);
await installBundle(file, codexHome, JSON.parse(places), { expected: "notes-search", values: { root: "/n" }, replace: true, platform: "linux", saveConfig });
process.exit(0);
`;

describe("two processes on one bundle store", () => {
  const options = { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" as const };
  let root: string;
  let stop: (() => Promise<unknown>) | null = null;
  beforeEach(async () => {
    root = path.join(codexHome, "mcpb");
    await installBundle(bundle(good()), codexHome, places, options);
  });
  afterEach(async () => {
    await stop?.();
    stop = null;
  });

  async function pausedReplacement() {
    const file = bundle([...good(), { name: "new.txt", data: "new" }], undefined, "new.mcpb");
    const child = spawn(process.execPath, ["--input-type=module", "-e", SECOND_PROCESS, pathToFileURL(path.join(import.meta.dirname, "mcpb.ts")).href, file, codexHome, JSON.stringify(places)], { stdio: ["pipe", "pipe", "pipe"] });
    let errors = "";
    child.stderr.on("data", (data) => (errors += String(data)));
    child.stdin.on("error", () => null);
    const ended = new Promise<number | null>((resolve) => child.once("close", resolve));
    stop = () => {
      child.kill("SIGKILL");
      return ended;
    };
    await new Promise<void>((resolve, reject) => {
      child.stdout.once("data", () => resolve());
      child.once("close", () => reject(new Error(`the second process ended early: ${errors}`)));
    });
    return {
      resume: async () => {
        child.stdin.write("go\n");
        const code = await ended;
        if (code !== 0) throw new Error(`the second process failed: ${errors}`);
      },
      kill: stop,
    };
  }
  const leftovers = () => fs.readdirSync(root).filter((name) => name.startsWith(".")).map((name) => name.split(".").pop()).sort();

  it("#6791 a listing leaves the folders another process is installing with", async () => {
    const second = await pausedReplacement();
    await listBundles(codexHome);
    expect(leftovers()).toEqual(["old", "partial"]);
    await second.resume();
    expect(fs.readFileSync(path.join(root, "notes-search", "new.txt"), "utf8")).toBe("new");
    expect(fs.readdirSync(root)).toEqual(["notes-search"]);
  }, 30_000);
  it("#6791 a removal and an install are refused while another process is installing", async () => {
    const second = await pausedReplacement();
    await expect(removeBundle(codexHome, "notes-search", 100)).rejects.toThrow(/try again/);
    await expect(installBundle(bundle(good()), codexHome, places, { ...options, replace: true, waitMs: 100 })).rejects.toThrow(/try again/);
    expect(leftovers()).toEqual(["old", "partial"]);
    await second.resume();
    expect((await listBundles(codexHome)).map((entry) => entry.name)).toEqual(["notes-search"]);
  }, 30_000);
  it("#6791 a removal waits for another process's install to finish", async () => {
    const second = await pausedReplacement();
    const removed = removeBundle(codexHome, "notes-search", 20_000);
    // Long enough for a removal that does not wait to take the folders away.
    await new Promise((resolve) => setTimeout(resolve, 300));
    await second.resume();
    await removed;
    expect(fs.readdirSync(root)).toEqual([]);
  }, 30_000);
  it("#6791 a removal that waited for another process's install takes out the server it wrote too", async () => {
    const config = path.join(codexHome, "server.txt");
    const second = await pausedReplacement();
    const removed = removeBundle(codexHome, "notes-search", 20_000, async () => fs.rmSync(config));
    await new Promise((resolve) => setTimeout(resolve, 300));
    await second.resume();
    await removed;
    expect(fs.existsSync(config)).toBe(false);
    expect(fs.readdirSync(root)).toEqual([]);
  }, 30_000);
  it("#6791 a removal refused while another process is installing leaves the server", async () => {
    const second = await pausedReplacement();
    const removeConfig = vi.fn(async () => undefined);
    await expect(removeBundle(codexHome, "notes-search", 100, removeConfig)).rejects.toThrow(/try again/);
    expect(removeConfig).not.toHaveBeenCalled();
    await second.resume();
  }, 30_000);
  it("#6791 a process killed while installing holds nothing back", async () => {
    const second = await pausedReplacement();
    await second.kill();
    expect(leftovers()).toEqual(["old", "partial"]);
    expect((await listBundles(codexHome)).map((entry) => entry.name)).toEqual(["notes-search"]);
    expect(fs.readdirSync(root)).toEqual(["notes-search"]);
    expect(fs.existsSync(path.join(root, "notes-search", "new.txt"))).toBe(false);
  }, 30_000);
});

describe("a leftover that cannot be cleared", () => {
  const options = { expected: "notes-search", values: { root: "/n" }, replace: false, platform: "linux" as const };
  const old = ".notes-search.0b8f6a52-4c1d-4e7a-9a3b-2f6d1c0e9b47.old";
  let root: string;
  beforeEach(async () => {
    root = path.join(codexHome, "mcpb");
    await installBundle(bundle(good()), codexHome, places, options);
  });

  // Windows has no folder mode that refuses a change inside it.
  it.skipIf(process.platform === "win32")("#6791 a removal and an install fail when the stranded bundle cannot be put back", async () => {
    fs.renameSync(path.join(root, "notes-search"), path.join(root, old));
    fs.chmodSync(root, 0o555);
    try {
      await expect(removeBundle(codexHome, "notes-search")).rejects.toThrow(/an earlier install of notes-search left/);
      await expect(installBundle(bundle(good()), codexHome, places, options)).rejects.toThrow(/an earlier install of notes-search left/);
      expect(await listBundles(codexHome)).toEqual([]);
    } finally {
      fs.chmodSync(root, 0o755);
    }
    await removeBundle(codexHome, "notes-search");
    expect(fs.readdirSync(root)).toEqual([]);
  });
  it.skipIf(process.platform === "win32")("#6791 a removal fails and keeps the bundle when its older folder cannot be removed", async () => {
    const stuck = path.join(root, old, "stuck");
    fs.mkdirSync(stuck, { recursive: true });
    fs.writeFileSync(path.join(stuck, "file"), "x");
    fs.chmodSync(stuck, 0o555);
    try {
      await expect(removeBundle(codexHome, "notes-search")).rejects.toThrow(/an earlier install of notes-search left/);
      expect((await listBundles(codexHome)).map((entry) => entry.name)).toEqual(["notes-search"]);
    } finally {
      fs.chmodSync(stuck, 0o755);
    }
    await removeBundle(codexHome, "notes-search");
    expect(await listBundles(codexHome)).toEqual([]);
    expect(fs.readdirSync(root)).toEqual([]);
  });
  it.skipIf(process.platform === "win32")("#6791 a removal fails when the bundles cannot be looked at", async () => {
    fs.chmodSync(codexHome, 0o000);
    try {
      await expect(removeBundle(codexHome, "notes-search")).rejects.toThrow(/EACCES/);
    } finally {
      fs.chmodSync(codexHome, 0o755);
    }
    expect((await listBundles(codexHome)).map((entry) => entry.name)).toEqual(["notes-search"]);
  });
  it("#6791 a removal fails when an older folder of the same name in other capitals cannot be removed", async () => {
    const backup = path.join(root, old.replace("notes-search", "Notes-Search"));
    const alias = path.join(root, old);
    fs.mkdirSync(backup);
    // Model case-insensitive lookup without pretending that Linux is macOS.
    const { lstat, rm } = files;
    const lookup = vi.spyOn(files, "lstat").mockImplementation((entry, options) => {
      const resolved = entry === alias ? backup : entry === path.join(root, "Notes-Search") ? path.join(root, "notes-search") : entry;
      return lstat(resolved, options);
    });
    const refuse = vi.spyOn(files, "rm").mockImplementation(async (entry, options) => {
      if (entry === backup) throw new Error("backup cannot be removed");
      return rm(entry, options);
    });
    const removeConfig = vi.fn(async () => undefined);
    try {
      await expect(removeBundle(codexHome, "notes-search", 100, removeConfig)).rejects.toThrow(/an earlier install of notes-search left/);
      expect(removeConfig).not.toHaveBeenCalled();
      expect(fs.existsSync(path.join(root, "notes-search", "manifest.json"))).toBe(true);
    } finally {
      refuse.mockRestore();
      lookup.mockRestore();
    }
  });
  it("#6791 an uncleared differently capitalized backup does not block a distinct bundle", async () => {
    const backup = path.join(root, old.replace("notes-search", "Notes-Search"));
    const alias = path.join(root, old);
    fs.mkdirSync(backup);
    const { lstat, rename } = files;
    const lookup = vi.spyOn(files, "lstat").mockImplementation(async (entry, options) => {
      if (entry === alias || entry === path.join(root, "Notes-Search")) {
        throw Object.assign(new Error("not found on the case-sensitive store"), { code: "ENOENT" });
      }
      return lstat(entry, options);
    });
    const refuse = vi.spyOn(files, "rename").mockImplementation(async (from, to) => {
      if (from === backup) throw new Error("backup cannot be restored");
      return rename(from, to);
    });
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    Object.defineProperty(process, "platform", { ...platform, value: "darwin" });
    try {
      await removeBundle(codexHome, "notes-search");
      expect(fs.readdirSync(root)).toEqual([path.basename(backup)]);
    } finally {
      Object.defineProperty(process, "platform", platform);
      refuse.mockRestore();
      lookup.mockRestore();
    }
  });
  it("#6791 a removal keeps the folder when the server cannot be taken out, and takes the server out when the folder is gone", async () => {
    await expect(removeBundle(codexHome, "notes-search", 100, async () => { throw new Error("config.toml was not saved"); })).rejects.toThrow(/not saved/);
    expect((await listBundles(codexHome)).map((entry) => entry.name)).toEqual(["notes-search"]);
    fs.rmSync(root, { recursive: true });
    const removeConfig = vi.fn(async () => undefined);
    await removeBundle(codexHome, "notes-search", 100, removeConfig);
    expect(removeConfig).toHaveBeenCalledOnce();
  });
  it("#6791 a listing and a removal make nothing in a home without bundles", async () => {
    const empty = path.join(scratch, "empty");
    expect(await listBundles(empty)).toEqual([]);
    await removeBundle(empty, "notes-search");
    expect(fs.existsSync(empty)).toBe(false);
  });
});
