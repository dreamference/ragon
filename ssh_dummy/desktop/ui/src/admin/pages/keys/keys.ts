import { en } from "../../english";
import { formatEpochUtc } from "../accounts/accounts";
import type { Action, AdminTransport, Inputs, NodeInfo, Request } from "../../transport";
import { keysText } from "./english";

export const CERT_SERVICE_ORDER = [
  "model_gate_ca",
  "model_gate",
  "overlay_ca",
  "remote_control_plane",
  "remote_relay",
] as const;

export type CertServiceId = typeof CERT_SERVICE_ORDER[number];
export type CertState = "available" | "not_configured" | "unavailable";
export type CertEvidence =
  | "local_trust_anchor"
  | "configured_listener_file"
  | "locally_issued"
  | "last_verified_push";
export type CertExpiryStatus = "ok" | "expiring_soon" | "expired";

export const EXPIRY_WARNING_DAYS = 30;
const EXPIRY_WARNING_MS = EXPIRY_WARNING_DAYS * 86_400_000;

const HEX_64_RE = /^[0-9a-f]{64}$/;
const HEX_32_RE = /^[0-9a-f]{32}$/;
const KEY_SELECTOR_RE = /^[0-9a-f]{32}:[0-9a-f]{32}$/;
const ADMIN_KEY_NAME_RE = /^[a-z0-9][a-z0-9-]{0,62}$/;
const SAFE_USERNAME_RE = /^[A-Za-z0-9._-]{1,32}$/;
const UTC_ISO_RE = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,6})?(?:Z|\+00:00)$/;
const SECRET_IN_LABEL_RE =
  /sk-ragon-[A-Za-z0-9_-]{20,}|[0-9a-fA-F]{64}|Bearer\s+\S+|-----BEGIN[^\n]*|[\\/@]|[\u0000-\u001f\u007f-\u009f]/g;

const VALID_CERT_STATES = new Set<string>(["available", "not_configured", "unavailable"]);
const VALID_CERT_EVIDENCE = new Set<string>([
  "local_trust_anchor",
  "configured_listener_file",
  "locally_issued",
  "last_verified_push",
]);
const VALID_CERT_REASONS = new Set<string>(Object.keys(keysText.reasons));

export interface CertificateEntry {
  nodeId: string;
  service: CertServiceId;
  state: CertState;
  evidence: CertEvidence | null;
  expiresAt: string | null;
  fingerprint: string | null;
  issuerFingerprint: string | null;
  reason: keyof typeof keysText.reasons | null;
  renewable: false;
  revocable: false;
  servesWebListener: boolean;
}

/** What a key used on one UTC day, as the node's gate counted it. */
export interface KeyUsageDay {
  day: string;
  requests: number;
  inputTokens: number;
  outputTokens: number;
}

export interface KeysRegularEntry {
  /** Absent on a node that does not count it. */
  usage?: KeyUsageDay[];
  selector: string | null;
  accountId: string;
  username: string;
  keyId: string;
  name: string;
  created: number | null;
  lastUse: number | null;
  revokedAt: number | null;
  status: "active" | "revoked";
  revocable: boolean;
}

export interface AdminKeyEntry {
  id: string;
  key: string;
  name: string;
  accountId: string;
  username: string;
  actions: string[];
  created: number | null;
  expires: number | null;
  lastUse: number | null;
  revocable: boolean;
}

export interface KeysInventorySnapshot {
  nodeId: string | null;
  certificatesUnavailable: boolean;
  certificatesReason: string | null;
  certificates: CertificateEntry[];
  regularKeys: KeysRegularEntry[];
  regularKeysUnavailable: boolean;
  adminKeys: AdminKeyEntry[];
  adminKeysUnavailable: boolean;
}

export interface MockCertOverride {
  service: CertServiceId;
  state?: CertState;
  evidence?: CertEvidence;
  expiresAt?: string;
  fingerprint?: string;
  issuerFingerprint?: string;
  reason?: keyof typeof keysText.reasons;
  servesWebListener?: boolean;
}

export interface MockKeysNode {
  reportedNodeId?: string | null;
  certificatesUnavailable?: boolean;
  certificatesReason?: string;
  certificates?: MockCertOverride[];
}

export interface MockKeysState {
  nodes?: Record<string, MockKeysNode>;
  regularKeys?: KeysRegularEntry[];
  regularKeysUnavailable?: boolean;
  adminKeys?: AdminKeyEntry[];
  adminKeysUnavailable?: boolean;
}

export const ADMIN_KEY_MINT = "admin.key.mint";
export const ADMIN_KEY_SCOPES = ["read", "operate", "admin"] as const;
export type AdminKeyScope = typeof ADMIN_KEY_SCOPES[number];

const KEYS_ACTION_IDS = new Set([
  "cert.list",
  "cert.renew",
  "cert.revoke",
  "admin.key.list",
  "admin.key.revoke",
  ADMIN_KEY_MINT,
]);

export function isKeysActionId(actionId: string): boolean {
  return KEYS_ACTION_IDS.has(actionId);
}

export const keysActions: Action[] = [
  {
    id: "cert.list",
    area: "keys",
    get label() { return keysText.certListLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(keysText.certListLabel, node),
    command: () => "",
  },
  {
    id: "admin.key.list",
    area: "keys",
    get label() { return keysText.adminKeyListLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(keysText.adminKeyListLabel, node),
    command: () => "",
  },
  {
    id: "admin.key.revoke",
    area: "keys",
    get label() { return keysText.adminKeyRevokeLabel; },
    risk: "change",
    inputs: { key: { get label() { return keysText.adminKeyField; }, kind: "pick:admin.keys" } },
    effect: (node, inputs) => keysText.revokeAdminEffect(String(inputs.key ?? ""), node),
    command: () => "",
  },
];

export const adminKeyMintAction: Action = {
  id: ADMIN_KEY_MINT,
  area: "keys",
  get label() { return keysText.mintLabel; },
  risk: "danger",
  inputs: {
    name: { get label() { return keysText.adminKeyField; }, kind: "name" },
    scope: { get label() { return keysText.mintScope; }, kind: [...ADMIN_KEY_SCOPES] },
    actions: { get label() { return keysText.mintActions; }, kind: "list:action" },
    expires: { get label() { return keysText.mintExpiry; }, kind: "duration:90d" },
  },
  effect: (node, inputs) => keysText.mintEffect(String(inputs.name ?? ""), node),
  command: () => "",
};

export const mockKeysStopAction: Action = {
  id: "node.user.stop",
  area: "keys",
  get label() { return keysText.stopRegularKeyLabel; },
  risk: "risky",
  inputs: {
    name: { get label() { return en.name; }, kind: "pick:node.user.list" },
    device: { get label() { return keysText.deviceField; }, kind: "pick:node.user.devices?" },
    key: { get label() { return keysText.revokeRegularButton; }, kind: "pick:node.user.keys?" },
    session: { get label() { return keysText.sessionField; }, kind: "pick:node.user.sessions?" },
  },
  effect: (node, inputs) =>
    keysText.revokeRegularEffect(String(inputs.key ?? ""), String(inputs.name ?? ""), node),
  command: () => "",
};

/** Adds a help entry that reads its text when asked, so a language switch shows at once. */
function lazyHelp(table: Record<string, string>, key: string, read: () => string): void {
  if (key in table) return;
  Object.defineProperty(table, key, { get: read, enumerable: true, configurable: true });
}

export function registerKeysHelp(target: {
  actionHelp: Record<string, string>;
  fieldHelp: Record<string, string>;
}): void {
  lazyHelp(target.actionHelp, "cert.list", () => keysText.certListHelp);
  lazyHelp(target.actionHelp, "cert.renew", () => keysText.certRenewHelp);
  lazyHelp(target.actionHelp, "cert.revoke", () => keysText.certRevokeHelp);
  lazyHelp(target.fieldHelp, "cert.renew.cert", () => keysText.certFieldHelp);
  lazyHelp(target.fieldHelp, "cert.revoke.cert", () => keysText.certFieldHelp);
  lazyHelp(target.actionHelp, "admin.key.list", () => keysText.adminKeyListHelp);
  lazyHelp(target.actionHelp, "admin.key.revoke", () => keysText.adminKeyRevokeHelp);
  lazyHelp(target.fieldHelp, "admin.key.revoke.key", () => keysText.adminKeyFieldHelp);
  lazyHelp(target.actionHelp, ADMIN_KEY_MINT, () => keysText.mintHelp);
  lazyHelp(target.fieldHelp, `${ADMIN_KEY_MINT}.name`, () => keysText.mintNameHelp);
  lazyHelp(target.fieldHelp, `${ADMIN_KEY_MINT}.scope`, () => keysText.mintScopeHelp);
  lazyHelp(target.fieldHelp, `${ADMIN_KEY_MINT}.actions`, () => keysText.mintActionsHelp);
  lazyHelp(target.fieldHelp, `${ADMIN_KEY_MINT}.expires`, () => keysText.mintExpiresHelp);
  lazyHelp(target.actionHelp, "node.user.stop", () => keysText.userStopHelp);
  lazyHelp(target.fieldHelp, "node.user.stop.name", () => keysText.userStopNameHelp);
  lazyHelp(target.fieldHelp, "node.user.stop.device", () => keysText.userStopDeviceHelp);
  lazyHelp(target.fieldHelp, "node.user.stop.key", () => keysText.userStopKeyHelp);
  lazyHelp(target.fieldHelp, "node.user.stop.session", () => keysText.userStopSessionHelp);
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const finiteTimestamp = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;

export function sanitizeKeyDisplayName(raw: string): string {
  return raw.replace(SECRET_IN_LABEL_RE, "[redacted]").slice(0, 128);
}

const pad2 = (n: number): string => String(n).padStart(2, "0");

/** Formats a validated ISO-8601 UTC timestamp string as `YYYY-MM-DD HH:MM UTC`. */
export function formatIsoUtc(iso: string | null | undefined): string {
  if (!iso || !UTC_ISO_RE.test(iso)) return "—";
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return "—";
  const d = new Date(ms);
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())} ${pad2(d.getUTCHours())}:${pad2(d.getUTCMinutes())} UTC`;
}

export { formatEpochUtc };

/** Classifies a certificate's UTC expiry timestamp against `nowMs` (30-day warning window). */
export function classifyCertificateExpiry(
  expiresAt: string | null | undefined,
  nowMs = Date.now(),
): CertExpiryStatus {
  if (!expiresAt || !UTC_ISO_RE.test(expiresAt)) return "ok";
  const expiryMs = Date.parse(expiresAt);
  if (!Number.isFinite(expiryMs)) return "ok";
  if (expiryMs <= nowMs) return "expired";
  if (expiryMs - nowMs <= EXPIRY_WARNING_MS) return "expiring_soon";
  return "ok";
}

function parseCertificateRow(
  raw: unknown,
  expectedNodeId: string,
): CertificateEntry | null {
  if (!isRecord(raw)) return null;
  const rowNode = typeof raw.nodeId === "string"
    ? raw.nodeId
    : typeof raw.node_id === "string"
      ? raw.node_id
      : null;
  if (!rowNode || rowNode.toLowerCase() !== expectedNodeId.toLowerCase()) {
    return null;
  }
  if (
    typeof raw.service !== "string"
    || !(CERT_SERVICE_ORDER as readonly string[]).includes(raw.service)
    || typeof raw.state !== "string"
    || !VALID_CERT_STATES.has(raw.state)
  ) {
    return null;
  }
  const service = raw.service as CertServiceId;
  const state = raw.state as CertState;
  if (state === "available") {
    const evidence = typeof raw.evidence === "string" && VALID_CERT_EVIDENCE.has(raw.evidence)
      ? (raw.evidence as CertEvidence)
      : null;
    const expiresAt = typeof raw.expiresAt === "string"
      ? raw.expiresAt
      : typeof raw.expires_at === "string"
        ? raw.expires_at
        : null;
    const fingerprint = typeof raw.fingerprint === "string" ? raw.fingerprint.toLowerCase() : null;
    const issuerRaw = typeof raw.issuerFingerprint === "string"
      ? raw.issuerFingerprint
      : typeof raw.issuer_fingerprint === "string"
        ? raw.issuer_fingerprint
        : null;
    const issuerFingerprint = issuerRaw ? issuerRaw.toLowerCase() : null;
    if (
      !evidence
      || !expiresAt
      || !UTC_ISO_RE.test(expiresAt)
      || !Number.isFinite(Date.parse(expiresAt))
      || !fingerprint
      || !HEX_64_RE.test(fingerprint)
      || !issuerFingerprint
      || !HEX_64_RE.test(issuerFingerprint)
    ) {
      return {
        nodeId: expectedNodeId,
        service,
        state: "unavailable",
        evidence: null,
        expiresAt: null,
        fingerprint: null,
        issuerFingerprint: null,
        reason: "certificate_unverified",
        renewable: false,
        revocable: false,
        servesWebListener: false,
      };
    }
    return {
      nodeId: expectedNodeId,
      service,
      state: "available",
      evidence,
      expiresAt,
      fingerprint,
      issuerFingerprint,
      reason: null,
      renewable: false,
      revocable: false,
      servesWebListener: raw.servesWebListener === true,
    };
  }
  const reason = typeof raw.reason === "string" && VALID_CERT_REASONS.has(raw.reason)
    ? (raw.reason as keyof typeof keysText.reasons)
    : "certificate_unverified";
  return {
    nodeId: expectedNodeId,
    service,
    state,
    evidence: null,
    expiresAt: null,
    fingerprint: null,
    issuerFingerprint: null,
    reason,
    renewable: false,
    revocable: false,
    servesWebListener: false,
  };
}

function parseRegularKeys(raw: Record<string, unknown>): {
  regularKeys: KeysRegularEntry[];
  regularKeysUnavailable: boolean;
} {
  if (raw.regularKeysUnavailable === true || raw.keysUnavailable === true) {
    return { regularKeys: [], regularKeysUnavailable: true };
  }
  const source = raw.regularKeys !== undefined ? raw.regularKeys : raw.keys;
  if (source === undefined) {
    return { regularKeys: [], regularKeysUnavailable: false };
  }
  if (!Array.isArray(source)) {
    return { regularKeys: [], regularKeysUnavailable: true };
  }
  const regularKeys: KeysRegularEntry[] = [];
  for (const item of source) {
    if (!isRecord(item) || typeof item.username !== "string" || !SAFE_USERNAME_RE.test(item.username) || typeof item.name !== "string") {
      return { regularKeys: [], regularKeysUnavailable: true };
    }
    const status = item.status === "revoked" ? "revoked" : item.status === "active" || item.status === undefined ? "active" : null;
    if (!status) {
      return { regularKeys: [], regularKeysUnavailable: true };
    }
    if (status === "active") {
      if (typeof item.selector !== "string" || !KEY_SELECTOR_RE.test(item.selector)) {
        return { regularKeys: [], regularKeysUnavailable: true };
      }
      const [accountId, keyId] = item.selector.split(":");
      if (
        (typeof item.accountId === "string" && item.accountId !== accountId)
        || (typeof item.keyId === "string" && item.keyId !== keyId)
      ) {
        return { regularKeys: [], regularKeysUnavailable: true };
      }
      regularKeys.push({
        selector: item.selector,
        accountId,
        username: item.username,
        keyId,
        name: sanitizeKeyDisplayName(item.name),
        created: finiteTimestamp(item.created),
        lastUse: finiteTimestamp(item.lastUse),
        revokedAt: null,
        status: "active",
        revocable: true,
        ...parseKeyUsage(item.usage),
      });
    } else {
      const accountId = typeof item.accountId === "string" && HEX_32_RE.test(item.accountId) ? item.accountId : null;
      const keyId = typeof item.keyId === "string" && (HEX_32_RE.test(item.keyId) || /^revoked-\d{1,6}$/.test(item.keyId))
        ? item.keyId
        : null;
      if (!accountId || !keyId) {
        return { regularKeys: [], regularKeysUnavailable: true };
      }
      regularKeys.push({
        selector: null,
        accountId,
        username: item.username,
        keyId,
        name: sanitizeKeyDisplayName(item.name),
        created: finiteTimestamp(item.created),
        lastUse: finiteTimestamp(item.lastUse),
        revokedAt: finiteTimestamp(item.revokedAt),
        status: "revoked",
        revocable: false,
      });
    }
  }
  return { regularKeys, regularKeysUnavailable: false };
}

/** A key's counted days, oldest first; nothing when the node sent none that can be read. */
function parseKeyUsage(raw: unknown): { usage?: KeyUsageDay[] } {
  const count = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0;
  const usage = (Array.isArray(raw) ? raw : []).flatMap((row): KeyUsageDay[] => {
    if (!isRecord(row) || typeof row.day !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(row.day)) return [];
    const { day, requests, inputTokens, outputTokens } = row;
    return count(requests) && count(inputTokens) && count(outputTokens) ? [{ day, requests, inputTokens, outputTokens }] : [];
  });
  return usage.length > 0 ? { usage } : {};
}

/** What a key used over all its counted days. */
export function keyUsageTotal(usage: readonly KeyUsageDay[]): Omit<KeyUsageDay, "day"> {
  const total = { requests: 0, inputTokens: 0, outputTokens: 0 };
  for (const day of usage) {
    total.requests += day.requests;
    total.inputTokens += day.inputTokens;
    total.outputTokens += day.outputTokens;
  }
  return total;
}

function parseAdminKeys(raw: Record<string, unknown>): {
  adminKeys: AdminKeyEntry[];
  adminKeysUnavailable: boolean;
} {
  if (raw.adminKeysUnavailable === true) {
    return { adminKeys: [], adminKeysUnavailable: true };
  }
  if (raw.adminKeys === undefined) {
    return { adminKeys: [], adminKeysUnavailable: false };
  }
  if (!Array.isArray(raw.adminKeys)) {
    return { adminKeys: [], adminKeysUnavailable: true };
  }
  const adminKeys: AdminKeyEntry[] = [];
  for (const item of raw.adminKeys) {
    if (!isRecord(item)) return { adminKeys: [], adminKeysUnavailable: true };
    const key = typeof item.key === "string" ? item.key : typeof item.name === "string" ? item.name : "";
    if (!ADMIN_KEY_NAME_RE.test(key)) continue;
    const username = typeof item.username === "string" && SAFE_USERNAME_RE.test(item.username) ? item.username : "";
    const accountId = typeof item.accountId === "string" && /^[A-Za-z0-9._-]{1,64}$/.test(item.accountId) ? item.accountId : "";
    const actions = Array.isArray(item.actions)
      ? item.actions.filter((act): act is string => typeof act === "string" && /^[a-z0-9.-]{1,64}$/i.test(act))
      : [];
    adminKeys.push({
      id: `${accountId}:${key}`,
      key,
      name: key,
      accountId,
      username,
      actions,
      created: finiteTimestamp(item.created),
      expires: finiteTimestamp(item.expires),
      lastUse: finiteTimestamp(item.lastUse),
      revocable: item.revocable === true,
    });
  }
  return { adminKeys, adminKeysUnavailable: false };
}

/** Validates and minimizes `cert.list` fields, binding `nodeId` to `selectedNodeId` fail-closed. */
export function parseKeysInventory(
  rawFields: unknown,
  selectedNodeId: string,
): KeysInventorySnapshot {
  if (!isRecord(rawFields)) {
    return {
      nodeId: null,
      certificatesUnavailable: true,
      certificatesReason: "node_disconnected",
      certificates: [],
      regularKeys: [],
      regularKeysUnavailable: true,
      adminKeys: [],
      adminKeysUnavailable: true,
    };
  }

  const { regularKeys, regularKeysUnavailable } = parseRegularKeys(rawFields);
  const { adminKeys, adminKeysUnavailable } = parseAdminKeys(rawFields);

  const markedUnavailable = rawFields.certificatesUnavailable === true;
  const reportedNode = typeof rawFields.nodeId === "string" && rawFields.nodeId.trim()
    ? rawFields.nodeId.trim()
    : null;
  const rawReason = typeof rawFields.certificatesReason === "string" ? rawFields.certificatesReason : null;

  if (markedUnavailable || !reportedNode) {
    return {
      nodeId: null,
      certificatesUnavailable: true,
      certificatesReason: rawReason ?? "node_identity_unavailable",
      certificates: [],
      regularKeys,
      regularKeysUnavailable,
      adminKeys,
      adminKeysUnavailable,
    };
  }
  if (reportedNode.toLowerCase() !== selectedNodeId.toLowerCase()) {
    return {
      nodeId: null,
      certificatesUnavailable: true,
      certificatesReason: "node_identity_mismatch",
      certificates: [],
      regularKeys,
      regularKeysUnavailable,
      adminKeys,
      adminKeysUnavailable,
    };
  }
  if (!Array.isArray(rawFields.certificates)) {
    return {
      nodeId: null,
      certificatesUnavailable: true,
      certificatesReason: "node_identity_unavailable",
      certificates: [],
      regularKeys,
      regularKeysUnavailable,
      adminKeys,
      adminKeysUnavailable,
    };
  }

  const certificates: CertificateEntry[] = [];
  const seen = new Set<string>();
  for (const row of rawFields.certificates) {
    const parsed = parseCertificateRow(row, selectedNodeId);
    if (!parsed || seen.has(parsed.service)) {
      return {
        nodeId: null,
        certificatesUnavailable: true,
        certificatesReason: "node_identity_mismatch",
        certificates: [],
        regularKeys,
        regularKeysUnavailable,
        adminKeys,
        adminKeysUnavailable,
      };
    }
    seen.add(parsed.service);
    certificates.push(parsed);
  }

  return {
    nodeId: selectedNodeId,
    certificatesUnavailable: false,
    certificatesReason: null,
    certificates,
    regularKeys,
    regularKeysUnavailable,
    adminKeys,
    adminKeysUnavailable,
  };
}

/** Reads `cert.list` for `node` and warms scoped key pickers for revocation vetting. */
export async function loadKeysInventory(
  transport: AdminTransport,
  node: NodeInfo,
  accountsEnabled = true,
): Promise<KeysInventorySnapshot> {
  let snapshot: KeysInventorySnapshot;
  try {
    const raw = await transport.read(node.id, "cert.list", {});
    snapshot = parseKeysInventory(raw, node.id);
    if (node.state === "offline" && !snapshot.certificatesUnavailable) {
      snapshot = {
        ...snapshot,
        nodeId: null,
        certificatesUnavailable: true,
        certificatesReason: "node_disconnected",
        certificates: [],
      };
    }
  } catch {
    return {
      nodeId: null,
      certificatesUnavailable: true,
      certificatesReason: "node_disconnected",
      certificates: [],
      regularKeys: [],
      regularKeysUnavailable: true,
      adminKeys: [],
      adminKeysUnavailable: true,
    };
  }

  if (accountsEnabled && transport.fetchPicks) {
    const pickTasks: Array<Promise<unknown>> = [];
    if (!snapshot.regularKeysUnavailable && snapshot.regularKeys.some(k => k.revocable)) {
      pickTasks.push(
        transport.fetchPicks(node.id, "node.user.list").catch(() => []),
        transport.fetchPicks(node.id, "node.user.keys").catch(() => {
          snapshot = { ...snapshot, regularKeysUnavailable: true, regularKeys: [] };
        }),
      );
    }
    if (!snapshot.adminKeysUnavailable && snapshot.adminKeys.some(k => k.revocable)) {
      pickTasks.push(
        transport.fetchPicks(node.id, "admin.keys").catch(() => {
          snapshot = { ...snapshot, adminKeysUnavailable: true, adminKeys: [] };
        }),
      );
    }
    if (pickTasks.length > 0) await Promise.all(pickTasks);
  }
  return snapshot;
}

export function buildRegularKeyRevokeRequest(
  nodeId: string,
  target: KeysRegularEntry,
  knownKeys: readonly KeysRegularEntry[],
): Request {
  const match = knownKeys.find(
    item =>
      item.status === "active"
      && item.revocable
      && item.selector !== null
      && item.selector === target.selector
      && item.username === target.username,
  );
  if (!match || !match.selector || !KEY_SELECTOR_RE.test(match.selector) || !SAFE_USERNAME_RE.test(match.username)) {
    throw new Error("key");
  }
  const inputs: Inputs = { name: match.username, key: match.selector };
  return { node: nodeId, action: "node.user.stop", inputs };
}

export function buildAdminKeyRevokeRequest(
  nodeId: string,
  target: AdminKeyEntry,
  knownAdminKeys: readonly AdminKeyEntry[],
): Request {
  const match = knownAdminKeys.find(item => item.revocable && item.key === target.key && item.id === target.id);
  if (!match || !ADMIN_KEY_NAME_RE.test(match.key)) {
    throw new Error("adminKey");
  }
  return { node: nodeId, action: "admin.key.revoke", inputs: { key: match.key } };
}
