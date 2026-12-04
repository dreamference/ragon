/**
 * The context socket for the terminal's `/ide` command (spec §4.3, stretch row I6).
 *
 * The TUI asks an editor for context over a Unix socket at `$CODEX_HOME/ipc/ipc.sock` (for Ragon
 * `~/.ragon/ipc/ipc.sock`). Frames are a u32 little-endian length followed by JSON. A request with
 * method `ide-context` is answered with the editor's context; any other method gets the error
 * `no-handler-for-request`. The client checks that the directory belongs to the user and is not
 * writable by others, so the server creates it that way and refuses to listen in one that is not.
 *
 * The framing, the request handler and the directory check are pure so the tests need no socket.
 */
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import type { IdeContext, Range } from "./context";

export const IPC_VERSION = 0;
export const IDE_CONTEXT_METHOD = "ide-context";
export const NO_HANDLER_ERROR = "no-handler-for-request";
/** A frame longer than this is a protocol violation; the connection is dropped. The only request is a small JSON. */
export const MAX_FRAME_BYTES = 1024 * 1024;

export interface IpcRequest {
  type: "request";
  requestId: string;
  sourceClientId: string;
  version: number;
  method: string;
  params?: { workspaceRoot?: string } & Record<string, unknown>;
}
export type IpcResponse =
  | { type: "response"; requestId: string; resultType: "success"; result: { ideContext: unknown } }
  | { type: "response"; requestId: string; resultType: "error"; error: string };

/** Encodes one message as a length-prefixed frame. */
export function encodeFrame(message: unknown): Buffer {
  const body = Buffer.from(JSON.stringify(message), "utf8");
  const frame = Buffer.alloc(4 + body.length);
  frame.writeUInt32LE(body.length, 0);
  body.copy(frame, 4);
  return frame;
}

/** Reassembles frames from a byte stream; `push` returns every complete message so far. */
export class FrameDecoder {
  private buffer: Buffer = Buffer.alloc(0);

  push(chunk: Buffer): unknown[] {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    const out: unknown[] = [];
    while (this.buffer.length >= 4) {
      const length = this.buffer.readUInt32LE(0);
      if (length > MAX_FRAME_BYTES) throw new Error("frame too large");
      if (this.buffer.length < 4 + length) break;
      const body = this.buffer.subarray(4, 4 + length).toString("utf8");
      this.buffer = this.buffer.subarray(4 + length);
      out.push(JSON.parse(body));
    }
    return out;
  }
}

const position = (p: { line: number; character: number }) => ({ line: p.line, character: p.character });
const range = (r: Range) => ({ start: position(r.start), end: position(r.end) });

/** The data model of the TUI's `ide_context.rs`: `activeFile` and `openTabs` (diagnostics are Ragon's own and stay out). */
export function toWireContext(context: IdeContext): unknown {
  const active = context.activeFile;
  return {
    activeFile: active
      ? {
          label: active.descriptor.label,
          path: active.descriptor.path,
          selection: range(active.selection),
          activeSelectionContent: active.activeSelectionContent,
          selections: active.selections.map(range),
        }
      : null,
    openTabs: context.openTabs.map((t) => ({ label: t.label, path: t.path })),
  };
}

export type ContextProvider = (workspaceRoot: string | undefined) => IdeContext | null;

/** Answers one decoded message, or null when it is not a request (responses and noise are ignored). */
export function handleMessage(message: unknown, provider: ContextProvider): IpcResponse | null {
  if (typeof message !== "object" || message === null) return null;
  const request = message as Partial<IpcRequest>;
  if (request.type !== "request" || typeof request.requestId !== "string") return null;
  if (request.method !== IDE_CONTEXT_METHOD) {
    return { type: "response", requestId: request.requestId, resultType: "error", error: NO_HANDLER_ERROR };
  }
  const context = provider(request.params?.workspaceRoot);
  if (context === null) {
    return { type: "response", requestId: request.requestId, resultType: "error", error: NO_HANDLER_ERROR };
  }
  return { type: "response", requestId: request.requestId, resultType: "success", result: { ideContext: toWireContext(context) } };
}

export interface DirStat {
  uid: number;
  mode: number;
  isDirectory: boolean;
}

/** Why the socket directory is unsafe, or null when the same user owns it and nobody else can write to it. */
export function unsafeDirectoryReason(stat: DirStat, uid: number): string | null {
  if (!stat.isDirectory) return "not a directory";
  if (stat.uid !== uid) return "owned by another user";
  if ((stat.mode & 0o022) !== 0) return "writable by other users";
  return null;
}

export function defaultSocketPath(codexHome?: string): string {
  const home = codexHome ?? process.env.CODEX_HOME ?? path.join(os.homedir(), ".ragon");
  return path.join(home, "ipc", "ipc.sock");
}

/** The socket server. Start it with the provider that reads the editor; `dispose` closes it and removes the file. */
export class ContextSocket {
  private server: net.Server | null = null;
  /** Inode of the socket file this instance created, so `dispose` never removes another instance's file. */
  private ino: number | null = null;

  constructor(
    private readonly socketPath: string,
    private readonly provider: ContextProvider,
  ) {}

  async start(): Promise<void> {
    const dir = path.dirname(this.socketPath);
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    const stat = fs.statSync(dir);
    const uid = typeof process.getuid === "function" ? process.getuid() : stat.uid;
    const reason = unsafeDirectoryReason({ uid: stat.uid, mode: stat.mode, isDirectory: stat.isDirectory() }, uid);
    if (reason !== null) throw new Error(`refusing to listen in ${dir}: ${reason}`);
    await this.clearStaleSocket();
    const server = net.createServer((socket) => {
      const decoder = new FrameDecoder();
      socket.on("data", (chunk) => {
        try {
          for (const message of decoder.push(chunk)) {
            const response = handleMessage(message, this.provider);
            if (response) socket.write(encodeFrame(response));
          }
        } catch {
          socket.destroy();
        }
      });
      socket.on("error", () => socket.destroy());
    });
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(this.socketPath, () => {
        fs.chmodSync(this.socketPath, 0o600);
        this.ino = fs.statSync(this.socketPath).ino;
        resolve();
      });
    });
    this.server = server;
  }

  /** Removes a leftover socket file; throws when a live listener (another window or product) owns the path. */
  private async clearStaleSocket(): Promise<void> {
    if (!fs.existsSync(this.socketPath)) return;
    const outcome = await new Promise<string>((resolve) => {
      const probe = net.createConnection(this.socketPath);
      probe.once("connect", () => { probe.destroy(); resolve("live"); });
      probe.once("error", (e: NodeJS.ErrnoException) => resolve(e.code ?? "error"));
    });
    if (outcome === "live") throw new Error(`${this.socketPath} is already served by another editor`);
    if (outcome === "ECONNREFUSED" || outcome === "ENOENT") fs.rmSync(this.socketPath, { force: true });
  }

  /** Closes the listener. Node unlinks the listening path on close, so a file that is no longer ours is moved aside meanwhile. */
  dispose(): void {
    const ino = this.ino;
    this.ino = null;
    let aside: string | null = null;
    if (ino !== null) {
      try {
        if (fs.statSync(this.socketPath).ino !== ino) {
          aside = `${this.socketPath}.${process.pid}.keep`;
          fs.renameSync(this.socketPath, aside);
        }
      } catch {
        aside = null; // already gone
      }
    }
    this.server?.close();
    this.server = null;
    if (aside !== null) {
      try {
        fs.renameSync(aside, this.socketPath);
      } catch {
        // nothing to restore
      }
    }
  }
}
