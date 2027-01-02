/**
 * The context socket for the terminal's `/ide` command (spec §4.3, stretch row I6).
 *
 * The TUI asks an editor for context over a workspace-scoped local endpoint. Older clients try
 * `$CODEX_HOME/ipc/ipc.sock` (or its named pipe on Windows). Frames are a u32 little-endian length
 * followed by JSON. A request with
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
import { MAX_SELECTION_CHARS, canonicalPath, collectContext, truncateChars, type EditorApi, type IdeContext, type Range } from "./context";

export const IPC_VERSION = 0;
export const IDE_CONTEXT_METHOD = "ide-context";
export const NO_HANDLER_ERROR = "no-handler-for-request";
/** A frame longer than this is a protocol violation; the connection is dropped. The only request is a small JSON. */
export const MAX_FRAME_BYTES = 1024 * 1024;

/** A peer that sends nothing for this long is dropped, so a local process cannot hold a socket open forever. */
export const IDLE_TIMEOUT_MS = 30_000;
/** A frame must be complete this long after its first byte arrived; a peer that dribbles it is dropped. */
export const FRAME_DEADLINE_MS = 5_000;
/** At most this many local peers at once; further connections are refused by the listener. */
export const MAX_CONNECTIONS = 8;
/** A peer that does not read its answers is dropped once this many bytes wait unsent for it. */
export const MAX_OUTBOUND_BYTES = 256 * 1024;
/** A lockfile older than this is taken as left by a crashed start, even if its pid number was reused. */
export const LOCK_STALE_MS = 10_000;
const LOCK_WAIT_MS = 5_000;
/** How often a window asks again for an endpoint another window has. */
const TAKEOVER_MS = 1_000;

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
  /** Received bytes not yet consumed, kept as chunks so a dribbled frame is not re-copied on every byte. */
  private chunks: Buffer[] = [];
  private size = 0;

  /** Bytes held for a frame that is not complete yet. */
  get pending(): number {
    return this.size;
  }

  /** The length header, read from the first four bytes without joining the chunks. */
  private header(): number {
    if (this.chunks[0].length >= 4) return this.chunks[0].readUInt32LE(0);
    const head = Buffer.alloc(4);
    let filled = 0;
    for (const chunk of this.chunks) {
      filled += chunk.copy(head, filled, 0, Math.min(chunk.length, 4 - filled));
      if (filled === 4) break;
    }
    return head.readUInt32LE(0);
  }

  push(chunk: Buffer): unknown[] {
    if (chunk.length > 0) {
      this.chunks.push(chunk);
      this.size += chunk.length;
    }
    const out: unknown[] = [];
    while (this.size >= 4) {
      const length = this.header();
      if (length > MAX_FRAME_BYTES) throw new Error("frame too large");
      if (this.size < 4 + length) break;
      // Joined once, when the frame is complete.
      const flat = this.chunks.length === 1 ? this.chunks[0] : Buffer.concat(this.chunks, this.size);
      const body = flat.subarray(4, 4 + length).toString("utf8");
      const rest = flat.subarray(4 + length);
      this.chunks = rest.length > 0 ? [rest] : [];
      this.size = rest.length;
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

/** True when `requested` is one of the window's open workspace roots (compared as canonical paths). */
export function workspaceRootAllowed(requested: unknown, roots: readonly string[]): boolean {
  if (typeof requested !== "string" || requested === "") return false;
  const wanted = canonicalPath(requested);
  return roots.filter((root) => root !== "" && canonicalPath(root) === wanted).length === 1;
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

/** The terminal's Windows endpoint (codex-rs tui ide_context/ipc.rs `default_ipc_socket_path`). */
export const WINDOWS_PIPE_PATH = "\\\\.\\pipe\\codex-ipc";

/** True for a Windows named-pipe path: no directory, lockfile, mode bits or inode apply to it. */
export function isPipePath(p: string): boolean {
  return /^\\\\[.?]\\pipe\\/i.test(p);
}

/** Usable `sockaddr_un.sun_path` bytes excluding trailing NUL: 103 on Darwin/BSD (104-byte sun_path), 107 on Linux (108-byte sun_path). */
export const DARWIN_SUN_PATH_MAX = 103;
export const LINUX_SUN_PATH_MAX = 107;

export function maxUnixSocketBytes(platform: string = process.platform): number {
  return platform === "linux" || platform === "android" ? LINUX_SUN_PATH_MAX : DARWIN_SUN_PATH_MAX;
}

function shortenDarwinPrivatePrefix(p: string, platform: string = process.platform): string {
  if (platform !== "darwin") return p;
  if (p.startsWith("/private/tmp/")) return `/tmp/${p.slice("/private/tmp/".length)}`;
  if (p.startsWith("/private/var/")) return `/var/${p.slice("/private/var/".length)}`;
  return p;
}

export function defaultSocketPath(
  codexHome?: string,
  platform: string = process.platform,
  tmpDir?: string,
  workspaceSuffix = "",
): string {
  if (platform === "win32") return WINDOWS_PIPE_PATH + workspaceSuffix;
  const home = codexHome ?? (process.env.CODEX_HOME || undefined) ?? path.join(os.homedir(), ".ragon");
  const primary = path.join(home, "ipc", `ipc${workspaceSuffix}.sock`);
  const limit = maxUnixSocketBytes(platform);
  // The TUI canonicalizes CODEX_HOME (`Path::canonicalize`, expanding macOS `/var` -> `/private/var`)
  // before checking `sun_path` length, falling back to `$TMPDIR/codex-ipc/ipc-<uid>.sock` when too long.
  const canonicalPrimary =
    platform === process.platform ? path.join(canonicalPath(home), "ipc", path.basename(primary)) : primary;
  const darwinExpanded =
    platform === "darwin" && /^\/(?:var|tmp)(?:\/|$)/.test(primary) ? `/private${primary}` : primary;
  if (
    Buffer.byteLength(primary) <= limit &&
    Buffer.byteLength(canonicalPrimary) <= limit &&
    Buffer.byteLength(darwinExpanded) <= limit
  ) {
    return primary;
  }
  const uid = typeof process.getuid === "function" ? process.getuid() : 0;
  // The terminal can have another TMPDIR than the editor, so a workspace's endpoint does not depend on it
  // (codex-patches/0104 `scoped_fallback_path`).
  if (workspaceSuffix !== "") return `/tmp/codex-ipc-${uid}/ipc${workspaceSuffix}.sock`;
  const leaf = uid === 0 ? "ipc.sock" : `ipc-${uid}.sock`;
  const baseTmp = tmpDir ?? os.tmpdir();
  const fallback = path.join(baseTmp, "codex-ipc", leaf);
  if (Buffer.byteLength(fallback) <= limit) return fallback;
  const shortened = shortenDarwinPrivatePrefix(fallback, platform);
  if (Buffer.byteLength(shortened) <= limit) return shortened;
  return path.posix.join("/tmp", "codex-ipc", leaf);
}

export interface ContextSocketOptions {
  /** The window's open workspace roots; read per request. Absent means no check (tests of the transport). */
  roots?: () => readonly string[];
  idleTimeoutMs?: number;
  /** Time allowed from the first byte of a frame to its last (default FRAME_DEADLINE_MS). */
  frameDeadlineMs?: number;
  maxConnections?: number;
}

/** The socket server. Start it with the provider that reads the editor; `dispose` closes it and removes the file. */
export class ContextSocket {
  private server: net.Server | null = null;
  private disposed = false;
  private retry: NodeJS.Timeout | null = null;
  /** Connected peers, destroyed on dispose: a Windows pipe server's close() waits for them otherwise. */
  private readonly peers = new Set<net.Socket>();
  /** Inode of the socket file this instance created, so `dispose` never removes another instance's file. */
  private ino: number | null = null;
  /** Effective Unix bind path (shortening `/private/{tmp,var}/` on Darwin when needed to fit `sun_path`). */
  private readonly bindPath: string;

  constructor(
    private readonly socketPath: string,
    private readonly provider: ContextProvider,
    private readonly options: ContextSocketOptions = {},
  ) {
    this.bindPath =
      !isPipePath(socketPath) && Buffer.byteLength(socketPath) > maxUnixSocketBytes()
        ? shortenDarwinPrivatePrefix(socketPath)
        : socketPath;
  }

  /** Starts, and asks again until it listens or is disposed: the window that has the endpoint can close first. */
  startWhenFree(): void {
    this.retry = null;
    this.start().catch(() => {
      if (this.disposed) return;
      this.retry = setTimeout(() => this.startWhenFree(), TAKEOVER_MS);
      this.retry.unref();
    });
  }

  async start(): Promise<void> {
    if (isPipePath(this.socketPath)) {
      // A pipe name is owned by whoever created it first: a taken name makes listen fail (EADDRINUSE), which refuses.
      await this.listen();
      if (this.disposed) this.dispose();
      return;
    }
    const limit = maxUnixSocketBytes();
    if (Buffer.byteLength(this.bindPath) > limit) {
      throw new Error(`refusing to listen on ${this.socketPath}: Unix socket path exceeds ${limit} bytes`);
    }
    const dir = path.dirname(this.bindPath);
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
    const stat = fs.lstatSync(dir);
    const uid = typeof process.getuid === "function" ? process.getuid() : stat.uid;
    const reason = unsafeDirectoryReason(
      { uid: stat.uid, mode: stat.mode, isDirectory: !stat.isSymbolicLink() && stat.isDirectory() },
      uid,
    );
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

  /**
   * Takes `<socket>.lock` exclusively (O_CREAT|O_EXCL) so two windows never probe, unlink and listen at once.
   * A lock whose pid is gone, or that is older than LOCK_STALE_MS, is stale and removed. Returns the release function.
   */
  private async acquireLock(): Promise<() => void> {
    const lock = `${this.bindPath}.lock`;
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
    const pipe = isPipePath(this.bindPath);
    if (!pipe) await this.clearStaleSocket();
    if (this.disposed) return;
    const server = net.createServer((socket) => {
      this.peers.add(socket);
      socket.once("close", () => this.peers.delete(socket));
      const decoder = new FrameDecoder();
      socket.setTimeout(this.options.idleTimeoutMs ?? IDLE_TIMEOUT_MS, () => socket.destroy());
      // An absolute deadline per frame: the idle timer restarts on every byte, so a peer sending one byte
      // at a time would otherwise hold its slot for ever.
      let deadline: NodeJS.Timeout | null = null;
      const clearDeadline = () => {
        if (deadline) clearTimeout(deadline);
        deadline = null;
      };
      socket.on("close", clearDeadline);
      socket.on("data", (chunk) => {
        try {
          const messages = decoder.push(chunk);
          if (messages.length > 0 || decoder.pending === 0) clearDeadline(); // a new frame gets its own clock
          if (decoder.pending > 0 && !deadline) {
            deadline = setTimeout(() => socket.destroy(), this.options.frameDeadlineMs ?? FRAME_DEADLINE_MS);
          }
          for (const message of messages) {
            const response = handleMessage(message, this.provider, this.options.roots?.());
            if (!response) continue;
            const frame = encodeFrame(response);
            if (socket.writableLength + frame.length > MAX_OUTBOUND_BYTES) {
              socket.destroy();
              return;
            }
            if (!socket.write(frame)) {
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
      server.listen(this.bindPath, () => {
        if (!pipe) {
          fs.chmodSync(this.bindPath, 0o600);
          this.ino = fs.statSync(this.bindPath).ino;
        }
        resolve();
      });
    });
    this.server = server;
  }

  /** Removes a leftover socket file; throws when a live listener (another window or product) owns the path. */
  private async clearStaleSocket(): Promise<void> {
    if (!fs.existsSync(this.bindPath)) return;
    const outcome = await new Promise<string>((resolve) => {
      const probe = net.createConnection(this.bindPath);
      probe.once("connect", () => { probe.destroy(); resolve("live"); });
      probe.once("error", (e: NodeJS.ErrnoException) => resolve(e.code ?? "error"));
    });
    if (outcome === "live") throw new Error(`${this.bindPath} is already served by another editor`);
    if (outcome === "ECONNREFUSED" || outcome === "ENOENT") fs.rmSync(this.bindPath, { force: true });
  }

  /** Closes the listener. Node unlinks the listening path on close, so a file that is no longer ours is moved aside meanwhile. */
  dispose(): void {
    this.disposed = true;
    if (this.retry) clearTimeout(this.retry);
    this.retry = null;
    const ino = this.ino;
    this.ino = null;
    let aside: string | null = null;
    if (ino !== null) {
      try {
        if (fs.statSync(this.bindPath).ino !== ino) {
          aside = `${this.bindPath}.${process.pid}.keep`;
          fs.renameSync(this.bindPath, aside);
        }
      } catch {
        aside = null; // already gone
      }
    }
    this.server?.close();
    this.server = null;
    for (const peer of this.peers) peer.destroy();
    this.peers.clear();
    if (aside !== null) {
      try {
        fs.renameSync(aside, this.bindPath);
      } catch {
        // nothing to restore
      }
    }
  }
}

/** What the context socket needs from the editor: the collector's slice plus the open folders. */
export type IpcEditorApi = Pick<EditorApi, "Range" | "window" | "languages"> & {
  workspace?: EditorApi["workspace"] & {
    onDidChangeWorkspaceFolders?(listener: () => void): { dispose(): unknown };
  };
};

/**
 * Publishes each workspace on its own endpoint, plus the default endpoint for older terminal clients.
 * Each listener still validates the request against the workspace folders open in this window.
 */
export function startContextSocket(
  context: { subscriptions: { dispose(): unknown }[] },
  api: IpcEditorApi,
  options: ContextSocketOptions & { socketPath?: string } = {},
): ContextSocket | null {
  const workspace = api.workspace;
  if (!workspace?.workspaceFolders?.length) return null;
  const full = { ...api, workspace } as EditorApi;
  const roots = () => (workspace.workspaceFolders ?? []).map((folder) => folder.uri.fsPath);
  const provide: ContextProvider = (root) => root === undefined ? null : collectContext(full, root, false);
  const listen = (endpoint: string, allowed: () => readonly string[]) => {
    const socket = new ContextSocket(endpoint, provide, { ...options, roots: allowed });
    socket.startWhenFree();
    return socket;
  };
  const legacy = listen(options.socketPath ?? defaultSocketPath(), roots);
  const endpoints = new Map<string, ContextSocket>();
  const endpointFor = (root: string) => {
    const canonical = canonicalPath(root);
    const key = process.platform === "win32" ? canonical.toLowerCase() : canonical;
    // Keep in sync with the TUI's workspace socket suffix. The name is only for routing.
    const suffix = "-" + createHash("sha256").update(key).digest("hex").slice(0, 16);
    const base = options.socketPath;
    if (base === undefined) return defaultSocketPath(undefined, undefined, undefined, suffix);
    if (isPipePath(base)) return base + suffix;
    const ext = path.extname(base);
    return `${base.slice(0, base.length - ext.length)}${suffix}${ext}`;
  };
  const refresh = () => {
    const open = new Set(roots().map(endpointFor));
    for (const [endpoint, socket] of endpoints) {
      if (!open.has(endpoint)) {
        socket.dispose();
        endpoints.delete(endpoint);
      }
    }
    for (const endpoint of open) {
      if (!endpoints.has(endpoint)) {
        endpoints.set(endpoint, listen(endpoint, () => roots().filter((root) => endpointFor(root) === endpoint)));
      }
    }
  };
  refresh();
  const changes = workspace.onDidChangeWorkspaceFolders?.(refresh);
  context.subscriptions.push({ dispose: () => {
    changes?.dispose();
    legacy.dispose();
    for (const socket of endpoints.values()) socket.dispose();
    endpoints.clear();
  } });
  return legacy;
}
