import type { AdminTransport, Request, Result, StepUpRequired } from "../../transport";

export const everyChoices = ["day", "week"] as const;
export type Every = typeof everyChoices[number];
export const MIN_PASSPHRASE = 8;
const TIME = /^([01]\d|2[0-3]):[0-5]\d$/;
const FILE = /^ragon-backup-\d{8}T\d{6}Z\.bak$/;

export interface LastResult { at: string; ok: boolean; message: string; scheduled?: boolean }
export interface BackupStatus {
  destination: string; schedule?: { every: Every; at: string }; next: string; last?: LastResult; fingerprint: string;
}

const text = (value: unknown): string | undefined => typeof value === "string" ? value : undefined;

/** Reads the `fields` of a `backup.status` answer; anything malformed is refused, never shown half-filled. */
export function parseStatus(answer: Result | StepUpRequired): BackupStatus | undefined {
  const fields = (answer as { fields?: Record<string, unknown> }).fields;
  if (!fields) return undefined;
  const destination = text(fields.destination), next = text(fields.next), fingerprint = text(fields.fingerprint);
  if (destination === undefined || next === undefined || fingerprint === undefined) return undefined;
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
  return { destination, schedule, next, last, fingerprint };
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
export const nowRequest = (node: string): Request => ({ node, action: "backup.now", inputs: { nodes: node } });
export function restoreRequest(node: string, backup: string, names: readonly string[], passphrase?: string): Request {
  if (!names.includes(backup) || !FILE.test(backup)) throw new Error("not a listed backup");
  return { node, action: "backup.restore", inputs: passphrase ? { backup, passphrase } : { backup } };
}

export async function readStatus(transport: AdminTransport, node: string): Promise<BackupStatus | undefined> {
  return parseStatus(await transport.run(statusRequest(node)));
}
