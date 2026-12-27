import type { Inputs } from "../../../transport";

/** The states of a node, in the words of the primary (dreamference/node/group_endpoint/node_state.py). */
export const nodeStates = ["ready", "testing", "held-out", "draining", "down", "certificate", "unpaired", "old-way", "unknown"] as const;
export type NodeStateWord = typeof nodeStates[number];

/** One row of `fleet.nodes`; contracts/admin-api/nodes-page.json says what each field means. */
export interface NodeRow {
  id: string; name: string; primary: boolean; state: NodeStateWord; reason: string; detail: string; drained: boolean;
  version: string | null; sessions: number | null; seats: number | null; cap: number | null;
  lastError: { when: string; text: string } | null; secretsLeft: boolean; addCommand: string | null;
  health?: NodeHealth | null;
}
/** What the node monitor judged of a paired node; null or absent while `node_health` is off. */
export interface NodeHealth { state: typeof healthStates[number]; reason: string; next: string; stale: boolean }
export const healthStates = ["healthy", "degraded", "down", "unknown"] as const;
export interface NodesView { nodes: NodeRow[]; userCap: number | null; userCapDefault: number | null }

const record = (value: unknown): Record<string, unknown> | null =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null;
const count = (value: unknown): boolean => value === null || (Number.isInteger(value) && Number(value) >= 0);

function isError(value: unknown): boolean {
  const error = record(value);
  return value === null || (error !== null && typeof error.text === "string" && typeof error.when === "string"
    && !Number.isNaN(Date.parse(error.when)));
}

function isHealth(value: unknown): boolean {
  if (value === null || value === undefined) return true;
  const health = record(value);
  return health !== null && (healthStates as readonly unknown[]).includes(health.state)
    && typeof health.reason === "string" && typeof health.next === "string" && typeof health.stale === "boolean";
}

function isRow(value: unknown): value is NodeRow {
  const row = record(value);
  return row !== null && ["id", "name", "reason", "detail"].every(key => typeof row[key] === "string") && row.id !== ""
    && ["primary", "drained", "secretsLeft"].every(key => typeof row[key] === "boolean")
    && (nodeStates as readonly unknown[]).includes(row.state)
    && ["version", "addCommand"].every(key => row[key] === null || typeof row[key] === "string")
    && ["sessions", "seats", "cap"].every(key => count(row[key])) && isError(row.lastError) && isHealth(row.health);
}

/** Reads an answer of `fleet.nodes`; one of another shape is an error, never a half-drawn table. */
export function readNodes(raw: unknown): NodesView {
  const answer = record(raw);
  if (!answer || !Array.isArray(answer.nodes) || !answer.nodes.every(isRow) || !count(answer.userCap)
    || !count(answer.userCapDefault)) throw new Error("fleet.nodes");
  return { nodes: answer.nodes, userCap: answer.userCap as number | null, userCapDefault: answer.userCapDefault as number | null };
}

/** The seats the primary really uses: what the hardware carries, or the cap where that is lower. */
export const seatsInUse = (row: NodeRow): number | null =>
  row.cap === null || row.seats === null ? row.cap ?? row.seats : Math.min(row.cap, row.seats);

/** The highest cap the primary takes (`fleet.cap.set`, `fleet.user-cap.set`). */
export const MOST_CAP = 1024;

/** What a cap field says: a number, `null` for an empty field, `undefined` for anything that cannot be saved. */
export function capValue(text: string, most: number | null): number | null | undefined {
  const typed = text.trim();
  if (!typed) return null;
  if (!/^\d{1,6}$/.test(typed)) return undefined;
  const cap = Number(typed);
  return cap >= 1 && cap <= (most ?? MOST_CAP) ? cap : undefined;
}

export const capInputs = (cap: number | null): Inputs => cap === null ? {} : { cap };
