// The desktop's Admin grant lives only in Electron main. The launcher owns the ordinary account
// and reports the gate and verified node id used for sign-in. Reuse that binding and its pin.

import fs from "node:fs";
import path from "node:path";
import { parse } from "smol-toml";

import { signIn, type Requester, type SignInMode, type SignInResult } from "../../shared/login";
import { pinnedHttps, type AdminTarget, type AdminTransport } from "./admin-forward";

// The node's web port. The end-to-end tests name another one (RAGON_E2E_ADMIN_WEB_PORT) because 3100 may be a
// machine's own web server; nothing else sets it.
const WEB_PORT = /^\d{2,5}$/.test(process.env.RAGON_E2E_ADMIN_WEB_PORT ?? "") ? process.env.RAGON_E2E_ADMIN_WEB_PORT! : "3100";
const RAGON_CLAIM = "https://ragon.dev/auth";
const ROLE_CLAIM = "https://api.openai.com/auth";

interface Claims {
  aud?: string;
  sub?: string;
  preferred_username?: string;
  [RAGON_CLAIM]?: { org?: string; sid?: number };
  [ROLE_CLAIM]?: { chatgpt_plan_type?: string };
}

function claims(token: unknown): Claims | null {
  if (typeof token !== "string" || !/^[\w-]+\.[\w-]+\.[\w-]+$/.test(token)) return null;
  try {
    return JSON.parse(Buffer.from(token.split(".")[1], "base64url").toString("utf8"));
  } catch {
    return null;
  }
}

/** Read the configured gate only to check it against the app-server's issuer. */
function configuredGate(home: string | null): string | null {
  if (!home) return null;
  try {
    const backend = parse(fs.readFileSync(path.join(home, "config.toml"), "utf8")).chatgpt_base_url;
    if (typeof backend !== "string") return null;
    const url = new URL(backend);
    if (!["/backend-api", "/backend-api/"].includes(url.pathname) || url.username || url.password || url.search || url.hash) return null;
    return url.origin;
  } catch {
    return null;
  }
}

function isLoopback(gate: URL): boolean {
  return ["localhost", "127.0.0.1", "[::1]"].includes(gate.hostname);
}

function issuerGate(issuer: string | undefined): URL | null {
  if (!issuer) return null;
  try {
    const url = new URL(issuer);
    if (url.protocol !== "https:" && !(isLoopback(url) && url.protocol === "http:")) return null;
    if (url.pathname !== "/" || url.username || url.password || url.search || url.hash) return null;
    return url;
  } catch {
    return null;
  }
}

interface Primary {
  gate: string;
  url: string;
  nodeId: string;
  ca: string;
  user: string;
  subject: string;
  accountSession: number;
}

function readPrimary(home: string, localHome: string, gate: URL, nodeId: string): Primary | null {
  try {
    const auth = JSON.parse(fs.readFileSync(path.join(home, "auth.json"), "utf8"));
    if (auth.version !== 2 || auth.active !== nodeId) return null;
    const identity = claims(auth.entries?.[nodeId]?.tokens?.access_token);
    const account = identity?.[RAGON_CLAIM];
    if (account?.org !== nodeId || typeof account.sid !== "number" || typeof identity?.sub !== "string" ||
        typeof identity.preferred_username !== "string" || identity[ROLE_CLAIM]?.chatgpt_plan_type !== "admin") return null;

    // The local launcher can use loopback HTTP. The web action still needs TLS and uses the
    // machine's own CA, the same fallback the launcher uses for a local node.
    const ca = pinnedCaFrom(home, nodeId) ??
      (isLoopback(gate) ? readCa(path.join(localHome, ".local", "share", "dreamference", "tls", "ca.pem")) : null);
    if (!ca) return null;
    const web = new URL(gate);
    web.protocol = "https:";
    web.port = WEB_PORT;
    return { gate: gate.origin, url: web.origin, nodeId, ca, user: identity.preferred_username, subject: identity.sub, accountSession: account.sid };
  } catch {
    return null;
  }
}

function samePrimary(left: Primary, right: Primary | null): boolean {
  return left.gate === right?.gate && left.url === right.url && left.nodeId === right.nodeId && left.ca === right.ca &&
    left.user === right.user && left.subject === right.subject && left.accountSession === right.accountSession;
}

export class AdminSession {
  private current: { primary: Primary; target: AdminTarget } | null = null;
  private generation = 0;

  constructor(
    private readonly home: () => string | null,
    private readonly localHome: string,
    private readonly transport: AdminTransport = pinnedHttps,
  ) {}

  /** Discard pending grants as well as the current session on a sign-out or node change. */
  clear(): void {
    this.generation += 1;
    this.current = null;
  }

  /** Keep the existing app-server sign-in result. Admin gets its own grant only after success. */
  async signIn(server: Requester, mode: SignInMode, username: string, password: string, newPassword?: string): Promise<SignInResult> {
    const generation = ++this.generation;
    const home = this.home();
    const configured = configuredGate(home);
    const signedIn = await signIn(server, mode, username, password, newPassword);
    if (!signedIn.ok) return signedIn;
    const { issuer, nodeId, ...result } = signedIn;
    if (generation !== this.generation) return result;
    this.current = null;
    const gate = issuerGate(issuer);
    if (result.role !== "admin" || result.mustChangePassword || !home || !gate ||
        !nodeId || !/^[a-z0-9][a-z0-9_-]*$/i.test(nodeId) ||
        home !== this.home() || configured !== gate.origin || configuredGate(home) !== gate.origin) return result;
    const primary = readPrimary(home, this.localHome, gate, nodeId);
    if (!primary || primary.user !== result.username) return result;

    try {
      // The app-server already handled account creation. This is the existing web password grant.
      // `/api/auth/login` is not an Admin route: `ragon web` accepts only the node's own http(s)
      // origin there (auth.rs `origin_ok`), so the sign-in names the node's origin, not `app://-`.
      const body = JSON.stringify({ username, password: newPassword ?? password });
      const reply = await this.transport({
        url: new URL("/api/auth/login", primary.url).href,
        method: "POST",
        ca: primary.ca,
        headers: { Origin: new URL(primary.url).origin, "Content-Type": "application/json", "Content-Length": String(Buffer.byteLength(body)) },
        body,
      });
      if (reply.status !== 200 || generation !== this.generation || home !== this.home() ||
          !samePrimary(primary, this.readPrimary(primary))) return result;
      const token = JSON.parse(reply.body)?.access_token;
      const grant = claims(token);
      if (grant?.aud === "ragon-web" && grant.sub === primary.subject &&
          grant[RAGON_CLAIM]?.org === primary.nodeId && grant[ROLE_CLAIM]?.chatgpt_plan_type === "admin") {
        this.current = { primary, target: { url: primary.url, nodeId: primary.nodeId, token } };
      }
    } catch {
      // Leave Admin disconnected if the pinned web grant is unavailable.
    }
    return result;
  }

  private readPrimary(primary: Primary): Primary | null {
    const home = this.home();
    if (!home || configuredGate(home) !== primary.gate) return null;
    return readPrimary(home, this.localHome, new URL(primary.gate), primary.nodeId);
  }

  async target(): Promise<AdminTarget | null> {
    if (this.current && !samePrimary(this.current.primary, this.readPrimary(this.current.primary))) this.clear();
    return this.current?.target ?? null;
  }

  async caFor(nodeId: string): Promise<string | null> {
    return this.current?.primary.nodeId === nodeId ? this.current.primary.ca : null;
  }
}

/** The pin store's file name for a node id: the same reduction as `pin::path` in the launcher. */
export function pinnedCaPath(home: string, nodeId: string): string {
  const safe = Array.from(nodeId, (c) => (/[A-Za-z0-9\-_.]/.test(c) ? c : "_")).join("").replace(/^\.+|\.+$/g, "");
  return path.join(home, "nodes", safe, "ca.pem");
}

function readCa(file: string): string | null {
  try {
    const pem = fs.readFileSync(file, "utf8");
    return pem.includes("BEGIN CERTIFICATE") ? pem : null;
  } catch {
    return null;
  }
}

/** The pinned CA (PEM) of `nodeId`, or null when the node was never pinned. */
export function pinnedCaFrom(home: string | null, nodeId: string): string | null {
  return home ? readCa(pinnedCaPath(home, nodeId)) : null;
}
