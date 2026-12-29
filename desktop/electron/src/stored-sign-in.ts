// The home's one sign-in as the launcher keeps it: `auth.json` counts only with the record of the primary
// it belongs to (`primary.json`). An older file, a damaged one or one without that record is signed out
// (the launcher's rule, ragon-rs/primary-store/src/lib.rs). What is sent to that primary is sent only to
// a server that proves itself by an authority the record names.

import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { isDoor } from "./primary-trust";

const RAGON_CLAIM = "https://ragon.dev/auth";
const HASH = /^[0-9a-f]{64}$/i;
const NODE_ID = /^[a-z0-9][a-z0-9_-]*$/i;
/** What only a sign-in that is not one of a primary's has. */
const FOREIGN = ["agent_identity", "personal_access_token", "bedrock_api_key", "bedrock_access_keys"];

/** The primary this computer is signed in to, as its record names it. */
export interface BoundPrimary {
  id: string;
  /** The SHA-256 of the authority the person confirmed: the cluster's, or the machine's where it has no cluster. */
  authority: string;
  /** The SHA-256 of what the primary's own machine shows at its model port and web page, where that is another. */
  machine: string | null;
}

export interface StoredSignIn {
  primary: BoundPrimary;
  /** What is sent as the bearer: the account's access token, or the key. */
  bearer: string;
  /** Whose account it is; null for a key. */
  subject: string | null;
}

type Fields = Record<string, unknown>;

function text(file: string): string | null {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return null;
  }
}

function object(json: string | null): Fields | null {
  try {
    const value: unknown = JSON.parse(json ?? "null");
    return typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Fields) : null;
  } catch {
    return null;
  }
}

/** The claims of a token, unchecked; null when it is none. */
export function tokenClaims(token: unknown): Fields | null {
  if (typeof token !== "string" || !/^[\w-]+\.[\w-]+\.[\w-]+$/.test(token)) return null;
  return object(Buffer.from(token.split(".")[1], "base64url").toString("utf8"));
}

const filled = (value: unknown): string | null => (typeof value === "string" && value !== "" ? value : null);

function recordOf(record: Fields | null): BoundPrimary | null {
  if (!record) return null;
  const id = filled(record.primary_id), authority = filled(record.authority_sha256), machine = record.machine_sha256 ?? null;
  if (!id || !NODE_ID.test(id) || !authority || !HASH.test(authority)) return null;
  if (machine !== null && (typeof machine !== "string" || !HASH.test(machine))) return null;
  return { id, authority: authority.toLowerCase(), machine: machine?.toLowerCase() ?? null };
}

/** The record alone: whom this computer belongs to, signed in or not. It holds no secret. */
export function boundPrimary(home: string | null): BoundPrimary | null {
  return home ? recordOf(object(text(path.join(home, "primary.json")))) : null;
}

/** Whether a record is there that names no primary: such a computer trusts nobody until it signs in again. */
export function recordDamaged(home: string | null): boolean {
  if (!home || boundPrimary(home)) return false;
  try {
    fs.lstatSync(path.join(home, "primary.json"));
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code !== "ENOENT";
  }
}

/** The sign-in of the primary in the record; null means signed out. */
export function storedSignIn(home: string | null): StoredSignIn | null {
  if (!home) return null;
  const file = path.join(home, "primary.json");
  const before = text(file);
  const document = object(text(path.join(home, "auth.json")));
  // A replacement writes both files: what was read across one belongs to nobody.
  if (before === null || before !== text(file) || !document) return null;
  const record = object(before);
  const primary = recordOf(record);
  if (!record || !primary || "version" in document || FOREIGN.some((name) => (document[name] ?? null) !== null)) return null;
  const mode = document.auth_mode ?? null, key = document.OPENAI_API_KEY ?? null, tokens = document.tokens ?? null;
  if (record.kind === "key" && tokens === null && (mode === null || mode === "apikey")) {
    const mark = typeof key === "string" && key.trim() !== "" && createHash("sha256").update(`ragon api key\0${key}`).digest("hex").slice(0, 32);
    return mark && mark === record.key_mark ? { primary, bearer: key as string, subject: null } : null;
  }
  if (record.kind !== "account" || (record.key_mark ?? null) !== null || key !== null || typeof tokens !== "object" || tokens === null) return null;
  if (mode !== null && mode !== "chatgpt") return null;
  const { access_token: access, id_token: identity } = tokens as Fields;
  const claims = tokenClaims(identity);
  const bearer = filled(access), subject = filled(claims?.sub);
  const org = (claims?.[RAGON_CLAIM] as Fields | undefined)?.org;
  return bearer && subject && org === primary.id ? { primary, bearer, subject } : null;
}

/** The folder of a node id in the pin store: the same reduction as `pin::path` in the launcher. */
function pinFolder(home: string, nodeId: string): string {
  const safe = Array.from(nodeId, (c) => (/[A-Za-z0-9\-_.]/.test(c) ? c : "_")).join("").replace(/^\.+|\.+$/g, "");
  return path.join(home, "nodes", safe);
}

/** The certificate in `file` whose SHA-256 is `hash`, or begins with it (PEM), whatever else the file holds. */
function certificate(file: string, hash: string): string | null {
  for (const [pem, body] of text(file)?.matchAll(/-----BEGIN CERTIFICATE-----([\s\S]*?)-----END CERTIFICATE-----/g) ?? []) {
    if (createHash("sha256").update(Buffer.from(body, "base64")).digest("hex").startsWith(hash)) return `${pem}\n`;
  }
  return null;
}

function isLoopback(url: URL): boolean {
  return /^(localhost|127(\.\d+){3}|\[::1\])$/.test(url.hostname);
}

/**
 * The authority (PEM) that `primary` has to show at `url`: at its door the one the person confirmed, at
 * its model port and web page its machine's. A kept file counts only when it is that very certificate;
 * null means there is nothing to prove the primary by, and nothing may be sent.
 */
export function authorityAt(home: string, localHome: string, primary: BoundPrimary, url: URL): string | null {
  const hash = isDoor(url) ? primary.authority : (primary.machine ?? primary.authority);
  const pins = pinFolder(home, primary.id);
  const files = [path.join(home, "authorities", `${hash}.pem`), ...["ca.pem", "door-ca.pem", "machine-ca.pem"].map((file) => path.join(pins, file))];
  // On the primary itself its own gate made the certificate.
  if (isLoopback(url)) files.push(ownAuthority(localHome));
  for (const file of files) {
    const pem = certificate(file, hash);
    if (pem) return pem;
  }
  return null;
}

/**
 * The authority (PEM) with the fingerprint a person confirmed for this run, as the launcher takes it: all
 * 64 hex digits, or the 20 that `ragon login` shows. Looked for in the file they name, among the
 * authorities this computer kept, and on loopback in this machine's own gate.
 */
export function confirmedAuthority(home: string | null, localHome: string, url: URL, fingerprint: string, named: string | undefined): string | null {
  const hash = fingerprint.trim().replace(/[:-]/g, "").toLowerCase();
  if (!/^(?:[0-9a-f]{20}|[0-9a-f]{64})$/.test(hash)) return null;
  const files = named ? [named] : [];
  if (home) {
    const kept = path.join(home, "authorities"), nodes = path.join(home, "nodes");
    files.push(...entries(kept).filter((file) => file.endsWith(".pem")).map((file) => path.join(kept, file)));
    for (const node of entries(nodes)) files.push(...["ca.pem", "door-ca.pem", "machine-ca.pem"].map((file) => path.join(nodes, node, file)));
  }
  if (isLoopback(url)) files.push(ownAuthority(localHome));
  for (const file of files) {
    const pem = certificate(file, hash);
    if (pem) return pem;
  }
  return null;
}

function entries(folder: string): string[] {
  try {
    return fs.readdirSync(folder);
  } catch {
    return [];
  }
}

/** Where this machine's own gate keeps its authority. */
export function ownAuthority(localHome: string): string {
  return path.join(localHome, ".local", "share", "dreamference", "tls", "ca.pem");
}
