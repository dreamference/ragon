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
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { MAX_SELECTION_CHARS, collectContext, truncateChars, type EditorApi, type IdeContext, type Range } from "./context";

export const IPC_VERSION = 0;
export const IDE_CONTEXT_METHOD = "ide-context";
export const NO_HANDLER_ERROR = "no-handler-for-request";
/** A frame longer than this is a protocol violation; the connection is dropped. The only request is a small JSON. */
export const MAX_FRAME_BYTES = 1024 * 1024;

/** A peer that sends nothing for this long is dropped, so a local process cannot hold a socket open forever. */
export const IDLE_TIMEOUT_MS = 30_000;
/** At most this many local peers at once; further connections are refused by the listener. */
export const MAX_CONNECTIONS = 8;
/** A peer that does not read its answers is dropped once this many bytes wait unsent for it. */
export const MAX_OUTBOUND_BYTES = 256 * 1024;
/** A lockfile older than this is taken as left by a crashed start, even if its pid number was reused. */
export const LOCK_STALE_MS = 10_000;
const LOCK_WAIT_MS = 5_000;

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

/** The selection as sent on the wire: at most MAX_SELECTION_CHARS characters, so a huge selection cannot grow a frame. */
function cappedSelection(text: string): string {
  return truncateChars(text, MAX_SELECTION_CHARS) ?? text;
}

/** The data model of the TUI's `ide_context.rs`: `activeFile` and `openTabs` (diagnostics are Ragon's own and stay out). */
export function toWireContext(context: IdeContext): unknown {
  const active = context.activeFile;
  return {
    activeFile: active
      ? {
          label: active.descriptor.label,
          path: active.descriptor.path,
          selection: range(active.selection),
          activeSelectionContent: cappedSelection(active.activeSelectionContent),
          selections: active.selections.map(range),
        }
      : null,
    openTabs: context.openTabs.map((t) => ({ label: t.label, path: t.path })),
  };
}

export type ContextProvider = (workspaceRoot: string | undefined) => IdeContext | null;

/** True when `requested` is one of the window's open workspace roots (compared as resolved paths). */
export function workspaceRootAllowed(requested: unknown, roots: readonly string[]): boolean {
  if (typeof requested !== "string" || requested === "") return false;
  const wanted = path.resolve(requested);
  return roots.some((root) => path.resolve(root) === wanted);
}

/**
 * Answers one decoded message, or null when it is not a request (responses and noise are ignored).
 * With `roots`, a request naming a `workspaceRoot` that is not one of them gets `no-handler-for-request`,
 * so the client moves on to the window that does own it and this window's files are never served for it.
 */
export function handleMessage(message: unknown, provider: ContextProvider, roots?: readonly string[]): IpcResponse | null {
  if (typeof message !== "object" || message === null) return null;
  const request = message as Partial<IpcRequest>;
  if (request.type !== "request" || typeof request.requestId !== "string") return null;
  if (request.method !== IDE_CONTEXT_METHOD) {
    return { type: "response", requestId: request.requestId, resultType: "error", error: NO_HANDLER_ERROR };
  }
  const requestedRoot = request.params?.workspaceRoot;
  // With roots configured a request must name one of them: a missing or non-string root is refused too.
  if (roots !== undefined && !workspaceRootAllowed(requestedRoot, roots)) {
    return { type: "response", requestId: request.requestId, resultType: "error", error: NO_HANDLER_ERROR };
  }
  const context = provider(typeof requestedRoot === "string" ? requestedRoot : undefined);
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

/** The named pipe Codex's TUI connects to on Windows (`default_ipc_socket_path` in its `ide_context/ipc.rs`). */
export const WINDOWS_PIPE = "\\\\.\\pipe\\codex-ipc";
const PIPE_PREFIX = "\\\\.\\pipe\\";

/**
 * What the server listens on and a client connects to for `socketPath`. On Unix the path itself. On Windows the
 * TUI uses a named pipe and ignores `$CODEX_HOME`, so a pipe path is kept and any other path (a test's) is mapped
 * to a pipe named after its hash. A pipe has no directory, mode, stale file or inode, so those steps are skipped.
 */
export function listenPathFor(socketPath: string): string {
  if (process.platform !== "win32" || socketPath.startsWith(PIPE_PREFIX)) return socketPath;
  const hash = createHash("sha256").update(path.resolve(socketPath).toLowerCase()).digest("hex").slice(0, 16);
  return `${PIPE_PREFIX}ragon-ipc-${hash}`;
}

export function defaultSocketPath(codexHome?: string): string {
  if (process.platform === "win32") return WINDOWS_PIPE;
  const home = codexHome ?? process.env.CODEX_HOME ?? path.join(os.homedir(), ".ragon");
  return path.join(home, "ipc", "ipc.sock");
}

export interface ContextSocketOptions {
  /** The window's open workspace roots; read per request. Absent means no check (tests of the transport). */
  roots?: () => readonly string[];
  idleTimeoutMs?: number;
  maxConnections?: number;
}

/** The socket server. Start it with the provider that reads the editor; `dispose` closes it and removes the file. */
export class ContextSocket {
  private server: net.Server | null = null;
  private disposed = false;
  /** Open peers, closed with the listener: a Windows named pipe stays listed until its last peer is gone. */
  private readonly peers = new Set<net.Socket>();
  /** Inode of the socket file this instance created, so `dispose` never removes another instance's file. */
  private ino: number | null = null;

  constructor(
    private readonly socketPath: string,
    private readonly provider: ContextProvider,
    private readonly options: ContextSocketOptions = {},
  ) {}

  async start(): Promise<void> {
    if (process.platform === "win32") return this.startPipe();
    const dir = path.dirname(this.socketPath);
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    const stat = fs.statSync(dir);
    const uid = typeof process.getuid === "function" ? process.getuid() : stat.uid;
    const reason = unsafeDirectoryReason({ uid: stat.uid, mode: stat.mode, isDirectory: stat.isDirectory() }, uid);
    if (reason !== null) throw new Error(`refusing to listen in ${dir}: ${reason}`);
    if ((stat.mode & 0o077) !== 0) fs.chmodSync(dir, 0o700); // ours, not writable by others, but readable: tighten
    const release = await this.acquireLock();
    try {
      await this.listen();
    } finally {
      release();
    }
    if (this.disposed) this.dispose();
  }

  /** Windows: a named pipe has no directory to vet and no file to clear; a live pipe of the same name means another editor serves it. */
  private async startPipe(): Promise<void> {
    const name = listenPathFor(this.socketPath);
    const alive = await new Promise<boolean>((resolve) => {
      const probe = net.createConnection(name);
      probe.once("connect", () => { probe.destroy(); resolve(true); });
      probe.once("error", () => resolve(false));
    });
    if (alive) throw new Error(`${name} is already served by another editor`);
    if (this.disposed) return;
    await this.listen();
    if (this.disposed) this.dispose();
  }

  /**
   * Takes `<socket>.lock` exclusively (O_CREAT|O_EXCL) so two windows never probe, unlink and listen at once.
   * A lock whose pid is gone, or that is older than LOCK_STALE_MS, is stale and removed. Returns the release function.
   */
  private async acquireLock(): Promise<() => void> {
    const lock = `${this.socketPath}.lock`;
    const deadline = Date.now() + LOCK_WAIT_MS;
    for (;;) {
      try {
        const fd = fs.openSync(lock, fs.constants.O_CREAT | fs.constants.O_EXCL | fs.constants.O_WRONLY, 0o600);
        fs.writeSync(fd, String(process.pid));
        fs.closeSync(fd);
        const ino = fs.statSync(lock).ino;
        return () => {
          try {
            if (fs.statSync(lock).ino === ino) fs.rmSync(lock, { force: true });
          } catch {
            // already gone
          }
        };
      } catch (e) {
        if ((e as NodeJS.ErrnoException).code !== "EEXIST") throw e;
      }
      if (this.lockIsStale(lock)) {
        fs.rmSync(lock, { force: true });
        continue;
      }
      if (Date.now() > deadline) throw new Error(`${lock} is held by another editor start`);
      await new Promise((r) => setTimeout(r, 25));
    }
  }

  private lockIsStale(lock: string): boolean {
    try {
      const age = Date.now() - fs.statSync(lock).mtimeMs;
      if (age > LOCK_STALE_MS) return true;
      const pid = Number.parseInt(fs.readFileSync(lock, "utf8"), 10);
      if (!Number.isInteger(pid) || pid <= 0) return age > 1_000; // being written, or garbage
      try {
        process.kill(pid, 0);
        return false;
      } catch (e) {
        return (e as NodeJS.ErrnoException).code === "ESRCH";
      }
    } catch {
      return false; // vanished meanwhile: the next open attempt decides
    }
  }

  /** Probes the path, removes a dead socket file, listens and fixes the mode. Runs under the lock. */
  private async listen(): Promise<void> {
    if (process.platform !== "win32") await this.clearStaleSocket();
    if (this.disposed) return;
    const server = net.createServer((socket) => {
      const decoder = new FrameDecoder();
      this.peers.add(socket);
      socket.once("close", () => this.peers.delete(socket));
      socket.setTimeout(this.options.idleTimeoutMs ?? IDLE_TIMEOUT_MS, () => socket.destroy());
      socket.on("data", (chunk) => {
        try {
          for (const message of decoder.push(chunk)) {
            // A peer that does not read its answers is cut off before its backlog grows past the cap.
            if (socket.writableLength > MAX_OUTBOUND_BYTES) {
              socket.destroy();
              return;
            }
            const response = handleMessage(message, this.provider, this.options.roots?.());
            if (response && !socket.write(encodeFrame(response))) {
              // Stop reading until the peer has taken what is queued; no data arrives, so the idle timer runs.
              if (!socket.isPaused()) {
                socket.pause();
                socket.once("drain", () => socket.resume());
              }
            }
          }
        } catch {
          socket.destroy();
        }
      });
      socket.on("error", () => socket.destroy());
    });
    server.maxConnections = this.options.maxConnections ?? MAX_CONNECTIONS;
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(listenPathFor(this.socketPath), () => {
        if (process.platform !== "win32") {
          fs.chmodSync(this.socketPath, 0o600);
          this.ino = fs.statSync(this.socketPath).ino;
        }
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
    this.disposed = true;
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
    for (const peer of this.peers) peer.destroy();
    if (aside !== null) {
      try {
        fs.renameSync(aside, this.socketPath);
      } catch {
        // nothing to restore
      }
    }
  }
}

/** What the context socket needs from the editor: the collector's slice plus the open folders. */
export type IpcEditorApi = Pick<EditorApi, "window" | "languages"> & {
  workspace?: EditorApi["workspace"] & { workspaceFolders?: readonly { uri: { fsPath: string } }[] };
};

/**
 * Starts the context socket for this window when a workspace folder is open, and hands its disposal to the
 * extension context. A refusal (another window serves the path, an unsafe directory) leaves the extension running.
 */
export function startContextSocket(
  context: { subscriptions: { dispose(): unknown }[] },
  api: IpcEditorApi,
  options: ContextSocketOptions & { socketPath?: string } = {},
): ContextSocket | null {
  const workspace = api.workspace;
  if (!workspace?.workspaceFolders?.length) return null;
  const full = { ...api, workspace } as EditorApi;
  const socket = new ContextSocket(
    options.socketPath ?? defaultSocketPath(),
    () => collectContext(full),
    { ...options, roots: () => (workspace.workspaceFolders ?? []).map((f) => f.uri.fsPath) },
  );
  context.subscriptions.push({ dispose: () => socket.dispose() });
  socket.start().catch(() => undefined);
  return socket;
}
