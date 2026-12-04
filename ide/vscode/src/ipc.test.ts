import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { IdeContext } from "./context";
import { ContextSocket, FrameDecoder, encodeFrame, handleMessage, unsafeDirectoryReason } from "./ipc";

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

  it("refuses to listen in a directory others can write to", async () => {
    const base = tmp();
    const dir = path.join(base, "ipc");
    fs.mkdirSync(dir);
    fs.chmodSync(dir, 0o777);
    await expect(new ContextSocket(path.join(dir, "ipc.sock"), () => context).start()).rejects.toThrow(/writable/);
  });
});
