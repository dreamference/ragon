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
  DARWIN_SUN_PATH_MAX,
  FrameDecoder,
  LINUX_SUN_PATH_MAX,
  defaultSocketPath,
  WINDOWS_PIPE_PATH,
  isPipePath,
  MAX_CONNECTIONS,
  MAX_FRAME_BYTES,
  MAX_OUTBOUND_BYTES,
  encodeFrame,
  handleMessage,
  startContextSocket,
  unsafeDirectoryReason,
  workspaceRootAllowed,
} from "./ipc";

let pipes = 0;
/** Where a test's context socket is, as in the product: a file below `dir`, on Windows a pipe of its own name. */
const endpoint = (dir: string) =>
  process.platform === "win32" ? `\\\\.\\pipe\\ragon-ipc-${process.pid}-${pipes++}` : path.join(dir, "ipc", "ipc.sock");
/** A pipe is no file: it has no mode and no lockfile, and it goes with its process. */
const itOnUnix = it.skipIf(process.platform === "win32");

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
    const file = endpoint(tmp());
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const reply = await new Promise<unknown>((resolve, reject) => {
      const client = net.createConnection(file);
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
      const client = net.createConnection(file);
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
    const file = endpoint(tmp());
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const frame = encodeFrame(request("ide-context"));
    const reply = await ask(file, [frame.subarray(0, 2), frame.subarray(2, 10), frame.subarray(10)]);
    expect(reply).toMatchObject({ resultType: "success", requestId: "r1" });
  });

  it("drops a connection that announces an oversized frame", async () => {
    const file = endpoint(tmp());
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const bad = Buffer.alloc(4);
    bad.writeUInt32LE(MAX_FRAME_BYTES + 1, 0);
    await new Promise<void>((resolve, reject) => {
      const client = net.createConnection(file, () => client.write(bad));
      client.on("close", () => resolve());
      client.on("error", () => resolve());
      setTimeout(() => reject(new Error("not dropped")), 2000);
    });
  });

  it("does not take over a live socket, and the first keeps serving", async () => {
    const file = endpoint(tmp());
    socket = new ContextSocket(file, () => context);
    await socket.start();
    const second = new ContextSocket(file, () => context);
    await expect(second.start()).rejects.toThrow(process.platform === "win32" ? /EADDRINUSE/ : /already served/);
    second.dispose();
    expect(await ask(file, [encodeFrame(request("ide-context"))])).toMatchObject({ resultType: "success" });
  });

  itOnUnix("replaces a stale socket file left by a dead process", async () => {
    const file = endpoint(tmp());
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    // A socket file nobody listens on, as a killed editor leaves it: bind in a child that is killed.
    const child = spawn(process.execPath, ["-e", `require("net").createServer().listen(${JSON.stringify(file)}, () => process.kill(process.pid, "SIGKILL"))`]);
    await new Promise((r) => child.on("exit", r));
    expect(socketExists(file)).toBe(true);
    socket = new ContextSocket(file, () => context);
    await socket.start();
    expect(await ask(file, [encodeFrame(request("ide-context"))])).toMatchObject({ resultType: "success" });
  });

  itOnUnix("dispose leaves a socket another instance re-created at the path", async () => {
    const file = endpoint(tmp());
    const older = new ContextSocket(file, () => context);
    await older.start();
    fs.rmSync(file); // the newer window takes the path over after the older one's file went
    socket = new ContextSocket(file, () => context);
    await socket.start();
    older.dispose();
    expect(socketExists(file)).toBe(true);
    expect(await ask(file, [encodeFrame(request("ide-context"))])).toMatchObject({ resultType: "success" });
  });

  it("refuses to listen in a directory owned by another user", () => {
    const stat = fs.statSync(os.tmpdir());
    const uid = typeof process.getuid === "function" ? process.getuid() : stat.uid;
    expect(unsafeDirectoryReason({ uid: uid + 1, mode: 0o700, isDirectory: true }, uid)).toMatch(/another user/);
  });

  it("refuses to listen in a directory others can write to", async () => {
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
    expect(workspaceRootAllowed("/w", ["/w", "/w"])).toBe(false);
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
    return endpoint(d);
  };
  const closed = (c: net.Socket, ms = 2000) =>
    new Promise<void>((resolve, reject) => {
      c.on("close", () => resolve());
      c.on("error", () => undefined);
      setTimeout(() => reject(new Error("still open")), ms);
    });
  const connected = (file: string) =>
    new Promise<net.Socket>((resolve, reject) => {
      const c = net.createConnection(file);
      c.once("connect", () => resolve(c));
      c.once("error", reject);
    });

  it("writes no bytes for a reply larger than the outbound budget", async () => {
    const file = tmpSock();
    const s = new ContextSocket(file, () => context, { idleTimeoutMs: 200 });
    sockets.push(s);
    await s.start();
    const peer = await connected(file);
    let bytes = 0;
    peer.on("data", data => { bytes += data.length; });
    const done = closed(peer);
    peer.write(encodeFrame(request("ide-context", "x".repeat(MAX_OUTBOUND_BYTES))));
    await done;
    expect(bytes).toBe(0);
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
    const third = net.createConnection(file);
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

  itOnUnix("two windows starting at once over a stale socket leave exactly one live listener (probe A)", async () => {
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
    expect(socketExists(file)).toBe(true);
    expect(await askOnce(file, request("ide-context"))).toMatchObject({ resultType: "success" });
  });

  itOnUnix("removes a lockfile whose pid is dead and tightens a readable directory to 0700", async () => {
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
    expect(startContextSocket({ subscriptions }, { ...api, workspace: { asRelativePath: (u: { fsPath: string }) => u.fsPath, getWorkspaceFolder: () => undefined, workspaceFolders: [] } })).toBeNull();
    expect(subscriptions).toHaveLength(0);
  });

  it("startContextSocket serves the open folder, refuses a foreign one, and disposes with the context", async () => {
    const file = tmpSock();
    const subscriptions: { dispose(): unknown }[] = [];
    const api = {
      window: { tabGroups: { all: [] } },
      languages: { getDiagnostics: () => [] },
      workspace: { asRelativePath: (u: { fsPath: string }) => u.fsPath, getWorkspaceFolder: () => undefined, workspaceFolders: [{ uri: { fsPath: "/w", toString: () => "file:///w" } }] },
    };
    const s = startContextSocket({ subscriptions }, api, { socketPath: file })!;
    expect(subscriptions).toHaveLength(1);
    for (let i = 0; i < 50 && !socketExists(file); i++) await new Promise((r) => setTimeout(r, 20));
    expect(await askOnce(file, request("ide-context"))).toMatchObject({ resultType: "success" });
    const foreign = { ...request("ide-context", "r9"), params: { workspaceRoot: "/elsewhere" } };
    expect(await askOnce(file, foreign)).toMatchObject({ resultType: "error", error: "no-handler-for-request" });
    subscriptions[0].dispose();
    await new Promise((r) => setTimeout(r, 50));
    expect(socketExists(file)).toBe(false);
    void s;
  });

  it("disposing before the listener is up leaves no socket behind", async () => {
    const file = tmpSock();
    const s = new ContextSocket(file, () => context);
    const started = s.start();
    s.dispose();
    await started;
    expect(socketExists(file)).toBe(false);
  });
});

function askOnce(file: string, message: unknown): Promise<unknown> {
  return new Promise((resolve, reject) => {
    const client = net.createConnection(file);
    const decoder = new FrameDecoder();
    client.on("data", (c) => {
      const [first] = decoder.push(c);
      if (first) { client.end(); resolve(first); }
    });
    client.on("error", reject);
    client.write(encodeFrame(message));
  });
}

describe("red-team pass 2 fixes (D6, D7, D8)", () => {
  const dirs: string[] = [];
  const socks: ContextSocket[] = [];
  const tmp = () => {
    const d = fs.mkdtempSync(path.join(os.tmpdir(), "x-ide-"));
    dirs.push(d);
    return d;
  };
  afterEach(async () => {
    for (const s of socks.splice(0)) await s.dispose();
    for (const d of dirs.splice(0)) fs.rmSync(d, { recursive: true, force: true });
  });
  const connect = (sp: string) =>
    new Promise<net.Socket>((res, rej) => {
      const c = net.createConnection(sp);
      c.once("connect", () => res(c));
      c.once("error", rej);
    });
  const req = (root: unknown, id = "r") => ({
    type: "request", requestId: id, sourceClientId: "c", version: 0, method: "ide-context", params: { workspaceRoot: root },
  });
  async function serve(opts: ConstructorParameters<typeof ContextSocket>[2] = {}) {
    const sp = endpoint(tmp());
    const s = new ContextSocket(sp, () => context, opts);
    socks.push(s);
    await s.start();
    return sp;
  }

  it("D6: a 200 KB frame dribbled byte by byte decodes in linear time", () => {
    const body = Buffer.from(JSON.stringify({ pad: "a".repeat(200_000) }));
    const frame = Buffer.alloc(4 + body.length);
    frame.writeUInt32LE(body.length, 0);
    body.copy(frame, 4);
    const decoder = new FrameDecoder();
    const t0 = process.hrtime.bigint();
    let out: unknown[] = [];
    for (let i = 0; i < frame.length; i++) out = out.concat(decoder.push(frame.subarray(i, i + 1)));
    const ms = Number(process.hrtime.bigint() - t0) / 1e6;
    expect(out).toHaveLength(1);
    expect(ms).toBeLessThan(500);
  });

  it("D6: frames split anywhere, glued together and with a split header still decode in order", () => {
    const a = encodeFrame({ n: 1 });
    const b = encodeFrame({ n: 2 });
    const all = Buffer.concat([a, b, encodeFrame({ n: 3 })]);
    for (const cut of [1, 2, 3, 4, 5, a.length, a.length + 2, all.length - 1]) {
      const d = new FrameDecoder();
      expect([...d.push(all.subarray(0, cut)), ...d.push(all.subarray(cut))]).toEqual([{ n: 1 }, { n: 2 }, { n: 3 }]);
      expect(d.pending).toBe(0);
    }
    const oversize = Buffer.alloc(4);
    oversize.writeUInt32LE(MAX_FRAME_BYTES + 1, 0);
    const d = new FrameDecoder();
    expect(d.push(oversize.subarray(0, 2))).toEqual([]);
    expect(() => d.push(oversize.subarray(2))).toThrow();
  });

  it("D7: slow-drip peers do not keep every slot; a real client is answered", async () => {
    const sp = await serve({ idleTimeoutMs: 300, frameDeadlineMs: 400 });
    const hogs: net.Socket[] = [];
    for (let i = 0; i < MAX_CONNECTIONS; i++) {
      const h = await connect(sp);
      h.on("error", () => undefined);
      const header = Buffer.alloc(4);
      header.writeUInt32LE(100_000, 0);
      h.write(header);
      hogs.push(h);
    }
    const timers = hogs.map((h) => setInterval(() => { if (!h.destroyed) h.write(Buffer.from([0x20])); }, 100));
    await new Promise((r) => setTimeout(r, 1500));
    expect(hogs.filter((h) => !h.destroyed).length).toBe(0);
    const c = await connect(sp);
    c.on("error", () => undefined);
    const answered = await new Promise<boolean>((res) => {
      const t = setTimeout(() => res(false), 800);
      c.once("data", () => { clearTimeout(t); res(true); });
      c.write(encodeFrame(req("/w", "real")));
    });
    timers.forEach(clearInterval);
    c.destroy();
    expect(answered).toBe(true);
  });

  it("D7: a peer that completes each frame inside the deadline is not cut off", async () => {
    const sp = await serve({ idleTimeoutMs: 2000, frameDeadlineMs: 300 });
    const c = await connect(sp);
    let answers = 0;
    c.on("data", () => { answers++; });
    for (let i = 0; i < 3; i++) {
      const f = encodeFrame(req("/w", "r" + i));
      c.write(f.subarray(0, 5));
      await new Promise((r) => setTimeout(r, 100));
      c.write(f.subarray(5));
      await new Promise((r) => setTimeout(r, 400)); // longer than one deadline: each frame has its own clock
    }
    expect(answers).toBeGreaterThan(0);
    expect(c.destroyed).toBe(false);
    c.destroy();
  });

  it("D8: in a multi-root window a request for root A is answered with root A's files only", async () => {
    const sp = endpoint(tmp());
    const uri = (p: string) => ({ fsPath: p, toString: () => `file://${p}` });
    const sel = { start: pos(0, 0), end: pos(0, 1) };
    const editorB = { document: { uri: uri("/w/b/secret.ts"), getText: () => "s" }, selection: sel, selections: [sel] };
    const api = {
      window: {
        activeTextEditor: editorB,
        tabGroups: { all: [{ tabs: [{ label: "secret.ts", input: { uri: uri("/w/b/secret.ts") } }, { label: "a.ts", input: { uri: uri("/w/a/a.ts") } }] }] },
      },
      languages: { getDiagnostics: () => [] },
      workspace: { asRelativePath: (u: { fsPath: string }) => u.fsPath, getWorkspaceFolder: (u: { fsPath: string }) => ({ uri: uri(u.fsPath.startsWith("/w/a/") ? "/w/a" : "/w/b") }), workspaceFolders: [{ uri: uri("/w/a") }, { uri: uri("/w/b") }] },
    };
    const subscriptions: { dispose(): unknown }[] = [];
    startContextSocket({ subscriptions }, api, { socketPath: sp });
    for (let i = 0; i < 50 && !socketExists(sp); i++) await new Promise((r) => setTimeout(r, 20));
    const ask = async (root: string) => {
      const c = await connect(sp);
      const reply = await new Promise<any>((res) => {
        const d = new FrameDecoder();
        c.on("data", (b) => { const m = d.push(b); if (m.length) res(m[0]); });
        c.write(encodeFrame(req(root)));
      });
      c.destroy();
      return reply;
    };
    const a = await ask("/w/a");
    expect(a.result.ideContext.activeFile).toBeNull();
    expect(a.result.ideContext.openTabs).toEqual([{ label: "a.ts", path: "/w/a/a.ts" }]);
    const b = await ask("/w/b");
    expect(b.result.ideContext.activeFile.path).toBe("/w/b/secret.ts");
    expect(b.result.ideContext.openTabs.map((t: { path: string }) => t.path)).toEqual(["/w/b/secret.ts"]);
    subscriptions[0].dispose();
  });

  it("reconciles symlinked and case-variant workspace roots and bounds Unix socket paths under SUN_LEN", async () => {
    const base = tmp();
    const realWs = path.join(base, "CaseRoot");
    const linkWs = path.join(base, "alias-root");
    fs.mkdirSync(realWs);
    fs.symlinkSync(realWs, linkWs, "junction");
    const canonicalWs = (fs.realpathSync.native ?? fs.realpathSync)(realWs);

    expect(workspaceRootAllowed(canonicalWs, [linkWs])).toBe(true);
    expect(workspaceRootAllowed(linkWs, [canonicalWs])).toBe(true);
    expect(workspaceRootAllowed(canonicalWs, [linkWs, canonicalWs])).toBe(false);
    const lowerWs = path.join(base, "caseroot");
    if (fs.existsSync(lowerWs)) {
      expect(workspaceRootAllowed(lowerWs, [canonicalWs])).toBe(true);
    }

    const macTmp = "/var/folders/ab/0123456789abcdef0123456789abcd/T";
    const expandedOnlyHome = `${macTmp}/long-codex-home-exceeding-darwin-sun-len`;
    // Too long as written: path.win32 adds no /private to it, so this holds on Windows too.
    const longDarwinHome = `${expandedOnlyHome}/extra`;
    for (const join of [path.posix.join, path.win32.join]) {
      expect(Buffer.byteLength(join(longDarwinHome, "ipc", "ipc.sock"))).toBeGreaterThan(DARWIN_SUN_PATH_MAX);
    }
    const darwinSock = defaultSocketPath(longDarwinHome, "darwin", macTmp);
    expect(darwinSock.split(path.sep).join("/")).toContain("/codex-ipc/ipc");
    expect(Buffer.byteLength(darwinSock)).toBeLessThanOrEqual(DARWIN_SUN_PATH_MAX);

    const longLinuxHome = `/${"a".repeat(100)}`;
    const linuxSock = defaultSocketPath(longLinuxHome, "linux", "/tmp");
    expect(Buffer.byteLength(linuxSock)).toBeLessThanOrEqual(LINUX_SUN_PATH_MAX);

    if (process.platform !== "win32") {
      // Short enough as written, too long once macOS expands /var to /private/var.
      const written = path.join(expandedOnlyHome, "ipc", "ipc.sock");
      expect(Buffer.byteLength(written)).toBeLessThanOrEqual(DARWIN_SUN_PATH_MAX);
      expect(Buffer.byteLength(`/private${written}`)).toBeGreaterThan(DARWIN_SUN_PATH_MAX);
      expect(defaultSocketPath(expandedOnlyHome, "darwin", macTmp)).toContain("/codex-ipc/ipc");

      const overLimit = path.join(base, "s".repeat(120), "ipc.sock");
      const bad = new ContextSocket(overLimit, () => context);
      socks.push(bad);
      await expect(bad.start()).rejects.toThrow(/Unix socket path exceeds/);
    }
  });
});

describe("Windows pipe exposure (pinned safety properties)", () => {
  // The Windows endpoint is a fixed name the terminal also uses, created by Node with libuv's default
  // security descriptor (full control: SYSTEM, Administrators, creator; read-only: Everyone, Anonymous;
  // medium integrity label, no-write-up). That is safe only while the server never widens it and never
  // writes unsolicited: a read-only or low-integrity peer cannot send a request, and gets no bytes.
  it("uses the fixed pipe name and recognises it as a pipe", () => {
    expect(WINDOWS_PIPE_PATH).toBe("\\\\.\\pipe\\codex-ipc");
    expect(isPipePath(WINDOWS_PIPE_PATH)).toBe(true);
  });
  it("never widens the pipe access (no readableAll/writableAll, no chmod of a pipe)", () => {
    const src = fs.readFileSync(path.join(__dirname, "ipc.ts"), "utf8").replace(/\/\*[\s\S]*?\*\/|\/\/.*$/gm, "");
    expect(src).not.toMatch(/readableAll|writableAll/);
    expect(src).toMatch(/if \(!pipe\) \{\s*fs\.chmodSync/);
  });
  it("writes nothing to a peer that has not sent a request", async () => {
    const d = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ipc-"));
    const file = endpoint(d);
    const sock = new ContextSocket(file, () => context);
    await sock.start();
    try {
      const got = await new Promise<number>((resolve, reject) => {
        let n = 0;
        const c = net.createConnection(file);
        c.on("data", (b) => { n += b.length; });
        c.on("error", reject);
        setTimeout(() => { c.destroy(); resolve(n); }, 200);
      });
      expect(got).toBe(0);
    } finally {
      sock.dispose();
      fs.rmSync(d, { recursive: true, force: true });
    }
  });
});
