// The desktop's Admin grant lives only in Electron main. The launcher owns the ordinary account
// and reports the gate and verified node id used for sign-in. Reuse that binding and its pin.

import { createHmac, randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { signIn, type Requester, type SignInMode, type SignInResult } from "../../shared/login";
import { pinnedHttps, type AdminTarget, type AdminTransport } from "./admin-forward";
import { isDoor } from "./primary-trust";
import { parseToml } from "./toml";

// The node's web port. The end-to-end tests name another one (RAGON_E2E_ADMIN_WEB_PORT) because 3100 may be a
// machine's own web server; nothing else sets it.
const WEB_PORT = /^\d{2,5}$/.test(process.env.RAGON_E2E_ADMIN_WEB_PORT ?? "") ? process.env.RAGON_E2E_ADMIN_WEB_PORT! : "3100";
const CAUSE_CODE = /^[A-Z][A-Z0-9_]{1,63}$/;
const RAGON_CLAIM = "https://ragon.dev/auth";
const ROLE_CLAIM = "https://api.openai.com/auth";

/**
 * What the password asked for on the Admin page came to: the page says which, never the server's words.
 * `seconds`: how long the server checks no other password, 0 for not at all.
 */
export type AdminSignInResult = { ok: true } | { ok: false; reason: "changed" }
  // `cause`: a code or an HTTP status, so that "could not connect" can be looked into. No address, key or token.
  | { ok: false; reason: "unreachable"; cause: string } | { ok: false; reason: "password" | "limited"; seconds: number };

/** "unknown": the node did not say whether the account has a password, so nothing is asked for. */
export type AdminWants = "password" | "company" | "unknown" | null;

/**
 * One look at the launcher's files. `binding` stands for the node, account and session it found, an
 * opaque value made anew in each run of the app; the page hands it back with the password, which goes
 * nowhere else. `account` and `node` are the names of that same account and node, for the page to show.
 */
export type AdminState = { wants: null } | { wants: Exclude<AdminWants, null>; binding: string; account: string; node: string };

interface Claims {
  aud?: string;
  exp?: number;
  sub?: string;
  preferred_username?: string;
  [RAGON_CLAIM]?: { org?: string; sid?: number; primary_name?: string };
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
export function configuredGate(home: string | null): string | null {
  if (!home) return null;
  try {
    const backend = parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8")).chatgpt_base_url;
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

/** The primary with what only one question needs of the same read: the gate's authority, the launcher's bearer and the node's name. */
interface Snapshot extends Primary {
  gateCa: string;
  bearer: string;
  nodeName: string;
}

function readPrimary(home: string, localHome: string, gate: URL, nodeId: string): Snapshot | null {
  try {
    const auth = JSON.parse(fs.readFileSync(path.join(home, "auth.json"), "utf8"));
    if (auth.version !== 2 || auth.active !== nodeId) return null;
    const bearer = auth.entries?.[nodeId]?.tokens?.access_token;
    const identity = claims(bearer);
    const account = identity?.[RAGON_CLAIM];
    if (account?.org !== nodeId || typeof account.sid !== "number" || typeof identity?.sub !== "string" ||
        typeof identity.preferred_username !== "string" || identity[ROLE_CLAIM]?.chatgpt_plan_type !== "admin") return null;

    // The local launcher can use loopback HTTP. The web action still needs TLS and uses the
    // machine's own CA, the same fallback the launcher uses for a local node.
    const own = isLoopback(gate) ? readCa(path.join(localHome, ".local", "share", "dreamference", "tls", "ca.pem")) : null;
    const ca = machineCaFrom(home, nodeId) ?? own;
    const gateCa = gateCaFrom(home, nodeId, gate) ?? own;
    if (!ca || !gateCa) return null;
    const web = new URL(gate);
    web.protocol = "https:";
    web.port = WEB_PORT;
    return {
      gate: gate.origin, url: web.origin, nodeId, ca, user: identity.preferred_username, subject: identity.sub, accountSession: account.sid,
      gateCa, bearer, nodeName: account.primary_name || gate.hostname,
    };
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
  private readonly bindingKey = randomBytes(32);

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

    // After a temporary password was replaced, the node knows only the new one.
    await this.webGrant(primary, home, newPassword ?? password, generation);
    return result;
  }

  /**
   * What Admin lacks when the app holds an administrator's sign-in on a pinned primary but no grant:
   * the password, not typed in this run (a restart, or a sign-in in the terminal), or nothing the
   * person could type ("company"). Null when it lacks something else.
   */
  async state(): Promise<AdminState> {
    const asked = (await this.target()) ? null : this.signedInPrimary();
    if (!asked) return { wants: null };
    const wants = await this.signInMethod(asked);
    // The launcher may have changed its files while the node answered: then the answer is about nobody signed in now.
    const now = this.signedInPrimary();
    const same = samePrimary(asked, now) && asked.bearer === now?.bearer && asked.nodeName === now.nodeName;
    return { wants: same ? wants : "unknown", binding: this.binding(asked), account: asked.user, node: asked.nodeName };
  }

  /** The same value for as long as the node, its pin, the account and its session stay the same. */
  private binding(primary: Primary): string {
    const { gate, url, nodeId, ca, user, subject, accountSession } = primary;
    return createHmac("sha256", this.bindingKey).update(JSON.stringify([gate, url, nodeId, ca, user, subject, accountSession])).digest("hex");
  }

  /** What the node says the account signs in with. Only its 200 answer says anything. */
  private async signInMethod(primary: Snapshot): Promise<"password" | "company" | "unknown"> {
    try {
      const url = new URL("/ragon/v1/users/me/sign-in-methods", primary.gate);
      // The gate answers TLS on the same port where the launcher may use loopback HTTP.
      url.protocol = "https:";
      const reply = await this.transport({
        url: url.href, method: "GET", ca: primary.gateCa, node: primary.nodeId, body: null,
        headers: { Authorization: `Bearer ${primary.bearer}`, Accept: "application/json" },
      });
      if (reply.status !== 200) return "unknown";
      const methods = JSON.parse(reply.body);
      if (methods?.password === true) return "password";
      return methods?.password === false && typeof methods.company === "object" && methods.company !== null ? "company" : "unknown";
    } catch {
      return "unknown";
    }
  }

  /**
   * Admin's own grant for the account that is signed in already; the ordinary sign-in stays as it is.
   * `binding` is the one `state` gave with the question: when another node, account or session is
   * active by now, the password was typed for that one and is not sent.
   */
  async adminSignIn(password: string, binding: string): Promise<AdminSignInResult> {
    const generation = ++this.generation;
    const home = this.home();
    const primary = this.signedInPrimary();
    if (!home || !primary) return { ok: false, reason: "unreachable", cause: "NO_SIGNED_IN_PRIMARY" };
    if (this.binding(primary) !== binding) return { ok: false, reason: "changed" };
    return this.webGrant(primary, home, password, generation);
  }

  /** The primary and the administrator the launcher's own files name now. */
  private signedInPrimary(): Snapshot | null {
    const home = this.home();
    const gate = issuerGate(configuredGate(home) ?? undefined);
    if (!home || !gate) return null;
    try {
      const { active } = JSON.parse(fs.readFileSync(path.join(home, "auth.json"), "utf8"));
      if (typeof active !== "string" || !/^[a-z0-9][a-z0-9_-]*$/i.test(active)) return null;
      return readPrimary(home, this.localHome, gate, active);
    } catch {
      return null;
    }
  }

  /** The web password grant, over the primary's pin. It is kept in memory only, and not when a later call or sign-out overtook it. */
  private async webGrant(primary: Primary, home: string, password: string, generation: number): Promise<AdminSignInResult> {
    try {
      // The app-server already handled account creation. This is the existing web password grant.
      // `/api/auth/login` is not an Admin route: `ragon web` accepts only the node's own http(s)
      // origin there (auth.rs `origin_ok`), so the sign-in names the node's origin, not `app://-`.
      const body = JSON.stringify({ username: primary.user, password });
      const reply = await this.transport({
        url: new URL("/api/auth/login", primary.url).href,
        method: "POST",
        ca: primary.ca,
        node: primary.nodeId,
        headers: { Origin: new URL(primary.url).origin, "Content-Type": "application/json", "Content-Length": String(Buffer.byteLength(body)) },
        body,
      });
      // Every wrong password comes back with a wait: 1, 2, 4 ... seconds, 15 minutes at the tenth. Until it is
      // over the accounts service refuses the right one as well. From a minute on it is a lock to the person.
      const seconds = Number(reply.headers?.["retry-after"]) || 0;
      if (reply.status === 429) return { ok: false, reason: "limited", seconds: seconds || 60 };
      if ([400, 401, 403].includes(reply.status)) return { ok: false, reason: seconds < 60 ? "password" : "limited", seconds };
      if (reply.status !== 200) return { ok: false, reason: "unreachable", cause: `HTTP ${Number(reply.status)}` };
      if (generation !== this.generation || home !== this.home() || !samePrimary(primary, this.readPrimary(primary))) {
        return { ok: false, reason: "unreachable", cause: "SIGN_IN_CHANGED" };
      }
      let token = "";
      try {
        token = JSON.parse(reply.body)?.access_token;
      } catch {
        // Not an answer of the login route: no grant in it.
      }
      const grant = claims(token);
      if (grant?.aud === "ragon-web" && grant.sub === primary.subject &&
          grant[RAGON_CLAIM]?.org === primary.nodeId && grant[ROLE_CLAIM]?.chatgpt_plan_type === "admin") {
        this.current = { primary, target: { url: primary.url, nodeId: primary.nodeId, token } };
        return { ok: true };
      }
    } catch (error) {
      // Leave Admin disconnected if the pinned web grant is unavailable, and keep why.
      const code = (error as NodeJS.ErrnoException)?.code;
      return { ok: false, reason: "unreachable", cause: typeof code === "string" && CAUSE_CODE.test(code) ? code : "NO_ANSWER" };
    }
    return { ok: false, reason: "unreachable", cause: "NO_ADMIN_GRANT" };
  }

  private readPrimary(primary: Primary): Primary | null {
    const home = this.home();
    if (!home || configuredGate(home) !== primary.gate) return null;
    return readPrimary(home, this.localHome, new URL(primary.gate), primary.nodeId);
  }

  async target(): Promise<AdminTarget | null> {
    const ends = this.current && claims(this.current.target.token)?.exp;
    // A grant that ran out opens nothing: Admin asks for the password again.
    if (typeof ends === "number" && ends * 1000 <= Date.now()) this.current = null;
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

/** A certificate the launcher keeps beside the pin, proven by it: it counts only while there is a pin. */
function besidePin(home: string, nodeId: string, file: string): string | null {
  const pin = pinnedCaFrom(home, nodeId);
  return pin && (readCa(path.join(path.dirname(pinnedCaPath(home, nodeId)), file)) ?? pin);
}

/**
 * What the node's own machine shows at its web page and its model port (`pin::of_machine` in the launcher):
 * its own authority where the pin is the cluster's, because the primary was first met at its door.
 */
export function machineCaFrom(home: string, nodeId: string): string | null {
  return besidePin(home, nodeId, "machine-ca.pem");
}

/** What the primary shows at `gate` (`pin::path_at` in the launcher): the cluster's authority at its door, else its machine's. */
export function gateCaFrom(home: string, nodeId: string, gate: URL): string | null {
  return isDoor(gate) ? besidePin(home, nodeId, "door-ca.pem") : machineCaFrom(home, nodeId);
}
