import { spawn } from "node:child_process";
import { socketExists } from "../test/support/socket-exists";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { IdeContext } from "./context";
import {
  ContextSocket,
  FrameDecoder,
  MAX_FRAME_BYTES,
  encodeFrame,
  handleMessage,
  listenPathFor,
  startContextSocket,
  unsafeDirectoryReason,
  workspaceRootAllowed,
} from "./ipc";

/** True when the socket is there: the file on Unix, the named pipe it maps to on Windows. */
const pipeOrFileExists = socketExists;
const pos = (line: number, character: number) => ({ line, character });
const context: IdeContext = {
  activeFile: {
    descriptor: { label: "a.ts", path: "/w/a.ts" },
    selection: { start: pos(1, 0), end: pos(1, 3) },
    activeSelectionContent: "abc",
    selections: [],
  },
  openTabs: [{ label: "a.ts", path: "/w/a.ts" }],
  diagnostics: [],
};
const request = (method: string, requestId = "r1") => ({
  type: "request", requestId, sourceClientId: "codex-tui", version: 0, method, params: { workspaceRoot: "/w" },
});

describe("frames", () => {
  it("round-trips and reassembles split chunks", () => {
    const frame = encodeFrame({ a: "é" });
    expect(frame.readUInt32LE(0)).toBe(frame.length - 4);
    const decoder = new FrameDecoder();
    expect(decoder.push(frame.subarray(0, 3))).toEqual([]);
    expect(decoder.push(frame.subarray(3, 9))).toEqual([]);
    expect(decoder.push(Buffer.concat([frame.subarray(9), encodeFrame(2)]))).toEqual([{ a: "é" }, 2]);
  });
  it("rejects an absurd length", () => {
    const bad = Buffer.alloc(4);
    bad.writeUInt32LE(0xffffffff, 0);
    expect(() => new FrameDecoder().push(bad)).toThrow();
  });
});

describe("handleMessage", () => {
  it("answers ide-context with the wire context", () => {
    const seen: (string | undefined)[] = [];
    const response = handleMessage(request("ide-context"), (root) => (seen.push(root), context));
    expect(seen).toEqual(["/w"]);
    expect(response).toMatchObject({ type: "response", requestId: "r1", resultType: "success" });
    const ide = (response as { result: { ideContext: { activeFile: { path: string }; openTabs: unknown[] } } }).result.ideContext;
    expect(ide.activeFile.path).toBe("/w/a.ts");
    expect(ide.openTabs).toHaveLength(1);
  });
  it("answers any other method with no-handler-for-request", () => {
    expect(handleMessage(request("thread-follower-start-turn", "r2"), () => context)).toEqual({
      type: "response", requestId: "r2", resultType: "error", error: "no-handler-for-request",
    });
  });
  it("ignores non-requests", () => {
    expect(handleMessage({ type: "response", requestId: "x" }, () => context)).toBeNull();
    expect(handleMessage(null, () => context)).toBeNull();
  });
});

describe("directory check", () => {
  it("refuses a foreign owner and a group- or world-writable directory", () => {
    expect(unsafeDirectoryReason({ uid: 1000, mode: 0o40700, isDirectory: true }, 1000)).toBeNull();
    expect(unsafeDirectoryReason({ uid: 0, mode: 0o40700, isDirectory: true }, 1000)).toMatch(/another user/);
    expect(unsafeDirectoryReason({ uid: 1000, mode: 0o40775, isDirectory: true }, 1000)).toMatch(/writable/);
    expect(unsafeDirectoryReason({ uid: 1000, mode: 0o40707, isDirectory: true }, 1000)).toMatch(/writable/);
  });
});

describe("socket", () => {
  const dirs: string[] = [];
  let socket: ContextSocket | null = null;
  afterEach(() => {
    socket?.dispose();
    socket = null;
    for (const d of dirs.splice(0)) fs.rmSync(d, { recursive: true, force: true });
  });
  const tmp = () => {
    const d = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ipc-"));
    dirs.push(d);
    return d;
  };

  it("serves a request over a real socket", async () => {
    const file = path.join(tmp(), "ipc", "ipc.sock");
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const reply = await new Promise<unknown>((resolve, reject) => {
      const client = net.createConnection(listenPathFor(file));
      const decoder = new FrameDecoder();
      client.on("data", (c) => {
        const [first] = decoder.push(c);
        if (first) { client.end(); resolve(first); }
      });
      client.on("error", reject);
      client.write(encodeFrame(request("ide-context")));
    });
    expect(reply).toMatchObject({ resultType: "success", requestId: "r1" });
  });

  const ask = (file: string, chunks: Buffer[]) =>
    new Promise<unknown>((resolve, reject) => {
      const client = net.createConnection(listenPathFor(file));
      const decoder = new FrameDecoder();
      client.on("data", (c) => {
        const [first] = decoder.push(c);
        if (first) { client.end(); resolve(first); }
      });
      client.on("error", reject);
      client.on("connect", async () => {
        for (const c of chunks) { client.write(c); await new Promise((r) => setTimeout(r, 20)); }
      });
    });

  it("answers a frame split across several writes", async () => {
    const file = path.join(tmp(), "ipc", "ipc.sock");
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const frame = encodeFrame(request("ide-context"));
    const reply = await ask(file, [frame.subarray(0, 2), frame.subarray(2, 10), frame.subarray(10)]);
    expect(reply).toMatchObject({ resultType: "success", requestId: "r1" });
  });

  it("drops a connection that announces an oversized frame", async () => {
    const file = path.join(tmp(), "ipc", "ipc.sock");
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const bad = Buffer.alloc(4);
    bad.writeUInt32LE(MAX_FRAME_BYTES + 1, 0);
    await new Promise<void>((resolve, reject) => {
      const client = net.createConnection(listenPathFor(file), () => client.write(bad));
      client.on("close", () => resolve());
      client.on("error", () => resolve());
      setTimeout(() => reject(new Error("not dropped")), 2000);
    });
  });

  it("does not take over a live socket, and the first keeps serving", async () => {
    const file = path.join(tmp(), "ipc", "ipc.sock");
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const second = new ContextSocket(file, () => context);
    await expect(second.start()).rejects.toThrow(/already served/);
    second.dispose();
    expect(await ask(file, [encodeFrame(request("ide-context"))])).toMatchObject({ resultType: "success" });
  });

  it.skipIf(process.platform === "win32")("replaces a stale socket file left by a dead process", async () => {
    const file = path.join(tmp(), "ipc", "ipc.sock");
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    // A socket file nobody listens on, as a killed editor leaves it: bind in a child that is killed.
    const child = spawn(process.execPath, ["-e", `require("net").createServer().listen(${JSON.stringify(file)}, () => process.kill(process.pid, "SIGKILL"))`]);
    await new Promise((r) => child.on("exit", r));
    expect(pipeOrFileExists(file)).toBe(true);
    socket = new ContextSocket(file, () => context);
    await socket.start();
    expect(await ask(file, [encodeFrame(request("ide-context"))])).toMatchObject({ resultType: "success" });
  });

  it.skipIf(process.platform === "win32")("dispose leaves a socket another instance re-created at the path", async () => {
    const file = path.join(tmp(), "ipc", "ipc.sock");
    const older = new ContextSocket(file, () => context);
    await older.start();
    fs.rmSync(file); // the newer window takes the path over after the older one's file went
    socket = new ContextSocket(file, () => context);
    await socket.start();
    older.dispose();
    expect(pipeOrFileExists(file)).toBe(true);
    expect(await ask(file, [encodeFrame(request("ide-context"))])).toMatchObject({ resultType: "success" });
  });

  it.skipIf(process.platform === "win32")("refuses to listen in a directory owned by another user", () => {
    const stat = fs.statSync(os.tmpdir());
    const uid = typeof process.getuid === "function" ? process.getuid() : stat.uid;
    expect(unsafeDirectoryReason({ uid: uid + 1, mode: 0o700, isDirectory: true }, uid)).toMatch(/another user/);
  });

  it.skipIf(process.platform === "win32")("refuses to listen in a directory others can write to", async () => {
    const base = tmp();
    const dir = path.join(base, "ipc");
    fs.mkdirSync(dir);
    fs.chmodSync(dir, 0o777);
    await expect(new ContextSocket(path.join(dir, "ipc.sock"), () => context).start()).rejects.toThrow(/writable/);
  });
});

describe("workspace root check (I6-f3)", () => {
  const noHandler = { type: "response", requestId: "r1", resultType: "error", error: "no-handler-for-request" };
  it("serves a request naming one of the window's roots", () => {
    expect(handleMessage(request("ide-context"), () => context, ["/x", "/w/"])).toMatchObject({ resultType: "success" });
  });
  it("refuses a foreign root without calling the provider", () => {
    let called = false;
    const response = handleMessage(request("ide-context"), () => ((called = true), context), ["/other"]);
    expect(response).toEqual(noHandler);
    expect(called).toBe(false);
  });
  it("refuses a parent or sibling of a root and a non-string root", () => {
    expect(workspaceRootAllowed("/w/..", ["/w"])).toBe(false);
    expect(workspaceRootAllowed("/w2", ["/w"])).toBe(false);
    expect(workspaceRootAllowed(42, ["/w"])).toBe(false);
    expect(workspaceRootAllowed("", [""])).toBe(false);
    const bad = { ...request("ide-context"), params: { workspaceRoot: 7 } };
    expect(handleMessage(bad, () => context, ["/w"])).toEqual(noHandler);
  });
  it("refuses a missing, empty or non-string root when roots are configured (probe F)", () => {
    let called = false;
    const provider = () => ((called = true), context);
    for (const params of [undefined, {}, { workspaceRoot: "" }, { workspaceRoot: null }, { workspaceRoot: ["/w"] }]) {
      const msg = { ...request("ide-context"), params };
      expect(handleMessage(msg, provider, ["/w"])).toEqual(noHandler);
    }
    expect(called).toBe(false);
  });
  it("refuses everything when no folder is open", () => {
    expect(handleMessage(request("ide-context"), () => context, [])).toEqual(noHandler);
  });
});

describe("connection limits (I6-f2) and the editor lifecycle (I6-f1)", () => {
  const dirs: string[] = [];
  const sockets: ContextSocket[] = [];
  afterEach(() => {
    for (const s of sockets.splice(0)) s.dispose();
    for (const d of dirs.splice(0)) fs.rmSync(d, { recursive: true, force: true });
  });
  const tmpSock = () => {
    const d = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ipc-"));
    dirs.push(d);
    return path.join(d, "ipc", "ipc.sock");
  };
  const closed = (c: net.Socket, ms = 2000) =>
    new Promise<void>((resolve, reject) => {
      c.on("close", () => resolve());
      c.on("error", () => undefined);
      setTimeout(() => reject(new Error("still open")), ms);
    });
  const connected = (file: string) =>
    new Promise<net.Socket>((resolve, reject) => {
      const c = net.createConnection(listenPathFor(file));
      c.once("connect", () => resolve(c));
      c.once("error", reject);
    });

  it("drops a peer that stays idle", async () => {
    const file = tmpSock();
    const s = new ContextSocket(file, () => context, { idleTimeoutMs: 100 });
    sockets.push(s);
    await s.start();
    await closed(await connected(file));
  });

  it("serves at most maxConnections peers at once and recovers when one leaves", async () => {
    const file = tmpSock();
    const s = new ContextSocket(file, () => context, { maxConnections: 2 });
    sockets.push(s);
    await s.start();
    const a = await connected(file);
    const b = await connected(file);
    const third = net.createConnection(listenPathFor(file));
    third.on("error", () => undefined);
    await closed(third); // refused by the listener, never served
    a.destroy();
    await new Promise((r) => setTimeout(r, 50));
    const again = await connected(file);
    const reply = new Promise<unknown>((resolve) => {
      const d = new FrameDecoder();
      again.on("data", (c) => resolve(d.push(c)[0]));
    });
    again.write(encodeFrame(request("ide-context")));
    expect(await reply).toMatchObject({ resultType: "success" });
    b.destroy();
    again.destroy();
  });

  it("caps the selection on the wire and drops a peer that floods without reading (probe C)", async () => {
    const huge: IdeContext = { ...context, activeFile: { ...context.activeFile!, activeSelectionContent: "x".repeat(300_000) } };
    const wire = handleMessage(request("ide-context"), () => huge) as { result: { ideContext: { activeFile: { activeSelectionContent: string } } } };
    expect(wire.result.ideContext.activeFile.activeSelectionContent.length).toBeLessThanOrEqual(40_000);
    const file = tmpSock();
    const s = new ContextSocket(file, () => huge, { idleTimeoutMs: 300 });
    sockets.push(s);
    await s.start();
    const c = await connected(file);
    const gone = closed(c, 5000); // registered up front: the server's cut-off may land while we are still writing
    c.pause(); // never reads
    const burst = Buffer.concat(Array.from({ length: 400 }, (_, i) => encodeFrame(request("ide-context", `r${i}`))));
    for (let i = 0; i < 10 && !c.destroyed; i++) { c.write(burst); await new Promise((r) => setTimeout(r, 20)); }
    let received = 0;
    c.on("data", (d) => { received += d.length; });
    c.resume();
    await gone; // the stalled peer was dropped, by its idle timer or by the outbound cap
    expect(received).toBeLessThan(4 * 1024 * 1024); // 4000 answers would be 160 MB
  });

  it.skipIf(process.platform === "win32")("two windows starting at once over a stale socket leave exactly one live listener (probe A)", async () => {
    const file = tmpSock();
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    const child = spawn(process.execPath, ["-e", `require("net").createServer().listen(${JSON.stringify(file)}, () => process.kill(process.pid, "SIGKILL"))`]);
    await new Promise((r) => child.on("exit", r));
    const a = new ContextSocket(file, () => context);
    const b = new ContextSocket(file, () => context);
    sockets.push(a, b);
    const results = await Promise.allSettled([a.start(), b.start()]);
    expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
    expect(results.filter((r) => r.status === "rejected")).toHaveLength(1);
    expect(fs.existsSync(`${file}.lock`)).toBe(false);
    expect(await askOnce(file, request("ide-context"))).toMatchObject({ resultType: "success" });
    const loser = results[0].status === "rejected" ? a : b;
    loser.dispose();
    expect(pipeOrFileExists(file)).toBe(true);
    expect(await askOnce(file, request("ide-context"))).toMatchObject({ resultType: "success" });
  });

  it.skipIf(process.platform === "win32")("removes a lockfile whose pid is dead and tightens a readable directory to 0700", async () => {
    const file = tmpSock();
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.chmodSync(path.dirname(file), 0o750);
    fs.writeFileSync(`${file}.lock`, "2147483646", { mode: 0o600 });
    const s = new ContextSocket(file, () => context);
    sockets.push(s);
    await s.start();
    expect(fs.statSync(path.dirname(file)).mode & 0o077).toBe(0);
    expect(fs.existsSync(`${file}.lock`)).toBe(false);
  });

  it("startContextSocket does nothing without a workspace folder", () => {
    const subscriptions: { dispose(): unknown }[] = [];
    const api = { window: { tabGroups: { all: [] } }, languages: { getDiagnostics: () => [] } };
    expect(startContextSocket({ subscriptions }, api)).toBeNull();
    expect(startContextSocket({ subscriptions }, { ...api, workspace: { asRelativePath: (u: { fsPath: string }) => u.fsPath, workspaceFolders: [] } })).toBeNull();
    expect(subscriptions).toHaveLength(0);
  });

  it("startContextSocket serves the open folder, refuses a foreign one, and disposes with the context", async () => {
    const file = tmpSock();
    const subscriptions: { dispose(): unknown }[] = [];
    const api = {
      window: { tabGroups: { all: [] } },
      languages: { getDiagnostics: () => [] },
      workspace: { asRelativePath: (u: { fsPath: string }) => u.fsPath, workspaceFolders: [{ uri: { fsPath: "/w" } }] },
    };
    const s = startContextSocket({ subscriptions }, api, { socketPath: file })!;
    expect(subscriptions).toHaveLength(1);
    for (let i = 0; i < 50 && !pipeOrFileExists(file); i++) await new Promise((r) => setTimeout(r, 20));
    expect(await askOnce(file, request("ide-context"))).toMatchObject({ resultType: "success" });
    const foreign = { ...request("ide-context", "r9"), params: { workspaceRoot: "/elsewhere" } };
    expect(await askOnce(file, foreign)).toMatchObject({ resultType: "error", error: "no-handler-for-request" });
    subscriptions[0].dispose();
    await new Promise((r) => setTimeout(r, 50));
    expect(pipeOrFileExists(file)).toBe(false);
    void s;
  });

  it("disposing before the listener is up leaves no socket behind", async () => {
    const file = tmpSock();
    const s = new ContextSocket(file, () => context);
    const started = s.start();
    s.dispose();
    await started;
    expect(pipeOrFileExists(file)).toBe(false);
  });
});

function askOnce(file: string, message: unknown): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const client = net.createConnection(listenPathFor(file));
    const decoder = new FrameDecoder();
    client.on("data", (c) => {
      const [first] = decoder.push(c);
      if (first) { client.end(); resolve(first); }
    });
    client.on("error", reject);
    client.write(encodeFrame(message));
  });
}
