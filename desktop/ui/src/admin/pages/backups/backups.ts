import type { AdminTransport, Request, Result, StepUpRequired } from "../../transport";

export const everyChoices = ["day", "week"] as const;
export type Every = typeof everyChoices[number];
export const MIN_PASSPHRASE = 8;
const TIME = /^([01]\d|2[0-3]):[0-5]\d$/;
const FILE = /^ragon-backup-\d{8}T\d{6}Z(?:-[0-9a-f]{8,32})?\.bak$/;

export interface LastResult { at: string; ok: boolean; message: string; scheduled?: boolean }
export interface BackupEntry { file: string; createdAt: string; verified?: boolean; needsPassphrase?: boolean }
export interface BackupStatus {
  unavailableReason?: string;
  destination: string;
  schedule?: { every: Every; at: string };
  timezone?: string;
  next: string;
  last?: LastResult;
  fingerprint: string;
  backups?: BackupEntry[];
}

const text = (value: unknown): string | undefined => typeof value === "string" ? value : undefined;

const pad2 = (n: number): string => String(n).padStart(2, "0");

/** Formats an ISO timestamp in UTC (`YYYY-MM-DD HH:MM UTC` or `:SS UTC`); returns raw text only if unparseable. */
export function formatUtc(iso: string): string {
  if (!iso) return "";
  const stamp = new Date(iso);
  if (Number.isNaN(stamp.getTime())) return iso;
  const date = `${stamp.getUTCFullYear()}-${pad2(stamp.getUTCMonth() + 1)}-${pad2(stamp.getUTCDate())}`;
  const secs = stamp.getUTCSeconds();
  const clock = `${pad2(stamp.getUTCHours())}:${pad2(stamp.getUTCMinutes())}${secs ? `:${pad2(secs)}` : ""}`;
  return `${date} ${clock} UTC`;
}

/** Reads the `fields` of a `backup.status` answer; anything malformed is refused, never shown half-filled. */
export function parseStatus(answer: Result | StepUpRequired): BackupStatus | undefined {
  const fields = (answer as { fields?: Record<string, unknown> }).fields;
  if (!fields) return undefined;
  const destination = text(fields.destination), next = text(fields.next), fingerprint = text(fields.fingerprint);
  if (destination === undefined || next === undefined || fingerprint === undefined) return undefined;
  const timezone = fields.timezone === undefined ? undefined : text(fields.timezone);
  if (fields.timezone !== undefined && timezone === undefined) return undefined;
  const raw = fields.schedule as { every?: unknown; at?: unknown } | null | undefined;
  let schedule: BackupStatus["schedule"];
  if (raw) {
    if (!(everyChoices as readonly unknown[]).includes(raw.every) || typeof raw.at !== "string" || !TIME.test(raw.at)) return undefined;
    schedule = { every: raw.every as Every, at: raw.at };
  }
  let last: LastResult | undefined;
  const lastRaw = fields.last as Record<string, unknown> | null | undefined;
  if (lastRaw) {
    if (typeof lastRaw.ok !== "boolean" || typeof lastRaw.message !== "string" || typeof lastRaw.at !== "string") return undefined;
    last = { at: lastRaw.at, ok: lastRaw.ok, message: lastRaw.message, scheduled: lastRaw.scheduled === true };
  }
  let backups: BackupEntry[] | undefined;
  if (fields.backups !== undefined && fields.backups !== null) {
    if (!Array.isArray(fields.backups)) return undefined;
    backups = [];
    for (const item of fields.backups) {
      const rec = item as Record<string, unknown> | null;
      if (!rec || typeof rec.file !== "string" || !FILE.test(rec.file) || typeof rec.createdAt !== "string" || !rec.createdAt) {
        return undefined;
      }
      const entry: BackupEntry = { file: rec.file, createdAt: rec.createdAt, verified: rec.verified === true };
      if (typeof rec.needsPassphrase === "boolean") entry.needsPassphrase = rec.needsPassphrase;
      backups.push(entry);
    }
  }
  return { destination, schedule, timezone, next, last, fingerprint, backups, unavailableReason: text(fields.unavailableReason) };
}

/** A list answer (`backup.destinations`): the plain names the node offers. */
export function parseNames(answer: Result | StepUpRequired): string[] | undefined {
  const items = (answer as { fields?: { items?: unknown } }).fields?.items;
  return Array.isArray(items) && items.every(item => typeof item === "string" && !/[\\/]/.test(item)) ? items as string[] : undefined;
}

/** Why a passphrase pair cannot be sent; undefined when it can. The passphrase is asked twice. */
export function passphraseProblem(first: string, again: string): "short" | "mismatch" | undefined {
  if (first.length < MIN_PASSPHRASE) return "short";
  return first === again ? undefined : "mismatch";
}

export const statusRequest = (node: string): Request => ({ node, action: "backup.status", inputs: {} });
export const destinationsRequest = (node: string): Request => ({ node, action: "backup.destinations", inputs: { node } });
export function destinationRequest(node: string, destination: string, names: readonly string[], first: string, again: string): Request {
  // A typed path never reaches the transport: only a name the node listed, with a passphrase typed twice.
  if (!names.includes(destination)) throw new Error("not a listed destination");
  if (passphraseProblem(first, again)) throw new Error("passphrase");
  return { node, action: "backup.destination", inputs: { destination, passphrase: first } };
}
export function scheduleRequest(node: string, every: string, at: string): Request {
  if (!(everyChoices as readonly string[]).includes(every) || !TIME.test(at)) throw new Error("schedule");
  return { node, action: "backup.set", inputs: { every, at } };
}
/** Builds a `backup.now` request: `nodes` is a `list:pick:node.list?` array, or omitted (`[]`) for every node. */
export function nowRequest(node: string, nodes: readonly string[] = [node]): Request {
  if (new Set(nodes).size !== nodes.length || nodes.some(item => !item || /[\\/]/.test(item))) {
    throw new Error("nodes");
  }
  const inputs = nodes.length > 0 ? ({ nodes: [...nodes] } as unknown as Request["inputs"]) : {};
  return { node, action: "backup.now", inputs };
}
export function restoreRequest(node: string, backup: string, names: readonly string[], passphrase?: string): Request {
  if (!names.includes(backup) || !FILE.test(backup)) throw new Error("not a listed backup");
  return { node, action: "backup.restore", inputs: passphrase ? { backup, passphrase } : { backup } };
}

/** True when restoring `entry` requires typing its passphrase before submitting `backup.restore`. */
export function backupNeedsPassphrase(entry: BackupEntry | undefined, heldFingerprint: string): boolean {
  if (!entry) return false;
  if (typeof entry.needsPassphrase === "boolean") return entry.needsPassphrase;
  return !entry.verified && !heldFingerprint;
}

/** Merges `status.backups` with `backup.list` fallback entries as explicitly unverified items when `status.backups` is absent. */
export function resolvePickerEntries(status: BackupStatus | undefined, pickedFiles: readonly string[]): BackupEntry[] {
  if (status?.backups !== undefined) return [...status.backups];
  const valid = pickedFiles.filter(file => FILE.test(file));
  return valid.map(file => ({ file, createdAt: "", verified: false, needsPassphrase: !status?.fingerprint }));
}

export async function readStatus(transport: AdminTransport, node: string): Promise<BackupStatus | undefined> {
  return parseStatus(await transport.run(statusRequest(node)));
}
