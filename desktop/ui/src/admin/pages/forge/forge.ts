import type { AdminTransport, Result } from "../../transport";
import { adminLocale, formatAdminNumber, formatDateTime } from "../../../i18n";
import { forgeText } from "./english";

/** A measurement with a fixed number of decimals, in the current language. */
export function fixed(value: number, digits: number): string {
  return formatAdminNumber(value, { minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: false });
}

const SAFE_NAME = /^[A-Za-z0-9._-]{1,128}$/;
const REPO_NAME = /^[A-Za-z0-9._-]{1,64}\/[A-Za-z0-9._-]{1,100}$/;
const BACKUP_SET = /^forge-\d{8}-\d{6}$/;
const LAN_HOST = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.local)?$/i;
const GB = 1_000_000_000;
const REPOSITORY_ALARM_GB = 1;
const DEFAULT_BUDGET_GB = 10;

export type LinkRefusal = "unauthorized" | "unavailable";

export interface ForgeLink {
  url: string | null;
  refusal: LinkRefusal | null;
}

export interface ForgeRepository {
  name: string;
  private: boolean;
  archived: boolean;
  mirror: boolean;
}

export interface ForgeBackupState {
  recorded: boolean;
  ok: boolean | null;
  at: number | null;
  set: string | null;
  sentTo: string[];
  errorCode: "dump_failed" | "incomplete_copies" | "failed" | null;
  latestHeld: string | null;
  destinationWarning: "missing" | "same_disk" | "unavailable" | null;
  savedToFolder: boolean;
}

export interface ForgeMirrorState {
  enabled: boolean;
  at: number | null;
  ok: boolean | null;
  stopped: boolean;
  failedCount: number;
  heldCount: number;
}

export interface ForgeStatus {
  enabled: boolean;
  role: "record" | "mirror" | null;
  running: boolean;
  frozen: boolean;
  recordName: string | null;
  repositories: ForgeRepository[];
  repositoriesReadable: boolean;
  backup: ForgeBackupState;
  githubMirror: ForgeMirrorState | null;
  link: ForgeLink;
}

export interface ForgeUsage {
  repositories: number;
  logs_artefacts: number;
  dumps: number;
  other: number;
  total: number;
}

export interface ForgeStorage {
  usage: ForgeUsage;
  freeGb: number | null;
  budgetGb: number;
  warnings: string[];
  backup: ForgeBackupState;
}

export interface ForgeSnapshot {
  status: ForgeStatus | null;
  storage: ForgeStorage | null;
  greyedReason: string | null;
}

function asObject(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function nonNegativeNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
}

function safeEpoch(value: unknown): number | null {
  const num = nonNegativeNumber(value);
  return num === null ? null : Math.trunc(num);
}

/** Validates a projected Forge admin link: http(s) on loopback or a single-label LAN/.local host, `/forge/`, zero credentials. */
export function trustedForgeAdminUrl(rawUrl: unknown, rawRefused: unknown): ForgeLink {
  if (rawRefused === "unauthorized") return { url: null, refusal: "unauthorized" };
  if (rawRefused === "unavailable") return { url: null, refusal: "unavailable" };
  if (typeof rawUrl !== "string" || !rawUrl.trim() || rawUrl.length > 512) {
    return { url: null, refusal: "unavailable" };
  }
  let parsed: URL;
  try {
    parsed = new URL(rawUrl.trim());
  } catch {
    return { url: null, refusal: "unavailable" };
  }
  if (
    (parsed.protocol !== "http:" && parsed.protocol !== "https:") ||
    Boolean(parsed.username) ||
    Boolean(parsed.password) ||
    Boolean(parsed.search) ||
    Boolean(parsed.hash) ||
    parsed.pathname !== "/forge/"
  ) {
    return { url: null, refusal: "unavailable" };
  }
  const host = parsed.hostname;
  const trustedHost =
    host === "127.0.0.1" ||
    host === "localhost" ||
    host === "[::1]" ||
    LAN_HOST.test(host);
  if (!trustedHost) return { url: null, refusal: "unavailable" };
  return { url: parsed.href, refusal: null };
}

export function parseForgeBackup(raw: unknown): ForgeBackupState {
  const obj = asObject(raw);
  if (!obj) {
    return {
      recorded: false,
      ok: null,
      at: null,
      set: null,
      sentTo: [],
      errorCode: null,
      latestHeld: null,
      destinationWarning: null,
      savedToFolder: false,
    };
  }
  const latestHeld =
    typeof obj.latestHeld === "string" && BACKUP_SET.test(obj.latestHeld) ? obj.latestHeld : null;
  const warning = obj.destinationWarning;
  const destinationWarning =
    warning === "missing" || warning === "same_disk" || warning === "unavailable" ? warning : null;
  if (obj.recorded !== true) {
    return {
      recorded: false,
      ok: null,
      at: null,
      set: null,
      sentTo: [],
      errorCode: null,
      latestHeld,
      destinationWarning,
      savedToFolder: false,
    };
  }
  const ok = typeof obj.ok === "boolean" ? obj.ok : null;
  const set = typeof obj.set === "string" && BACKUP_SET.test(obj.set) ? obj.set : null;
  const sentTo = Array.isArray(obj.sentTo)
    ? obj.sentTo.slice(0, 16).filter((item): item is string => typeof item === "string" && SAFE_NAME.test(item))
    : [];
  const errorCode =
    obj.errorCode === "dump_failed" || obj.errorCode === "incomplete_copies" || obj.errorCode === "failed"
      ? obj.errorCode
      : ok === false
        ? "failed"
        : null;
  return {
    recorded: true,
    ok,
    at: safeEpoch(obj.at),
    set,
    sentTo,
    errorCode,
    latestHeld,
    destinationWarning,
    savedToFolder: obj.savedToFolder === true,
  };
}

function parseForgeMirror(raw: unknown): ForgeMirrorState | null {
  const obj = asObject(raw);
  if (!obj || typeof obj.enabled !== "boolean") return null;
  return {
    enabled: obj.enabled,
    at: safeEpoch(obj.at),
    ok: typeof obj.ok === "boolean" ? obj.ok : null,
    stopped: obj.stopped === true,
    failedCount: safeEpoch(obj.failedCount) ?? 0,
    heldCount: safeEpoch(obj.heldCount) ?? 0,
  };
}

export function parseForgeStatus(raw: unknown): ForgeStatus | null {
  const obj = asObject(raw);
  if (!obj || typeof obj.enabled !== "boolean") return null;
  const role = obj.role === "record" || obj.role === "mirror" ? obj.role : null;
  const running = obj.running === true;
  const frozen = obj.frozen === true;
  const recordName =
    role === "mirror" && typeof obj.recordName === "string" && SAFE_NAME.test(obj.recordName)
      ? obj.recordName
      : null;
  const repositoriesReadable = obj.repositoriesReadable === true;
  const repositories: ForgeRepository[] = Array.isArray(obj.repositories)
    ? obj.repositories.slice(0, 200).flatMap(item => {
        const entry = asObject(item);
        if (!entry || typeof entry.name !== "string" || !REPO_NAME.test(entry.name)) return [];
        return [{
          name: entry.name,
          private: entry.private !== false,
          archived: entry.archived === true,
          mirror: entry.mirror === true,
        }];
      })
    : [];
  return {
    enabled: obj.enabled,
    role,
    running,
    frozen,
    recordName,
    repositories,
    repositoriesReadable,
    backup: parseForgeBackup(obj.backup),
    githubMirror: role === "record" ? parseForgeMirror(obj.githubMirror) : null,
    link: trustedForgeAdminUrl(obj.adminUrl, obj.linkRefused),
  };
}

export function parseForgeStorage(raw: unknown): ForgeStorage | null {
  const obj = asObject(raw);
  const rawUsage = asObject(obj?.usage);
  if (!obj || !rawUsage) return null;
  const repositories = nonNegativeNumber(rawUsage.repositories);
  const logsArtefacts = nonNegativeNumber(rawUsage.logs_artefacts);
  const dumps = nonNegativeNumber(rawUsage.dumps);
  const other = nonNegativeNumber(rawUsage.other);
  const total = nonNegativeNumber(rawUsage.total);
  if (
    repositories === null ||
    logsArtefacts === null ||
    dumps === null ||
    other === null ||
    total === null
  ) {
    return null;
  }
  const budgetGb = nonNegativeNumber(obj.budgetGb) ?? DEFAULT_BUDGET_GB;
  const warnings: string[] = [];
  if (repositories > REPOSITORY_ALARM_GB * GB) {
    warnings.push(forgeText.alarmRepositories(fixed(repositories / GB, 1)));
  }
  if (total > budgetGb * GB) {
    warnings.push(forgeText.alarmBudget(fixed(total / GB, 1), fixed(budgetGb, 0)));
  }
  return {
    usage: { repositories, logs_artefacts: logsArtefacts, dumps, other, total },
    freeGb: nonNegativeNumber(obj.freeGb),
    budgetGb,
    warnings,
    backup: parseForgeBackup(obj.backup),
  };
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return forgeText.unavailable;
  if (bytes >= GB) return forgeText.bytesGb(fixed(bytes / GB, 2));
  if (bytes >= 1_000_000) return forgeText.bytesMb(fixed(bytes / 1_000_000, 1));
  if (bytes >= 1_000) return forgeText.bytesKb(fixed(bytes / 1_000, 1));
  return forgeText.bytesB(String(Math.trunc(bytes)));
}

export function formatEpochUtc(epoch: number | null): string {
  if (epoch === null || !Number.isFinite(epoch) || epoch <= 0) return "";
  if (adminLocale() !== "en") return `${formatDateTime(epoch * 1000)} UTC`;
  return new Date(epoch * 1000).toISOString().replace(/\.\d{3}Z$/, "Z");
}

async function readAction(
  transport: AdminTransport,
  nodeId: string,
  actionId: "forge.status" | "forge.storage",
): Promise<{ fields?: unknown; greyedReason?: string }> {
  const hasAction = transport.catalogue(nodeId).some(entry => entry.id === actionId);
  if (hasAction) {
    const answer = await transport.run({ node: nodeId, action: actionId, inputs: {} });
    if ("stepUp" in answer) return {};
    const result: Result = answer;
    if (result.greyed) return { greyedReason: result.summary };
    if (result.fields !== undefined) return { fields: result.fields };
  }
  return { fields: await transport.read(nodeId, actionId, {}) };
}

export async function loadForge(transport: AdminTransport, nodeId: string): Promise<ForgeSnapshot> {
  const [statusReply, storageReply] = await Promise.allSettled([
    readAction(transport, nodeId, "forge.status"),
    readAction(transport, nodeId, "forge.storage"),
  ]);
  const statusVal = statusReply.status === "fulfilled" ? statusReply.value : undefined;
  const storageVal = storageReply.status === "fulfilled" ? storageReply.value : undefined;
  const greyedReason = statusVal?.greyedReason ?? storageVal?.greyedReason ?? null;
  if (greyedReason) {
    return { status: null, storage: null, greyedReason };
  }
  return {
    status: parseForgeStatus(statusVal?.fields),
    storage: parseForgeStorage(storageVal?.fields),
    greyedReason: null,
  };
}
