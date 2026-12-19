import { needsStepUp, type AdminTransport } from "../../transport";
import { energyText } from "./text";

export const periods = ["24h", "7d", "30d"] as const;
export type Period = (typeof periods)[number];
export interface Reading { at: number; watts: number | null; celsius: number | null }
export interface DayEnergy { day: number; wh: number | null }
export interface QuietHours { from: string; to: string }
export interface EnergyReadings {
  readings: Reading[];
  perDay: DayEnergy[];
  current: Reading | null;
}
export interface EnergyView {
  telemetry: EnergyReadings | null;
  telemetryUnavailable?: true;
  quietHours: QuietHours | null;
  unavailableReason?: string | null;
  quietHoursUnavailable?: boolean;
}

const clock = /^([01]\d|2[0-3]):[0-5]\d$/;
export const validQuietHours = (from: string, to: string): boolean => clock.test(from) && clock.test(to) && from !== to;

const number = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) ? value : null;

function reading(value: unknown): Reading {
  const row = value as { ts?: unknown; watts?: unknown; temp_c?: unknown } | null;
  const at = number(row?.ts);
  if (at === null) throw new Error("report timestamp");
  return { at, watts: number(row?.watts), celsius: number(row?.temp_c) };
}

function energyDay(value: unknown): DayEnergy {
  const row = value as { day?: unknown; estimated_wh?: unknown } | null;
  const day = number(row?.day);
  if (day === null) throw new Error("report day");
  return { day, wh: number(row?.estimated_wh) };
}

function resolveUnavailableReason(code: unknown): string {
  switch (code) {
    case "node_unreachable":
      return energyText.nodeUnreachable;
    case "node_unpaired":
      return energyText.nodeUnpaired;
    case "unsupported":
      return energyText.telemetryUnsupported;
    default:
      return energyText.telemetryUnavailable;
  }
}

export function parseEnergy(fields: Record<string, unknown> | undefined): EnergyView {
  if (!fields) throw new Error("report");
  const span = fields.quiet_hours as Partial<QuietHours> | null;
  let quietHours = null;
  if (span !== null) {
    if (typeof span?.from !== "string" || typeof span.to !== "string" ||
        !validQuietHours(span.from, span.to)) throw new Error("quiet hours");
    quietHours = { from: span.from, to: span.to };
  }
  const telemetry = parseTelemetry(fields);
  const explicitUnavailable =
    fields.telemetry_unavailable === true || typeof fields.telemetry_reason_code === "string";
  const unavailableReason = explicitUnavailable
    ? resolveUnavailableReason(fields.telemetry_reason_code)
    : null;
  const quietHoursUnavailable = fields.quiet_hours_unavailable === true;
  return {
    telemetry,
    quietHours,
    ...(explicitUnavailable ? { telemetryUnavailable: true as const } : {}),
    ...(unavailableReason ? { unavailableReason, quietHoursUnavailable } : {}),
  };
}

function parseTelemetry(fields: Record<string, unknown>): EnergyReadings | null {
  if (!Array.isArray(fields.series) || !Array.isArray(fields.energy_per_day)) return null;
  try {
    return {
      readings: fields.series.map(reading),
      perDay: fields.energy_per_day.map(energyDay),
      current: fields.current == null ? null : reading(fields.current),
    };
  } catch {
    return null;
  }
}

export async function loadEnergy(transport: AdminTransport, node: string, period: Period): Promise<EnergyView> {
  if (!periods.includes(period)) throw new Error("period");
  const answer = await transport.run({ node, action: "energy.show", inputs: { node, period } });
  if (needsStepUp(answer)) throw new Error("energy.show");
  if (answer.greyed) {
    return {
      telemetry: null,
      quietHours: null,
      unavailableReason: energyText.telemetryUnsupported,
      quietHoursUnavailable: true,
    };
  }
  if (answer.ok === false) throw new Error("energy.show");
  return parseEnergy(answer.fields);
}

export async function saveQuietHours(transport: AdminTransport, node: string, span: QuietHours | null): Promise<string> {
  if (span && !validQuietHours(span.from, span.to)) throw new Error("time");
  const { from, to } = span ?? { from: "00:00", to: "00:00" };
  const answer = await transport.run({ node, action: "quiet-hours.set", inputs: { node, from, to } });
  if (needsStepUp(answer) || answer.greyed || answer.ok === false) throw new Error("quiet-hours.set");
  return answer.summary;
}
