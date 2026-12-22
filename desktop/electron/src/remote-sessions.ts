import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parse } from "smol-toml";
import WebSocket from "ws";
import { pinnedCaFrom } from "./admin-connection";
import { pinnedHttps } from "./admin-forward";
import type { RemoteSessionEvent, RemoteSessionMessage } from "../../shared/remote-sessions";

const HOST = /^srv_[a-f0-9]{24}$/;
const CLIENT = /^cli_[a-f0-9]{24}$/;
const THREAD = /^[a-zA-Z0-9_-]{1,128}$/;
const TIMEOUT = 15_000;
const LIMIT = 8 << 20;
type Credentials = { url: string; ca: string; token: string; scope: string };
type Device = { id: string; name: string };
type HostInfo = { connected: boolean; server_id: string; name: string };
type HostStatus = { status: string };
type LocalRequest = (method: string, params: unknown) => Promise<unknown>;

function read<T>(file: string, decode: (text: string) => T): T | null {
  try {
    return decode(fs.readFileSync(file, "utf8"));
  } catch {
    return null;
  }
}

export function remoteSessionsEnabled(home: string | null): boolean {
  if (!home) return false;
  const config = read(path.join(home, "config.toml"), parse);
  const features = config?.features as Record<string, unknown> | undefined;
  return features?.remote_sessions === true;
}

function credentials(home: string): Credentials | null {
  const auth = read(path.join(home, "auth.json"), JSON.parse);
  const node = auth?.active;
  if (auth?.version !== 2 || typeof node !== "string" || !/^[a-z0-9][a-z0-9_-]*$/i.test(node)) return null;
  const token = auth.entries?.[node]?.tokens?.access_token;
  if (typeof token !== "string" || !/^[\w-]+\.[\w-]+\.[\w-]+$/.test(token)) return null;
  try {
    const claims = JSON.parse(Buffer.from(token.split(".")[1], "base64url").toString("utf8"));
    const url = new URL(claims.iss);
    const ca = pinnedCaFrom(home, node);
    if (!ca || url.protocol !== "https:" || url.pathname !== "/" || url.username || url.password || url.search || url.hash ||
        claims["https://ragon.dev/auth"]?.org !== node || typeof claims.sub !== "string") return null;
    return { url: url.origin, ca, token, scope: JSON.stringify([url.origin, node, claims.sub]) };
  } catch {
    return null;
  }
}

function requestResult<T>(reply: unknown): T {
  const value = reply as { result?: unknown; error?: { message?: unknown } } | null;
  if (!value || typeof value !== "object" || !("result" in value)) {
    throw new Error(typeof value?.error?.message === "string" ? value.error.message : "The app server refused the request");
  }
  return value.result as T;
}

class RemoteConnection {
  private id = 0;
  private waiting = new Map<number, (reply: unknown) => void>();
  private ready: Promise<void>;
  thread: string | null = null;

  constructor(
    private socket: WebSocket,
    readonly device: Device,
    readonly credentials: Credentials,
    notify: (message: unknown) => void,
    closed: () => void,
  ) {
    this.ready = new Promise((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("close", () => reject(new Error("The paired device could not be reached")));
    });
    socket.on("error", () => this.close());
    socket.on("close", () => {
      for (const resolve of this.waiting.values()) resolve(null);
      this.waiting.clear();
      closed();
    });
    socket.on("message", (data, binary) => {
      if (binary) return;
      try {
        const message = JSON.parse(data.toString());
        if (typeof message?.id === "number" && typeof message.method !== "string") {
          this.waiting.get(message.id)?.(message);
        } else if (typeof message?.method === "string" && message.id === undefined &&
          message.params?.threadId === this.thread && this.thread !== null) {
          notify(message);
        }
      } catch {
        this.close();
      }
    });
  }

  async initialize(): Promise<void> {
    await this.ready;
    await this.request("initialize", { clientInfo: { name: "ragon_desktop", title: "Ragon", version: "1" } });
    this.socket.send(JSON.stringify({ method: "initialized" }));
  }

  request<T>(method: string, params: object): Promise<T> {
    if (this.socket.readyState !== WebSocket.OPEN) throw new Error("The paired device is disconnected");
    const id = ++this.id;
    return new Promise((resolve, reject) => {
      const finish = (error: Error | null, value?: T) => {
        clearTimeout(timer);
        this.waiting.delete(id);
        if (error) reject(error);
        else resolve(value as T);
      };
      const timer = setTimeout(() => finish(new Error("The paired device did not answer")), TIMEOUT);
      this.waiting.set(id, (reply) => {
        try {
          finish(null, requestResult<T>(reply));
        } catch (error) {
          finish(error as Error);
        }
      });
      this.socket.send(JSON.stringify({ id, method, params }), (error) => {
        if (error) finish(new Error("The paired device is disconnected"));
      });
    });
  }

  close(): void {
    this.socket.terminate();
  }
}

export class RemoteSessions {
  private connections = new Map<number, RemoteConnection>();
  private opening = new Map<number, symbol>();

  constructor(
    private home: () => string | null,
    private allowed: () => Promise<void>,
    private local: LocalRequest,
    private emit: (window: number, event: RemoteSessionEvent) => void,
    private available: boolean,
  ) {}

  close(window: number): void {
    this.opening.delete(window);
    const connection = this.connections.get(window);
    this.connections.delete(window);
    connection?.close();
  }

  closeAll(): void {
    for (const window of this.connections.keys()) this.close(window);
    this.opening.clear();
  }

  private paired(home: string, scope: string): Record<string, string> {
    const stored = read(path.join(home, "desktop-paired-devices.json"), JSON.parse);
    return Object.fromEntries(Object.entries(stored?.[scope] ?? {}).filter(
      (entry): entry is [string, string] => HOST.test(entry[0]) && typeof entry[1] === "string" && CLIENT.test(entry[1]),
    ));
  }

  private async gate<T>(auth: Credentials, route: string, params?: object): Promise<T> {
    const body = params === undefined ? null : JSON.stringify(params);
    const reply = await pinnedHttps({
      url: new URL(route, auth.url).href, ca: auth.ca, method: body === null ? "GET" : "POST", body,
      headers: { Authorization: `Bearer ${auth.token}`, "Originator": "desktop",
        ...(body === null ? {} : { "Content-Type": "application/json", "Content-Length": String(Buffer.byteLength(body)) }) },
      maxBytes: LIMIT,
    });
    if (reply.status !== 200) throw new Error(`The primary refused the remote-session request (${reply.status})`);
    return JSON.parse(reply.body);
  }

  async handle(window: number, message: RemoteSessionMessage): Promise<unknown> {
    const home = this.home();
    const enabled = this.available && remoteSessionsEnabled(home);
    if (message.type === "remote-session/status") return enabled;
    if (message.type === "remote-session/close") return this.close(window);
    if (!enabled || !home) {
      this.close(window);
      throw new Error("Remote sessions are switched off");
    }
    const auth = credentials(home);
    if (!auth) {
      this.close(window);
      throw new Error("Sign in to a primary with a verified certificate to use remote sessions");
    }
    const active = this.connections.get(window);
    if (active && (active.credentials.scope !== auth.scope || active.credentials.ca !== auth.ca)) this.close(window);
    if (!(message.type === "remote-session/host" && message.action === "disable")) await this.allowed();
    if (this.home() !== home || credentials(home)?.scope !== auth.scope || !remoteSessionsEnabled(home)) {
      this.close(window);
      throw new Error("Remote session settings changed");
    }

    switch (message.type) {
      case "remote-session/host": {
        switch (message.action) {
          case "enable": return requestResult<HostStatus>(await this.local("remoteControl/enable", { ephemeral: true })).status;
          case "disable": return requestResult<HostStatus>(await this.local("remoteControl/disable", { ephemeral: true })).status;
          case "code": return requestResult<{ manualPairingCode: string | null }>(await this.local("remoteControl/pairing/start", { manualCode: true })).manualPairingCode;
          default: throw new Error("Unknown host action");
        }
      }
      case "remote-session/pair": {
        if (typeof message.code !== "string" || !/^[a-z]{4}-?[a-z]{4}$/i.test(message.code.trim())) throw new Error("Enter the code shown on the other computer");
        const result = await this.gate<{ server_id: string; client_id: string }>(auth, "/ragon/v1/control/pair/claim", {
          manual_pairing_code: message.code.trim(), display_name: "Ragon desktop", device_type: "desktop",
        });
        if (typeof result?.server_id !== "string" || typeof result.client_id !== "string" ||
            !HOST.test(result.server_id) || !CLIENT.test(result.client_id)) throw new Error("The primary did not return a pairing");
        const file = path.join(home, "desktop-paired-devices.json");
        const stored = read(file, JSON.parse) ?? {};
        const temp = `${file}.${randomUUID()}.tmp`;
        try {
          fs.writeFileSync(temp, JSON.stringify({
            ...stored, [auth.scope]: { ...this.paired(home, auth.scope), [result.server_id]: result.client_id },
          }), { mode: 0o600, flag: "wx" });
          fs.renameSync(temp, file);
        } catch {
          fs.rmSync(temp, { force: true });
          throw new Error("The pairing could not be saved");
        }
        return null;
      }
      case "remote-session/devices": {
        const { hosts } = await this.gate<{ hosts: HostInfo[] }>(auth, "/ragon/v1/control/hosts");
        const paired = this.paired(home, auth.scope);
        return hosts.filter((host) => host.connected === true && Object.hasOwn(paired, host.server_id)).map(
          (host): Device => ({ id: host.server_id, name: typeof host.name === "string" && host.name ? host.name : host.server_id }),
        );
      }
      case "remote-session/open": {
        const paired = this.paired(home, auth.scope);
        if (typeof message.device !== "string" || !Object.hasOwn(paired, message.device)) throw new Error("Pair this device first");
        this.close(window);
        const attempt = Symbol();
        this.opening.set(window, attempt);
        let hosts: HostInfo[];
        try {
          ({ hosts } = await this.gate<{ hosts: HostInfo[] }>(auth, "/ragon/v1/control/hosts"));
          if (this.opening.get(window) !== attempt || credentials(home)?.scope !== auth.scope || !remoteSessionsEnabled(home)) {
            throw new Error("The remote connection changed");
          }
        } finally {
          if (this.opening.get(window) === attempt) this.opening.delete(window);
        }
        const host = hosts.find((entry) => entry.server_id === message.device && entry.connected === true);
        if (!host) throw new Error("The paired device is offline");
        const ws = new WebSocket(auth.url.replace(/^https:/, "wss:"), {
          ca: auth.ca, rejectUnauthorized: true, followRedirects: false, handshakeTimeout: TIMEOUT, maxPayload: LIMIT,
          headers: { Authorization: `Bearer ${auth.token}`, "Originator": "desktop",
            "Ragon-Watch": host.server_id, "Ragon-Paired-Client": paired[host.server_id] },
        });
        const connection = new RemoteConnection(ws, { id: host.server_id, name: host.name || host.server_id }, auth,
          (notification) => this.emit(window, { notification }), () => {
            if (this.connections.get(window) === connection) {
              this.connections.delete(window);
              this.emit(window, { closed: true });
            }
          });
        this.connections.set(window, connection);
        try {
          await connection.initialize();
          const result = await connection.request<{ data: unknown[] }>("thread/list", { limit: 50, sortKey: "updated_at" });
          return { device: connection.device, threads: result.data };
        } catch (error) {
          if (this.connections.get(window) === connection) this.close(window);
          throw error;
        }
      }
      case "remote-session/resume":
      case "remote-session/send": {
        const connection = this.connections.get(window);
        if (!connection) throw new Error("Choose a paired device first");
        if (typeof message.thread !== "string" || !THREAD.test(message.thread)) throw new Error("Invalid thread");
        if (message.type === "remote-session/resume") {
          const previous = connection.thread;
          if (previous && previous !== message.thread) await connection.request("thread/unsubscribe", { threadId: previous });
          connection.thread = message.thread;
          try {
            return (await connection.request<{ thread: unknown }>("thread/resume", { threadId: message.thread })).thread;
          } catch (error) {
            connection.thread = null;
            throw error;
          }
        }
        if (connection.thread !== message.thread) throw new Error("Resume this thread first");
        if (typeof message.text !== "string" || !message.text.trim() || message.text.length > 32_000) throw new Error("Enter a message");
        if (message.turn !== null && (typeof message.turn !== "string" || !THREAD.test(message.turn))) throw new Error("Invalid turn");
        const input = [{ type: "text", text: message.text, text_elements: [] }];
        return message.turn === null
          ? connection.request("turn/start", { threadId: message.thread, input })
          : connection.request("turn/steer", { threadId: message.thread, expectedTurnId: message.turn, input });
      }
      default: throw new Error("Unknown remote-session action");
    }
  }
}
