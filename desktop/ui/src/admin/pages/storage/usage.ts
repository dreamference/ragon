import type { AdminTransport, Request, Result, StepUpRequired } from "../../transport";

export const usageKinds = ["models", "caches", "logs", "indexes", "sessions"] as const;
export type UsageKind = typeof usageKinds[number];
/** The only kinds `storage.clean` is ever asked for (RQ-34.2): user data is never a choice. */
export const cleanKinds = ["caches", "rotatedLogs", "unusedImages"] as const;
export type CleanKind = typeof cleanKinds[number];
export interface Space { freeBytes: number; totalBytes: number }
/** `system` is the volume of "/", present when the home folder is on another one. */
export interface Usage extends Space { kinds: Record<UsageKind, number>; system?: Space }
export type Warning = "none" | "near" | "low";

const count = (value: unknown): number | undefined =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;

function space(free: unknown, total: unknown): Space | undefined {
  const freeBytes = count(free);
  const totalBytes = count(total);
  if (freeBytes === undefined || totalBytes === undefined || totalBytes === 0 || freeBytes > totalBytes) return undefined;
  return { freeBytes, totalBytes };
}

/** Reads the `fields` of a `storage.usage` answer; anything malformed is refused, never shown half-filled. */
export function parseUsage(result: Result | StepUpRequired): Usage | undefined {
  const fields = (result as { fields?: Record<string, unknown> }).fields;
  const raw = fields?.kinds as Record<string, unknown> | undefined;
  if (!raw || typeof raw !== "object") return undefined;
  const kinds = {} as Record<UsageKind, number>;
  for (const kind of usageKinds) {
    const size = count(raw[kind]);
    if (size === undefined) return undefined;
    kinds[kind] = size;
  }
  const home = space(fields?.freeBytes, fields?.totalBytes);
  if (!home) return undefined;
  if (fields?.systemFreeBytes === undefined && fields?.systemTotalBytes === undefined) return { kinds, ...home };
  const system = space(fields.systemFreeBytes, fields.systemTotalBytes);
  return system && { kinds, ...home, system };
}

const GB = 1e9;
/** A warning before the disk fills: under 15% or 50 GB free is "near", under 5% or 10 GB is "low". */
export function warningFor(usage: Space): Warning {
  const share = usage.freeBytes / usage.totalBytes;
  if (share <= 0.05 || usage.freeBytes <= 10 * GB) return "low";
  if (share <= 0.15 || usage.freeBytes <= 50 * GB) return "near";
  return "none";
}

export function formatBytes(bytes: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let index = 0;
  while (value >= 1000 && index < units.length - 1) { value /= 1000; index += 1; }
  return `${index === 0 ? value : value.toFixed(1)} ${units[index]}`;
}

export const usageRequest = (node: string): Request => ({ node, action: "storage.usage", inputs: { node } });
export const cleanRequest = (node: string, kind: CleanKind): Request => {
  // Only the three safe kinds can be built: a user-data kind never reaches the transport.
  if (!(cleanKinds as readonly string[]).includes(kind)) throw new Error("not a clean-up kind");
  return { node, action: "storage.clean", inputs: { node, kind } };
};

export async function readUsage(transport: AdminTransport, node: string): Promise<Usage | undefined> {
  return parseUsage(await transport.run(usageRequest(node)));
}
