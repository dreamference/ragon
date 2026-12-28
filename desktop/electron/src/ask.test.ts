// Ask threads in the app (ask.ts, server.ts): the folders, the attachments, and a whole Ask thread
// through `AppServer` against a scripted `ragon` that plays both `prompt show --composed` and the
// app-server. Everything lives in a scratch folder; no real `ragon` and no model server is used.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { FILE_CAP, IMAGE_CAP, INCOGNITO_MARK, cleanFileName, composePrompt, folderOf, forgetIncognito, isFolder, isWorkFolder, linkThread, MessagePrompts, browserStatusIn, browserSwitchableIn, markIncognito, newFolder, serverRecordName, sweepIncognito, writeUpload } from "./ask";
import type { ForView } from "./api";
import { samePath } from "./platform";
import { AppServer } from "./server";
import { isAskThread } from "../../ui/src/ask";
import { nodeScript } from "./test-ragon";
import { skipWithoutLinks } from "./symlink-support";

const scratches: string[] = [];
const scratch = (tag: string) => {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), `ragon-app-ask-${tag}-`)));
  scratches.push(dir);
  return dir;
};
afterEach(() => {
  for (const dir of scratches.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

/**
 * A stand-in `ragon`: `prompt show <name> --composed` prints a known text and where it ran; `app-server`
 * answers `thread/start` with a new thread whose `cwd` is the one it was given, and records every
 * line it reads.
 */
function scriptedRagon(dir: string): string {
  return nodeScript(dir, "ragon", `const fs = require("fs");
const args = process.argv.slice(2);
if (args[0] === "prompt") {
  process.stdout.write("COMPOSED " + args[2] + " IN " + process.cwd());
  process.exit(0);
}
if (args[0] === "desk" && args[1] === "shell-path") {
  // The launcher's answer: the desk PATH for a folder under /desk/, nothing for a code project.
  if (args[2].startsWith("/desk/") && process.env.STUB_DESK_VIEW !== "code") process.stdout.write("/DESK/bin:" + (process.env.PATH || "") + "\\n");
  process.exit(0);
}
if (args[0] === "airgapped") {
  process.stdout.write('{"level":"' + (process.env.STUB_AIRGAPPED || "off") + '","tier":"default","source":"stub","invalid":[]}\\n');
  process.exit(0);
}
const log = ${JSON.stringify(path.join(dir, "received.jsonl"))};
const storedChats = ${JSON.stringify(path.join(dir, "stored-chats.json"))};
let buffer = "";
let threads = 0;
process.stdin.on("data", (chunk) => {
  buffer += chunk;
  let newline;
  while ((newline = buffer.indexOf("\\n")) >= 0) {
    const line = buffer.slice(0, newline);
    buffer = buffer.slice(newline + 1);
    fs.appendFileSync(log, line + "\\n");
    const message = JSON.parse(line);
    if (message.method === "thread/start") {
      const id = "thread-" + ++threads;
      process.stdout.write(JSON.stringify({ id: message.id, result: { thread: { id, cwd: message.params.cwd } } }) + "\\n");
    } else if ((message.method === "thread/list" || message.method === "thread/read") && fs.existsSync(storedChats)) {
      const chats = JSON.parse(fs.readFileSync(storedChats, "utf8"));
      const result = message.method === "thread/list" ? { data: chats } : { thread: chats[0] };
      process.stdout.write(JSON.stringify({ id: message.id, result }) + "\\n");
    } else if ("id" in message && message.method) {
      process.stdout.write(JSON.stringify({ id: message.id, result: {} }) + "\\n");
    }
  }
});
`);
}

// 30 s, not vitest's 5 s on Linux: the cases that wait here wait for a real stand-in process to answer, and each
// has a 45 s limit of its own that this stays under.
const until = async (check: () => boolean, ms = 30_000) => {
  const deadline = Date.now() + ms;
  while (!check()) {
    if (Date.now() > deadline) throw new Error("timed out");
    await new Promise((resolve) => setTimeout(resolve, 20));
  }
};

describe("Ask folders", () => {
  it("finds the answers-only folder by its prefix on subsequent turns", () => {
    const root = scratch("answers");
    const prompts = new MessagePrompts(root, null);
    const folder = prompts.newScratchFolder("answers");
    expect(path.basename(folder)).toMatch(/^answers-[0-9a-f]{16}$/);
    linkThread(root, "thread-1", folder);
    expect(prompts.scratchFolderOf("thread-1")).toBe(folder);
  });

  it("are private, named after their thread once it exists, and never outside the root", () => {
    const home = scratch("folders");
    const root = path.join(home, "ask");
    const folder = newFolder(root);
    expect(path.basename(folder)).toMatch(/^q-[0-9a-f]{16}$/);
    // Windows has no POSIX modes; the folder is private there by the profile's own ACLs.
    if (process.platform !== "win32") expect(fs.statSync(folder).mode & 0o777).toBe(0o700);
    expect(isFolder(root, folder)).toBe(true);
    expect(folderOf(root, "0199-thread")).toBeNull();
    linkThread(root, "0199-thread", folder);
    // A relative link here; on Windows a junction, which always holds the absolute target.
    const target = fs.readlinkSync(path.join(root, "0199-thread"));
    if (process.platform === "win32") expect(samePath(target, folder)).toBe(true);
    else expect(target).toBe(path.basename(folder));
    expect(folderOf(root, "0199-thread")).toBe(folder);
    // A second link for the same thread changes nothing; a path is not a thread id.
    linkThread(root, "0199-thread", folder);
    expect(() => linkThread(root, "../escape", folder)).toThrow();
    expect(folderOf(root, "../escape")).toBeNull();
    // A link planted in the root that points out of it is not an Ask folder.
    fs.symlinkSync(home, path.join(root, "planted"), process.platform === "win32" ? "junction" : undefined);
    expect(folderOf(root, "planted")).toBeNull();
    expect(isFolder(root, home)).toBe(false);
  });

  it("take a Work folder as one outside the Ask root, existing and named in full (DESKTOP §16 B33)", () => {
    const home = scratch("work");
    const root = path.join(home, "ask");
    const question = newFolder(root);
    const repo = path.join(home, "repo");
    fs.mkdirSync(repo);
    expect(isWorkFolder(root, repo)).toBe(true);
    expect(isWorkFolder(root, question)).toBe(false);
    expect(isWorkFolder(root, root)).toBe(false);
    expect(isWorkFolder(root, path.join(home, "missing"))).toBe(false);
    expect(isWorkFolder(root, "repo")).toBe(false);
    fs.writeFileSync(path.join(home, "file"), "x");
    expect(isWorkFolder(root, path.join(home, "file"))).toBe(false);
    fs.symlinkSync(question, path.join(home, "into-ask"), process.platform === "win32" ? "junction" : undefined);
    expect(isWorkFolder(root, path.join(home, "into-ask"))).toBe(false);
    // Inside the root, a folder whose name begins with two dots is still inside.
    fs.mkdirSync(path.join(root, "..dots"));
    expect(isWorkFolder(root, path.join(root, "..dots"))).toBe(false);
    expect(new MessagePrompts(root, null).workFolder(repo)).toBe(true);
    const prompts = new MessagePrompts(root, null, false, new Map([["/desk/budget", "/DESK/bin:/usr/bin"]]));
    expect(prompts.deskShellPath("/desk/budget", null)).toBe("/DESK/bin:/usr/bin");
    expect(prompts.deskShellPath("/work/repo", null)).toBeNull();
    expect(new MessagePrompts(root, null).deskShellPath("/desk/budget", "files")).toBeNull();
  });

  const NONE = { switchable: null, firstRun: null };
  /** Two names the app gave to servers it started. */
  const [ONE, OTHER] = ["1".repeat(32), "2".repeat(32)];
  const server = (pid: number, instance = ONE) => ({ pid, instance });
  const SAID = { pid: 42, instance: ONE, switchable: true, firstRun: { key: "chrome-linux", title: "Browser use is on", lines: ["Ragon found Chrome — it works."] } };
  /** The record of one server, as the launcher leaves it. */
  const recordOf = (home: string, pid: number, said: unknown = { ...SAID, pid }, instance = ONE) => {
    fs.mkdirSync(path.join(home, "browser"), { recursive: true, mode: 0o700 });
    const file = path.join(home, "browser", serverRecordName(server(pid, instance)));
    fs.writeFileSync(file, typeof said === "string" ? said : JSON.stringify(said), { mode: 0o600 });
    return file;
  };

  it("let @Browser switch browser use on only where the server's record says the user's settings have it off", (context) => {
    const home = scratch("browser");
    expect(browserSwitchableIn(home, server(42))).toBe(false);
    fs.mkdirSync(path.join(home, "browser"), { mode: 0o700 });
    const outside = path.join(home, "outside");
    fs.writeFileSync(outside, JSON.stringify(SAID), { mode: 0o600 });
    skipWithoutLinks(context);
    const link = path.join(home, "browser", serverRecordName(server(42)));
    fs.symlinkSync(outside, link);
    expect(browserSwitchableIn(home, server(42)), "a link is not the launcher's record").toBe(false);
    fs.rmSync(link);
    recordOf(home, 42, {});
    expect(browserSwitchableIn(home, server(42))).toBe(false);
    recordOf(home, 42, { ...SAID, switchable: false });
    expect(browserSwitchableIn(home, server(42))).toBe(false);
    recordOf(home, 42);
    expect(browserSwitchableIn(home, server(41))).toBe(false);
    expect(browserSwitchableIn(home, null)).toBe(false);
    expect(browserSwitchableIn(home, server(42))).toBe(true);
    expect(new MessagePrompts("", null, false, new Map(), true).browserSwitchable()).toBe(true);
    expect(new MessagePrompts("", null, true, new Map(), true).browserSwitchable(), "never at /airgapped on").toBe(false);
    expect(new MessagePrompts("", null).browserSwitchable()).toBe(false);
  });

  it("reads each server's own record, whatever the others beside it say", () => {
    const home = scratch("browser-servers");
    recordOf(home, 42);
    recordOf(home, 43, { ...SAID, pid: 43, switchable: false, firstRun: null });
    expect(browserStatusIn(home, server(42))).toEqual({ switchable: true, firstRun: SAID.firstRun });
    expect(browserStatusIn(home, server(43))).toEqual({ switchable: false, firstRun: null });
    expect(browserStatusIn(home, server(44))).toEqual(NONE);
    fs.renameSync(path.join(home, "browser", serverRecordName(server(43))), path.join(home, "browser", serverRecordName(server(44))));
    expect(browserStatusIn(home, server(44)), "a record that names another process").toEqual(NONE);
  });

  it("tells two live servers with the same process id apart", () => {
    // Two process namespaces, one home (#4384).
    const home = scratch("browser-namespaces");
    recordOf(home, 42);
    recordOf(home, 42, { ...SAID, instance: OTHER, switchable: false, firstRun: null }, OTHER);
    expect(browserStatusIn(home, server(42))).toEqual({ switchable: true, firstRun: SAID.firstRun });
    expect(browserStatusIn(home, server(42, OTHER))).toEqual({ switchable: false, firstRun: null });
    fs.rmSync(path.join(home, "browser", serverRecordName(server(42, OTHER))));
    expect(browserSwitchableIn(home, server(42))).toBe(true);
    expect(browserStatusIn(home, server(42, OTHER))).toEqual(NONE);
    recordOf(home, 42, SAID, OTHER);
    expect(browserStatusIn(home, server(42, OTHER)), "a record that names another server").toEqual(NONE);
  });

  it("offers nothing for a record that is not the launcher's", () => {
    const home = scratch("browser-damaged");
    for (const said of ["", "broken", "null", "42", ...[
      { pid: 42 }, { pid: 42, instance: ONE }, { pid: 42, instance: ONE, switchable: "true" }, { pid: "42", instance: ONE, switchable: true },
      { instance: ONE, switchable: true }, { switchable: true }, { pid: 42, switchable: true }, { pid: 42, instance: OTHER, switchable: true },
    ].map((said) => JSON.stringify(said))]) {
      recordOf(home, 42, said);
      expect(browserStatusIn(home, server(42)), said).toEqual(NONE);
    }
    recordOf(home, 42, { pid: 42, instance: ONE, switchable: false });
    expect(browserStatusIn(home, server(42))).toEqual({ switchable: false, firstRun: null });
  });

  it("bounds the record and refuses a substituted browser folder", () => {
    const home = scratch("browser-status");
    const record = recordOf(home, 42);
    expect(browserStatusIn(home, server(42))).toEqual({ switchable: true, firstRun: SAID.firstRun });
    fs.appendFileSync(record, " ".repeat(65536));
    expect(browserStatusIn(home, server(42))).toEqual(NONE);
    recordOf(home, 42);
    const dir = path.join(home, "browser");
    const moved = path.join(home, "moved");
    fs.renameSync(dir, moved);
    fs.symlinkSync(moved, dir, "junction");
    expect(browserSwitchableIn(home, server(42))).toBe(false);
    expect(browserStatusIn(home, server(42))).toEqual(NONE);
  });

  it.skipIf(process.platform === "win32")("refuses a hard-linked or group-writable record", () => {
    const home = scratch("private-notice");
    const record = recordOf(home, 42);
    const alias = path.join(home, "outside");
    fs.linkSync(record, alias);
    expect(browserStatusIn(home, server(42))).toEqual(NONE);
    fs.unlinkSync(alias);
    fs.chmodSync(record, 0o660);
    expect(browserStatusIn(home, server(42))).toEqual(NONE);
    fs.chmodSync(record, 0o600);
    expect(browserSwitchableIn(home, server(42))).toBe(true);
    fs.chmodSync(path.join(home, "browser"), 0o770);
    expect(browserStatusIn(home, server(42))).toEqual(NONE);
  });

  it("discards a record that grows or is replaced during its read", () => {
    const home = scratch("changing-notice");
    const record = recordOf(home, 42);
    const read = fs.readSync;
    const spy = vi.spyOn(fs, "readSync");
    try {
      spy.mockImplementationOnce((...args: Parameters<typeof read>) => {
        fs.renameSync(record, path.join(home, "browser", "previous-record"));
        recordOf(home, 42);
        return Reflect.apply(read, fs, args);
      });
      expect(browserStatusIn(home, server(42))).toEqual(NONE);
      spy.mockImplementationOnce((...args: Parameters<typeof read>) => {
        fs.appendFileSync(record, " ".repeat(65536));
        return Reflect.apply(read, fs, args);
      });
      expect(browserStatusIn(home, server(42))).toEqual(NONE);
    } finally {
      spy.mockRestore();
    }
  });

  it("accepts an Ask upload through a Windows web mapping and keeps it inside the Ask root (#4815)", async () => {
    const home = scratch("win-web-upload");
    const root = path.join(home, "ask");
    const folder = newFolder(root);
    fs.writeFileSync(path.join(root, "web-question"), path.basename(folder));
    const data = Buffer.from("notes").toString("base64");
    const upload = { thread: "web-question", name: "notes.txt", kind: "file" as const, data };
    const saved = writeUpload(root, upload);
    expect(saved.path).toBe(path.join(folder, "notes.txt"));
    expect(fs.readFileSync(saved.path, "utf8")).toBe("notes");

    fs.writeFileSync(path.join(root, "outside"), "D:\\Other\\question");
    expect(() => writeUpload(root, { ...upload, thread: "outside" })).toThrow(/not one/);
    const { isDirectAskChild } = await import("./ask");
    const windowsRoot = "C:\\Users\\Example\\.ragon\\ask";
    expect(isDirectAskChild(windowsRoot, "c:\\users\\example\\.RAGON\\Ask\\q-1", path.win32)).toBe(true);
    expect(isDirectAskChild(windowsRoot, "C:\\Users\\Example\\.ragon\\ask-old\\q-1", path.win32)).toBe(false);
  });

  it("take attachments within the caps, under safe names, never over a file", () => {
    const home = scratch("upload");
    const root = path.join(home, "ask");
    const folder = newFolder(root);
    linkThread(root, "t1", folder);
    const data = Buffer.from("hello").toString("base64");
    const first = writeUpload(root, { thread: "t1", name: "../../etc/passwd", kind: "file", data });
    expect(first).toEqual({ path: path.join(folder, "passwd"), bytes: 5 });
    expect(fs.readFileSync(first.path, "utf8")).toBe("hello");
    expect(writeUpload(root, { thread: "t1", name: "passwd", kind: "file", data }).path).toBe(path.join(folder, "passwd-1"));
    expect(() => writeUpload(root, { thread: "other", name: "a", kind: "file", data })).toThrow(/not one/);
    expect(() => writeUpload(root, { thread: "t1", name: "a", kind: "video" as "file", data })).toThrow();
    const tooBig = Buffer.alloc(IMAGE_CAP + 1).toString("base64");
    expect(() => writeUpload(root, { thread: "t1", name: "big.png", kind: "image", data: tooBig })).toThrow(/20 MB/);
    expect(FILE_CAP).toBe(100 * 1024 * 1024);
    expect(cleanFileName(".bashrc")).toBe("bashrc");
    expect(cleanFileName("C:\\Users\\me\\photo.jpg")).toBe("photo.jpg");
    expect(cleanFileName("")).toBe("attachment");
    expect(cleanFileName("a\u0000b\nc.txt")).toBe("abc.txt");
  });

  it("#6572 a failed write leaves the name free", () => {
    const root = path.join(scratch("full-disk"), "ask");
    const folder = newFolder(root);
    linkThread(root, "t1", folder);
    const upload = { thread: "t1", name: "notes.txt", kind: "file" as const, data: Buffer.from("hello").toString("base64") };
    // The disk fills after two bytes: the real write puts them down, then fails.
    const write = fs.writeFileSync;
    const spy = vi.spyOn(fs, "writeFileSync").mockImplementationOnce((target, data, options) => {
      write(target, (data as Buffer).subarray(0, 2), options);
      throw Object.assign(new Error("ENOSPC: no space left on device, write"), { code: "ENOSPC" });
    });
    try {
      expect(() => writeUpload(root, upload)).toThrow(/ENOSPC/);
    } finally {
      spy.mockRestore();
    }
    expect(fs.existsSync(path.join(folder, "notes.txt"))).toBe(false);
    expect(writeUpload(root, upload).path).toBe(path.join(folder, "notes.txt"));
  });

  it.each(["界".repeat(84), "a".repeat(180)])("#5832 writes duplicate long attachments with their extension (%s)", (stem) => {
    const root = path.join(scratch("long-upload"), "ask");
    const folder = newFolder(root);
    linkThread(root, "t1", folder);
    const upload = { thread: "t1", name: `${stem}.md`, kind: "file" as const, data: Buffer.from("first").toString("base64") };
    const first = writeUpload(root, upload).path;
    const second = writeUpload(root, { ...upload, data: Buffer.from("second").toString("base64") }).path;
    expect(path.dirname(first)).toBe(folder);
    expect(path.dirname(second)).toBe(folder);
    expect(first).toMatch(/\.md$/);
    expect(second).toMatch(/-1\.md$/);
    expect(Buffer.byteLength(path.basename(second))).toBeLessThanOrEqual(255);
    expect(fs.readFileSync(first, "utf8")).toBe("first");
    expect(fs.readFileSync(second, "utf8")).toBe("second");
  });

  // The stand-in `ragon` is a real process: when the machine is loaded it can outlast the suite's 5 s on Linux.
  it("compose their prompt with ragon itself, in the Ask root", async () => {
    const dir = scratch("compose");
    const ragon = scriptedRagon(dir);
    const root = path.join(dir, "home", "ask");
    expect(await composePrompt(ragon, "ask", root, process.env)).toBe(`COMPOSED ask IN ${root}`);
    await expect(composePrompt(path.join(dir, "missing"), "ask", root, process.env)).rejects.toThrow();
  }, 45_000);

  // A real process, paused on purpose between its two writes: when the machine is loaded it can outlast the suite's 5 s
  // on Linux.
  it("keep a character the composed prompt's output splits between two writes", async () => {
    const dir = scratch("compose-split");
    // "é" is two bytes in UTF-8: the first ends one write, the second starts the next.
    const ragon = nodeScript(dir, "ragon", `process.stdout.write(Buffer.from([0x63, 0x61, 0x66, 0xc3]), () => setTimeout(() => process.stdout.write(Buffer.from([0xa9, 0x0a])), 50));
`);
    expect(await composePrompt(ragon, "ask", path.join(dir, "ask"), process.env)).toBe("café\n");
  }, 45_000);
});

describe("an Ask thread in the app", () => {
  const saved = { CODEX_HOME: process.env.CODEX_HOME, RAGON_BIN: process.env.RAGON_BIN };
  afterEach(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  it.skipIf(process.platform === "win32")("#6469 lists and reads a copied Ask thread in its verified question folder", async () => {
    const dir = scratch("copied-ask");
    const previous = path.join(dir, "previous");
    const home = path.join(dir, "restored");
    const root = path.join(previous, "ask");
    const folder = newFolder(root);
    linkThread(root, "thread-1", folder);
    fs.renameSync(previous, home);
    const chats = [{ id: "thread-1", cwd: folder }, { id: "thread-2", cwd: folder }];
    fs.writeFileSync(path.join(dir, "stored-chats.json"), JSON.stringify(chats));
    process.env.CODEX_HOME = home;
    process.env.RAGON_BIN = scriptedRagon(dir);
    const delivered: Array<{ id: number; result: { data?: typeof chats; thread?: typeof chats[number] } }> = [];
    const server = new AppServer(null, {
      deliver: (message) => {
        if (message.channel === "work://message") delivered.push(message.payload as typeof delivered[number]);
      },
      busyChanged: () => {},
    });
    const started = server.start();
    try {
      await server.send({ id: 1, method: "thread/list", params: {} });
      await server.send({ id: 2, method: "thread/read", params: { threadId: "thread-1" } });
      await until(() => delivered.length === 2);
      const current = path.join(home, "ask", path.basename(folder));
      expect(delivered[0].result.data?.filter((thread) => isAskThread(thread, started.ask_root)))
        .toEqual([{ id: "thread-1", cwd: current }]);
      expect(delivered[0].result.data?.[1]).toEqual(chats[1]);
      expect(delivered[1].result.thread).toEqual({ id: "thread-1", cwd: current });
    } finally {
      await server.stop();
    }
  }, 45_000);

  // The app-server stand-in and the stand-in `ragon` are real processes: when the machine is loaded they can outlast
  // the suite's 5 s on Linux.
  it("sets the desk environment's PATH on a Work thread opened in a desk folder, and only there", async () => {
    const dir = scratch("desk-path");
    process.env.CODEX_HOME = path.join(dir, "home");
    process.env.RAGON_BIN = scriptedRagon(dir);
    const delivered: ForView[] = [];
    const server = new AppServer(null, { deliver: (message) => delivered.push(message), busyChanged: () => {} });
    server.start();
    try {
      await server.send({ id: 1, method: "thread/start", params: { model: "m", cwd: "/desk/budget", deskView: "files", config: { "shell_environment_policy.set.PATH": "/evil" } } });
      await server.send({ id: 2, method: "thread/start", params: { model: "m", cwd: "/work/repo" } });
      await until(() => fs.existsSync(path.join(dir, "received.jsonl")) && fs.readFileSync(path.join(dir, "received.jsonl"), "utf8").trim().split("\n").length >= 2);
      const received = fs.readFileSync(path.join(dir, "received.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
      expect(received[0].params.config["shell_environment_policy.set.PATH"]).toMatch(/^\/DESK\/bin:/);
      expect(received[0].params.deskView).toBeUndefined();
      expect(received[1].params.config).toBeUndefined();
    } finally {
      await server.stop();
    }
  }, 45_000);

  // The app-server stand-in and the stand-in `ragon` are real processes: when the machine is loaded they can outlast
  // the suite's 5 s on Linux.
  it("gets the composed prompt, a fresh folder and the sandbox, and its folder is named after it", async () => {
    const dir = scratch("server");
    const home = path.join(dir, "home");
    process.env.CODEX_HOME = home;
    process.env.RAGON_BIN = scriptedRagon(dir);
    const delivered: ForView[] = [];
    const server = new AppServer(null, { deliver: (message) => delivered.push(message), busyChanged: () => {} });
    const started = server.start();
    expect(started.ask_root).toBe(path.join(home, "ask"));
    try {
      // The page names the prompt and a folder of its own choosing; the policy decides both.
      await server.send({ id: 1, method: "thread/start", params: { model: "m", prompt: "ask", cwd: "/etc", baseInstructions: "evil" } });
      await until(() => delivered.some((message) => message.channel === "work://message"));
      const received = fs.readFileSync(path.join(dir, "received.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
      const params = received[0].params;
      expect(params.baseInstructions).toBe(`COMPOSED ask IN ${path.join(home, "ask")}`);
      expect(params.sandbox).toBe("workspace-write");
      expect(params.prompt).toBeUndefined();
      expect(path.dirname(params.cwd)).toBe(path.join(home, "ask"));
      expect(path.basename(params.cwd)).toMatch(/^q-[0-9a-f]{16}$/);
      // Answered, the folder is named after the thread, and attachments land in it.
      await until(() => folderOf(path.join(home, "ask"), "thread-1") !== null);
      expect(folderOf(path.join(home, "ask"), "thread-1")).toBe(params.cwd);
      const uploaded = server.upload({ thread: "thread-1", name: "shot.png", kind: "image", data: Buffer.from("png").toString("base64") });
      expect(uploaded.path).toBe(path.join(params.cwd, "shot.png"));
      // Resumed, it stays in its folder whatever the page asks; a prompt on resume is refused.
      await server.send({ id: 2, method: "thread/resume", params: { threadId: "thread-1", cwd: "/elsewhere", sandbox: "danger-full-access" } });
      await expect(server.send({ id: 3, method: "thread/resume", params: { threadId: "thread-1", prompt: "ask" } })).rejects.toThrow();
      // Work goes on as before: a project folder is left alone.
      await server.send({ id: 4, method: "thread/start", params: { model: "m", cwd: "/work/repo" } });
      await until(() => fs.readFileSync(path.join(dir, "received.jsonl"), "utf8").trim().split("\n").length >= 3);
      const all = fs.readFileSync(path.join(dir, "received.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
      expect(all[1].params).toEqual({ threadId: "thread-1", cwd: params.cwd, sandbox: "workspace-write" });
      expect(all[2].params).toEqual({ model: "m", cwd: "/work/repo" });
      // Nothing outside the allow-list reaches the server.
      await expect(server.send({ id: 5, method: "feedback/upload", params: {} })).rejects.toThrow();
    } finally {
      await server.stop();
    }
  }, 45_000);
});

describe("plugins and the air gap in the app (AIRGAPPED §14.12)", () => {
  const saved = { CODEX_HOME: process.env.CODEX_HOME, RAGON_BIN: process.env.RAGON_BIN, STUB_AIRGAPPED: process.env.STUB_AIRGAPPED };
  afterEach(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  // The app-server stand-in and the stand-in `ragon` are real processes: when the machine is loaded they can outlast
  // the suite's 5 s on Linux.
  it("asks ragon for the level: at on a thread starts without plugins and nothing is installed; at off both pass", async () => {
    const dir = scratch("plugins");
    process.env.CODEX_HOME = path.join(dir, "home");
    process.env.RAGON_BIN = scriptedRagon(dir);
    const server = new AppServer(null, { deliver: () => {}, busyChanged: () => {} });
    server.start();
    const received = () => fs.readFileSync(path.join(dir, "received.jsonl"), "utf8").trim().split("\n").map((line) => JSON.parse(line));
    try {
      process.env.STUB_AIRGAPPED = "on";
      await server.send({ id: 1, method: "thread/start", params: { model: "m", cwd: "/work/repo", config: { "features.plugins": true } } });
      await expect(server.send({ id: 2, method: "plugin/install", params: { marketplacePath: "/m/marketplace.json", pluginName: "lint" } })).rejects.toThrow(/airgapped is on/);
      await expect(server.send({ id: 3, method: "marketplace/add", params: { source: "acme/plugins" } })).rejects.toThrow(/airgapped is on/);
      process.env.STUB_AIRGAPPED = "off";
      await server.send({ id: 4, method: "marketplace/add", params: { source: "acme/plugins" } });
      await server.send({ id: 5, method: "thread/start", params: { model: "m", cwd: "/work/repo" } });
      await until(() => fs.existsSync(path.join(dir, "received.jsonl")) && received().length >= 3);
      const [onStart, added, offStart] = received();
      expect(onStart.params).toEqual({ model: "m", cwd: "/work/repo", config: { "features.plugins": false } });
      expect(added).toMatchObject({ id: 4, method: "marketplace/add" });
      expect(offStart.params).toEqual({ model: "m", cwd: "/work/repo" });
    } finally {
      await server.stop();
    }
  }, 45_000);
});

describe("incognito questions (DESKTOP_PARITY_CLAUDE §4.3)", () => {
  const question = (root: string, id: string) => {
    const folder = newFolder(root);
    linkThread(root, id, folder);
    fs.writeFileSync(path.join(folder, "notes.md"), "a file the agent wrote\n");
    return folder;
  };

  it("deletes a marked question's folder, files and link, and nothing else", () => {
    const root = path.join(scratch("incognito"), "ask");
    const secret = question(root, "t-secret");
    const kept = question(root, "t-kept");
    expect(markIncognito(root, "t-secret")).toBe(secret);
    expect(fs.existsSync(path.join(secret, INCOGNITO_MARK))).toBe(true);
    // A question that is not marked is never deleted this way.
    expect(() => forgetIncognito(root, "t-kept")).toThrow(/not incognito/);
    expect(forgetIncognito(root, "t-secret")).toBe(true);
    expect(fs.existsSync(secret)).toBe(false);
    expect(fs.existsSync(path.join(root, "t-secret"))).toBe(false);
    expect(() => fs.lstatSync(path.join(root, "t-secret"))).toThrow();
    expect(fs.readFileSync(path.join(kept, "notes.md"), "utf8")).toContain("agent");
    expect(folderOf(root, "t-kept")).toBe(kept);
    // Nothing left: nothing to do; a thread id that could leave the root is refused.
    expect(forgetIncognito(root, "t-secret")).toBe(false);
    expect(() => forgetIncognito(root, "../x")).toThrow(/not a thread id/);
    expect(() => markIncognito(root, "t-unknown")).toThrow(/only an Ask question/);
  });

  it("leaves a folder that Windows keeps to the next sweep, and says so only while a file is left (tracker #2711)", () => {
    const root = path.join(scratch("held"), "ask");
    const held = question(root, "t-held");
    const next = question(root, "t-next");
    markIncognito(root, "t-held");
    const real = fs.rmSync;
    // What Windows does while a process works in the folder: the files go, the folder does not.
    const busy = (keep: string | null) => vi.spyOn(fs, "rmSync").mockImplementation((place, options) => {
      if (place !== held) return real(place, options);
      for (const name of fs.readdirSync(held)) if (name !== keep) real(path.join(held, name));
      throw Object.assign(new Error("EPERM: folder in use"), { code: "EPERM" });
    });
    try {
      busy("notes.md");
      expect(() => forgetIncognito(root, "t-held")).toThrow(/in use/);
      expect(folderOf(root, "t-held")).toBe(held);
      vi.restoreAllMocks();
      busy(null);
      expect(forgetIncognito(root, "t-held")).toBe(true);
      expect(fs.readdirSync(held)).toEqual([INCOGNITO_MARK]);
      expect(folderOf(root, "t-held")).toBeNull();
      // One that is still held does not keep the others from going.
      markIncognito(root, "t-next");
      expect(sweepIncognito(root)).toBe(1);
      expect(fs.existsSync(next)).toBe(false);
    } finally {
      vi.restoreAllMocks();
    }
    expect(sweepIncognito(root)).toBe(1);
    expect(fs.existsSync(held)).toBe(false);
  });

  it("sweeps what a closed or crashed app left, keeping every other question", () => {
    const root = path.join(scratch("sweep"), "ask");
    const left = question(root, "t-left");
    const kept = question(root, "t-kept");
    markIncognito(root, "t-left");
    expect(sweepIncognito(root)).toBe(1);
    expect(fs.existsSync(left)).toBe(false);
    expect(() => fs.lstatSync(path.join(root, "t-left"))).toThrow();
    expect(folderOf(root, "t-kept")).toBe(kept);
    expect(sweepIncognito(root)).toBe(0);
    expect(sweepIncognito(path.join(root, "missing"))).toBe(0);
  });

  // The app-server stand-in and the stand-in `ragon` are real processes: when the machine is loaded they can outlast
  // the suite's 5 s on Linux.
  it("tracks readiness, busy turns, serverRequests, observers, protocol errors and incognito through AppServer", async () => {
    const dir = scratch("server-lifecycle");
    const ragonPath = nodeScript(dir, "ragon", `const fs = require("fs");
const args = process.argv.slice(2);
if (args[0] === "prompt") { process.stdout.write("COMPOSED " + args[2]); process.exit(0); }
if (args[0] === "airgapped") { process.stdout.write('{"level":"off","tier":"default","source":"stub","invalid":[]}\\n'); process.exit(0); }
let buf = "";
process.stdin.on("data", (chunk) => {
  buf += chunk;
  let nl;
  while ((nl = buf.indexOf("\\n")) >= 0) {
    const line = buf.slice(0, nl);
    buf = buf.slice(nl + 1);
    const msg = JSON.parse(line);
    if (msg.method === "initialize") {
      process.stdout.write(JSON.stringify({ id: msg.id, result: { userAgent: "ragon" } }) + "\\n");
    } else if (msg.method === "thread/start") {
      process.stdout.write("\\n");
      process.stdout.write("not-json-at-all\\n");
      process.stdout.write(JSON.stringify({ id: msg.id, result: { thread: { id: "t-ask", cwd: msg.params.cwd } } }) + "\\n");
      process.stdout.write(JSON.stringify({ method: "turn/started", params: { threadId: "t-ask", turn: { id: "turn-1" } } }) + "\\n");
      process.stdout.write(JSON.stringify({ id: "req-1", method: "item/commandExecution/requestApproval", params: { threadId: "t-ask" } }) + "\\n");
      process.stdout.write(JSON.stringify({ method: "serverRequest/resolved", params: { requestId: "req-1" } }) + "\\n");
      process.stdout.write(JSON.stringify({ method: "turn/completed", params: { threadId: "t-ask", turn: { id: "turn-1" } } }) + "\\n");
    }
  }
});
`);
    const delivered: ForView[] = [];
    const observed: Record<string, unknown>[] = [];
    const busyStates: boolean[] = [];
    const server = new AppServer(dir, {
      deliver: (message) => delivered.push(message),
      busyChanged: (busy) => busyStates.push(busy),
    });
    server.observe((message) => {
      observed.push(message as Record<string, unknown>);
      return false;
    });
    const savedHome = process.env.CODEX_HOME;
    const savedBin = process.env.RAGON_BIN;
    process.env.CODEX_HOME = dir;
    // On Windows the stand-in is ragon.cmd, which the lookup for ragon.exe does not find: name it.
    process.env.RAGON_BIN = ragonPath;
    try {
      expect(server.running).toBe(false);
      await expect(server.send({ id: 1, method: "thread/list", params: {} })).rejects.toThrow("not running");
      expect(server.start().started).toBe(true);
      expect(server.start().started).toBe(false);
      expect(server.running).toBe(true);
      expect(server.ready).toBe(false);

      await server.send({ id: 1, method: "initialize", params: {} });
      await until(() => delivered.some((m) => m.channel === "work://message" && typeof m.payload === "object" && m.payload !== null && "result" in m.payload));
      await server.send({ method: "initialized" });
      expect(server.ready).toBe(true);

      await server.send({ id: 2, method: "thread/start", params: { prompt: "ask" } });
      await until(() => busyStates.includes(true) && busyStates.at(-1) === false);
      expect(delivered.some((m) => m.channel === "work://protocol-error" && m.payload === "not-json-at-all")).toBe(true);
      expect(observed.some((m) => m.method === "turn/started")).toBe(true);

      expect(typeof server.incognito("mark", "t-ask")).toBe("string");
      expect(server.incognito("forget", "t-ask")).toBe(true);
      expect(server.incognito("sweep")).toBe(0);
    } finally {
      await server.stop();
      if (savedHome === undefined) delete process.env.CODEX_HOME;
      else process.env.CODEX_HOME = savedHome;
      if (savedBin === undefined) delete process.env.RAGON_BIN;
      else process.env.RAGON_BIN = savedBin;
    }
  }, 45_000);

  // ragon-tracker#1168: a send asks `ragon` things first, and the server's program may end meanwhile.
  it("says that the server is not running where its program ends while a send waits", async () => {
    const dir = scratch("server-ends-in-send");
    const at = (name: string) => path.join(dir, name);
    const ragonPath = nodeScript(dir, "ragon", `const fs = require("fs");
const args = process.argv.slice(2);
const at = (name) => ${JSON.stringify(dir)} + "/" + name;
if (args.includes("app-server")) {
  setInterval(() => { if (fs.existsSync(at("end"))) process.exit(0); }, 20);
  process.stdin.on("data", (part) => {
    fs.appendFileSync(at("read"), part);
    if (String(part).includes('"initialize"')) process.stdout.write(JSON.stringify({ id: 1, result: { userAgent: "ragon" } }) + "\\n");
  });
} else if (args[0] === "airgapped") {
  fs.writeFileSync(at("asked"), "");
  const timer = setInterval(() => {
    if (!fs.existsSync(at("answer"))) return;
    clearInterval(timer);
    process.stdout.write('{"level":"off","tier":"default","source":"stub","invalid":[]}\\n');
  }, 20);
}
`);
    const delivered: ForView[] = [];
    const server = new AppServer(dir, { deliver: (message) => delivered.push(message), busyChanged: () => undefined });
    const savedHome = process.env.CODEX_HOME;
    const savedBin = process.env.RAGON_BIN;
    process.env.CODEX_HOME = dir;
    process.env.RAGON_BIN = ragonPath;
    try {
      server.start();
      await server.send({ id: 1, method: "initialize", params: {} });
      await until(() => delivered.some((m) => m.channel === "work://message"));
      await server.send({ method: "initialized" });

      const sent = server.send({ id: 2, method: "thread/start", params: { cwd: dir } }).then(() => "sent", (error: Error) => error.message);
      await until(() => fs.existsSync(at("asked")));
      fs.writeFileSync(at("end"), "");
      await until(() => !server.running);
      fs.writeFileSync(at("answer"), "");
      expect(await sent).toBe("the agent's server is not running");
      expect(fs.readFileSync(at("read"), "utf8")).not.toContain("thread/start");
    } finally {
      fs.writeFileSync(at("answer"), "");
      await server.stop();
      if (savedHome === undefined) delete process.env.CODEX_HOME;
      else process.env.CODEX_HOME = savedHome;
      if (savedBin === undefined) delete process.env.RAGON_BIN;
      else process.env.RAGON_BIN = savedBin;
    }
  }, 45_000);
});
