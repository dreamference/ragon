import type { AdminTransport } from "../../transport";

export const periods = ["24h", "7d", "30d"] as const;
export type Period = (typeof periods)[number];
export interface Reading { at: string; watts: number; celsius: number }
export interface DayEnergy { day: string; wh: number }
export interface EnergyView { readings: Reading[]; perDay: DayEnergy[] }

const num = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : 0);

/** Keeps the time, watts and temperature of each reading and the day's energy; any other field is dropped. */
export function parseEnergy(summary: string): EnergyView {
  let data: unknown;
  try { data = JSON.parse(summary); } catch { throw new Error("report"); }
  const d = data as { readings?: unknown; perDay?: unknown };
  if (!Array.isArray(d?.readings) || !Array.isArray(d?.perDay)) throw new Error("report");
  return {
    readings: d.readings.map((r: Record<string, unknown>) => ({ at: typeof r?.at === "string" ? r.at : "", watts: num(r?.watts), celsius: num(r?.celsius) })),
    perDay: d.perDay.map((r: Record<string, unknown>) => ({ day: typeof r?.day === "string" ? r.day : "", wh: num(r?.wh) })),
  };
}

export async function loadEnergy(transport: AdminTransport, node: string, period: Period): Promise<EnergyView> {
  if (!(periods as readonly string[]).includes(period)) throw new Error("period");
  const answer = await transport.run({ node, action: "energy.show", inputs: { node, period } });
  return parseEnergy(answer.summary);
}

const clock = /^([01]\d|2[0-3]):[0-5]\d$/;
/** Both ends are HH:MM and differ (a span may wrap midnight). */
export const validQuietHours = (from: string, to: string): boolean => clock.test(from) && clock.test(to) && from !== to;

export async function saveQuietHours(transport: AdminTransport, node: string, from: string, to: string): Promise<void> {
  if (!validQuietHours(from, to)) throw new Error("time");
  await transport.run({ node, action: "quiet-hours.set", inputs: { node, from, to } });
}
