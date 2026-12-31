import type { AdminTransport } from "../../transport";
import { usageText as t } from "./text";

export const groupings = ["user", "group", "day"] as const;
export type Grouping = (typeof groupings)[number];
/** One report row: a label and four counts. Nothing else ever enters a row. */
export interface UsageRow { key: string; devices: number; sessions: number; tokens: number; keys: number }
export const countColumns = ["devices", "sessions", "tokens", "keys"] as const;
export interface UsageQuery { from: string; to: string; by: Grouping }

const dayPattern = /^(\d{4})-(\d{2})-(\d{2})$/;
export function validDate(value: string): boolean {
  const m = dayPattern.exec(value);
  if (!m) return false;
  const d = new Date(Date.UTC(+m[1], +m[2] - 1, +m[3]));
  return d.getUTCFullYear() === +m[1] && d.getUTCMonth() === +m[2] - 1 && d.getUTCDate() === +m[3];
}
export const validPeriod = (q: UsageQuery): boolean =>
  validDate(q.from) && validDate(q.to) && q.from <= q.to && (groupings as readonly string[]).includes(q.by);

const count = (v: unknown): number => (typeof v === "number" && Number.isSafeInteger(v) && v >= 0 ? v : 0);

/** Keeps the label and the four counts of each row; any other field the answer carries is dropped. */
export function parseReport(summary: unknown): UsageRow[] {
  let data: unknown;
  try { data = typeof summary === "string" ? JSON.parse(summary) : summary; } catch { throw new Error("report"); }
  const rows = (data as { rows?: unknown })?.rows;
  if (!Array.isArray(rows)) throw new Error("report");
  return rows.map((row: Record<string, unknown>) => ({
    key: typeof row?.key === "string" ? row.key : "",
    devices: count(row?.devices), sessions: count(row?.sessions), tokens: count(row?.tokens), keys: count(row?.keys),
  }));
}

/** The oldest FrontDoor request still in the log, when that is after the start of the period: "2026-12-15 10:20:30". */
export function countedSince(summary: unknown): string {
  let data: unknown;
  try { data = typeof summary === "string" ? JSON.parse(summary) : summary; } catch { return ""; }
  const since = (data as { since?: unknown })?.since;
  const m = typeof since === "string" ? /^(\d{4}-\d{2}-\d{2})T(\d{2}:\d{2}:\d{2})Z$/.exec(since) : null;
  return m ? `${m[1]} ${m[2]}` : "";
}

export interface UsageReport { rows: UsageRow[]; since: string }
export async function loadUsage(transport: AdminTransport, node: string, query: UsageQuery): Promise<UsageReport> {
  if (!validPeriod(query)) throw new Error("period");
  const answer = await transport.run({ node, action: "node.user.usage", inputs: { ...query } });
  if ("stepUp" in answer || answer.ok === false || answer.greyed) throw new Error("step-up");
  const report = answer.fields ?? answer.summary;
  return { rows: parseReport(report), since: countedSince(report) };
}

/** A cell that a spreadsheet could read as a formula is prefixed, and quotes are doubled. */
export function csvCell(value: string): string {
  const safe = /^[=+\-@\t\r]/.test(value) ? `'${value}` : value;
  return /[",\r\n]/.test(safe) ? `"${safe.replace(/"/g, '""')}"` : safe;
}
// People in no group: the empty key from the native node, "(ungrouped)" from the Python node.
export const usageRowLabel = (key: string, by?: Grouping): string =>
  by === "group" && (key === "" || key === "(ungrouped)") ? t.ungrouped : key;

export function toCsv(rows: UsageRow[], headers: Record<"key" | (typeof countColumns)[number], string>, by?: Grouping): string {
  const head = [headers.key, ...countColumns.map(c => headers[c])].map(csvCell).join(",");
  const lines = rows.map(r => [csvCell(usageRowLabel(r.key, by)), ...countColumns.map(c => String(r[c]))].join(","));
  return [head, ...lines].join("\r\n") + "\r\n";
}
export const totals = (rows: UsageRow[]): UsageRow =>
  rows.reduce((t, r) => ({ ...t, devices: t.devices + r.devices, sessions: t.sessions + r.sessions,
    tokens: t.tokens + r.tokens, keys: t.keys + r.keys }), { key: "", devices: 0, sessions: 0, tokens: 0, keys: 0 });
