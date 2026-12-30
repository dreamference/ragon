import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import WebSocket from "ws";
import { pinnedHttps } from "./admin-forward";
import { primarySocket } from "./primary-trust";
import { authorityAt, storedSignIn, tokenClaims } from "./stored-sign-in";
import type { Requester } from "../../shared/login";
import type { RemoteControllerAction, RemoteHostAction, RemoteSessionEvent } from "../../shared/remote-sessions";
import { parseToml } from "./toml";

const HOST = /^srv_[a-f0-9]{24}$/;
// The pairing secret the primary mints for one device (`client_token`): private to this computer.
const CLIENT_TOKEN = /^cli_[a-f0-9]{24}\.[\w-]{32,128}$/;
// The relay's manual code alphabet (no I, O, 0 or 1), compared as it compares: case, spaces and dashes aside.
export const PAIRING_CODE = /^[A-HJ-NP-Z2-9]{8}$/i;
const THREAD = /^[a-zA-Z0-9_-]{1,128}$/;
const TIMEOUT = 15_000;
/** How often an open connection looks whether its sign-in is still the one stored. */
const WATCH = 3_000;
const LIMIT = 8 << 20;
type Credentials = { url: string; ca: string; node: string; token: string; scope: string };
type Device = { id: string; name: string };
type HostInfo = { connected: boolean; server_id: string; name: string };

function readPairings(file: string): Record<string, unknown> {
  try {
    const stored: unknown = JSON.parse(fs.readFileSync(file, "utf8"));
    if (!stored || typeof stored !== "object" || Array.isArray(stored)) throw new Error("Expected a devices object");
    return stored as Record<string, unknown>;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return {};
    throw new Error("The paired devices file could not be read", { cause: error });
  }
}

/** The desktop user's release switch as the file has it now. */
export function remoteSessionsEnabled(home: string | null): boolean {
  if (!home) return false;
  try {
    const { features } = parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8"));
    return !!features && typeof features === "object" && "remote_sessions" in features && features.remote_sessions === true;
  } catch {
    return false;
  }
}

function credentials(home: string, localHome: string): Credentials | null {
  const stored = storedSignIn(home);
  const claims = tokenClaims(stored?.bearer);
  if (!stored?.subject || !claims || claims.sub !== stored.subject) return null;
  const { primary, bearer, subject } = stored;
  if ((claims["https://ragon.dev/auth"] as { org?: unknown } | undefined)?.org !== primary.id) return null;
  try {
    const url = new URL(String(claims.iss));
    if (url.protocol !== "https:" || url.pathname !== "/" || url.username || url.password || url.search || url.hash) return null;
    const ca = authorityAt(home, localHome, primary, url);
    // A device paired under another primary, authority or account is not paired here.
    if (!ca) return null;
    return { url: url.origin, ca, node: primary.id, token: bearer, scope: JSON.stringify([url.origin, primary.id, primary.authority, subject]) };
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
  /** It ended because the sign-in it was opened with is no longer the one stored. */
  replaced = false;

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
    private emit: (window: number, event: RemoteSessionEvent) => void,
    private available: boolean,
    private localHome = os.homedir(),
  ) {}

  /** Ends the connections whose sign-in was replaced or signed out, and tells their windows. */
  private endReplaced(): void {
    const home = this.home();
    const now = home ? credentials(home, this.localHome) : null;
    for (const connection of this.connections.values()) {
      if (now?.scope === connection.credentials.scope && now.ca === connection.credentials.ca) continue;
      connection.replaced = true;
      connection.close();
    }
  }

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

  /** The release switch is off: every open connection ends, and its window is told. */
  switchedOff(): void {
    this.opening.clear();
    for (const connection of this.connections.values()) connection.close();
  }

  private paired(stored: Record<string, unknown>, scope: string): Record<string, string> {
    const devices = stored[scope];
    if (devices === undefined) return {};
    if (!devices || typeof devices !== "object" || Array.isArray(devices)) throw new Error("The paired devices file could not be read");
    return Object.fromEntries(Object.entries(devices).filter(
      (entry): entry is [string, string] => HOST.test(entry[0]) && typeof entry[1] === "string" && CLIENT_TOKEN.test(entry[1]),
    ));
  }

  private async gate<T>(auth: Credentials, route: string, params?: object): Promise<T> {
    const body = params === undefined ? null : JSON.stringify(params);
    const reply = await pinnedHttps({
      url: new URL(route, auth.url).href, ca: auth.ca, node: auth.node, method: body === null ? "GET" : "POST", body,
      headers: { Authorization: `Bearer ${auth.token}`, "Originator": "desktop",
        ...(body === null ? {} : { "Content-Type": "application/json", "Content-Length": String(Buffer.byteLength(body)) }) },
      maxBytes: LIMIT,
    });
    if (reply.status !== 200) throw new Error(`The primary refused the remote-session request (${reply.status})`);
    return JSON.parse(reply.body);
  }

  async handle(window: number, message: RemoteControllerAction): Promise<unknown> {
    const home = this.home();
    const enabled = this.available && remoteSessionsEnabled(home);
    if (!enabled) this.switchedOff();
    if (message.action === "controller-status") return enabled;
    if (message.action === "close") return this.close(window);
    if (!enabled || !home) {
      throw new Error("Remote sessions are switched off");
    }
    this.endReplaced();
    const auth = credentials(home, this.localHome);
    if (!auth) {
      throw new Error("Sign in to a primary with a verified certificate to use remote sessions");
    }
    await this.allowed();
    if (this.home() !== home || credentials(home, this.localHome)?.scope !== auth.scope || !remoteSessionsEnabled(home)) {
      this.close(window);
      throw new Error("Remote session settings changed");
    }

    const pairings = path.join(home, "desktop-paired-devices.json");
    switch (message.action) {
      case "claim": {
        const code = typeof message.code === "string" ? message.code.replace(/[\s-]/g, "") : "";
        if (!PAIRING_CODE.test(code)) throw new Error("Enter the code shown on the other computer");
        this.paired(readPairings(pairings), auth.scope);
        const result = await this.gate<{ server_id: string; client_token?: string }>(auth, "/ragon/v1/control/pair/claim", {
          manual_pairing_code: code, display_name: "Ragon desktop", device_type: "desktop",
        });
        if (typeof result?.server_id !== "string" || !HOST.test(result.server_id)) throw new Error("The primary did not return a pairing");
        // Only a desktop host is paired by device: the primary mints no secret for any other kind.
        if (typeof result.client_token !== "string" || !CLIENT_TOKEN.test(result.client_token)) {
          throw new Error("That code is not from a computer running the desktop app");
        }
        const stored = readPairings(pairings);
        const paired = this.paired(stored, auth.scope);
        const temp = `${pairings}.${randomUUID()}.tmp`;
        try {
          fs.writeFileSync(temp, JSON.stringify({
            ...stored, [auth.scope]: { ...paired, [result.server_id]: result.client_token },
          }), { mode: 0o600, flag: "wx" });
          fs.renameSync(temp, pairings);
        } catch {
          fs.rmSync(temp, { force: true });
          throw new Error("The pairing could not be saved");
        }
        return null;
      }
      case "devices": {
        const { hosts } = await this.gate<{ hosts: HostInfo[] }>(auth, "/ragon/v1/control/hosts");
        const paired = this.paired(readPairings(pairings), auth.scope);
        return hosts.filter((host) => host.connected === true && Object.hasOwn(paired, host.server_id)).map(
          (host): Device => ({ id: host.server_id, name: typeof host.name === "string" && host.name ? host.name : host.server_id }),
        );
      }
      case "open": {
        const paired = this.paired(readPairings(pairings), auth.scope);
        if (typeof message.device !== "string" || !Object.hasOwn(paired, message.device)) throw new Error("Pair this device first");
        this.close(window);
        const attempt = Symbol();
        this.opening.set(window, attempt);
        // Another window action, account or switch may have overtaken this one while it waited.
        const current = () => {
          if (this.opening.get(window) !== attempt || credentials(home, this.localHome)?.scope !== auth.scope || !remoteSessionsEnabled(home)) {
            throw new Error("The remote connection changed");
          }
        };
        let host: HostInfo | undefined;
        let link: ReturnType<typeof primarySocket>["socket"];
        try {
          const { hosts } = await this.gate<{ hosts: HostInfo[] }>(auth, "/ragon/v1/control/hosts");
          current();
          host = hosts.find((entry) => entry.server_id === message.device && entry.connected === true);
          if (!host) throw new Error("The paired device is offline");
          // The upgrade carries the token and the device's secret: the primary proves itself first.
          const { socket, proven } = primarySocket(new URL(auth.url), auth);
          const timer = setTimeout(() => socket.destroy(), TIMEOUT);
          await proven.finally(() => clearTimeout(timer));
          link = socket;
          try {
            current();
          } catch (error) {
            link.destroy();
            throw error;
          }
        } finally {
          if (this.opening.get(window) === attempt) this.opening.delete(window);
        }
        const ws = new WebSocket(auth.url.replace(/^https:/, "wss:"), {
          createConnection: () => link, followRedirects: false, maxPayload: LIMIT,
          // The device secret alone names the host; a `Ragon-Watch` beside it is refused.
          headers: { Authorization: `Bearer ${auth.token}`, "Originator": "desktop",
            "Ragon-Paired-Client": paired[host.server_id] },
        });
        // `handshakeTimeout` has no effect on a socket that is handed in.
        const upgrade = setTimeout(() => ws.terminate(), TIMEOUT);
        for (const event of ["open", "close"]) ws.once(event, () => clearTimeout(upgrade));
        const connection = new RemoteConnection(ws, { id: host.server_id, name: host.name || host.server_id }, auth,
          (notification) => this.emit(window, { notification }), () => {
            clearInterval(watch);
            if (this.connections.get(window) === connection) {
              this.connections.delete(window);
              this.emit(window, connection.replaced ? { closed: true, replaced: true } : { closed: true });
            }
          });
        this.connections.set(window, connection);
        const watch = setInterval(() => this.endReplaced(), WATCH);
        try {
          await connection.initialize();
          const result = await connection.request<{ data: unknown[] }>("thread/list", { limit: 50, sortKey: "updated_at" });
          return { device: connection.device, threads: result.data };
        } catch (error) {
          if (this.connections.get(window) === connection) this.close(window);
          throw error;
        }
      }
      case "resume":
      case "send": {
        const connection = this.connections.get(window);
        if (!connection) throw new Error("Choose a paired device first");
        if (typeof message.thread !== "string" || !THREAD.test(message.thread)) throw new Error("Invalid thread");
        if (message.action === "resume") {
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

function identifier(value: string): string {
  if (typeof value !== "string" || !/^[\w-]{1,256}$/.test(value)) throw new Error("Invalid remote session identifier.");
  return value;
}

/** One `remoteControl/*` request to this computer's own app-server; throws what it refused with. */
export async function remoteHostRequest(server: Requester, method: string, params: object = {}): Promise<unknown> {
  const reply = await server.request(`remoteControl/${method}`, params) as { result?: unknown; error?: { message?: string } } | null;
  if (reply?.error || reply?.result === undefined) throw new Error(reply?.error?.message || "The remote session request failed.");
  return reply.result;
}

/** Desktop-only requests. The shared renderer and web policy still refuse remoteControl/*. */
export async function remoteSessionsRequest(server: Requester, enabled: boolean, action: RemoteHostAction): Promise<unknown> {
  if (!enabled) {
    if (action.action === "status") return null;
    throw new Error("Remote sessions are switched off.");
  }

  const request = (method: string, params?: object) => remoteHostRequest(server, method, params);

  switch (action.action) {
    case "status": return request("status/read");
    case "enable": return request("enable");
    case "disable": return request("disable");
    case "pair": return request("pairing/start", { manualCode: true });
    case "pair-status": return request("pairing/status", { manualPairingCode: identifier(action.code) });
    case "clients": {
      if (action.cursor !== null && (typeof action.cursor !== "string" || action.cursor.length > 256)) throw new Error("Invalid remote session cursor.");
      return request("client/list", { environmentId: identifier(action.environmentId), cursor: action.cursor, limit: 100 });
    }
    case "revoke": return request("client/revoke", { environmentId: identifier(action.environmentId), clientId: identifier(action.clientId) });
    default: throw new Error("Unknown remote sessions action.");
  }
}

const CONTROLLER_ACTIONS = new Set(["controller-status", "devices", "close", "claim", "open", "resume", "send"]);

export function isControllerAction<T extends RemoteHostAction | RemoteControllerAction>(message: T): message is T & RemoteControllerAction {
  return CONTROLLER_ACTIONS.has(message.action);
}
