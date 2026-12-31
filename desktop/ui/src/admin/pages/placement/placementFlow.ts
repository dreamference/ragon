import type { Inputs } from "../../transport";
import { placementText as t } from "./text";

export type ReservedFor = { kind: "group" | "user"; name: string } | null;
export interface NodeRule { node: string; accepts: boolean; reservedFor: ReservedFor; drained: boolean }
export interface Skipped { node: string; why: string; text: string }
export interface Placement {
  task: string; action: string; node: string | null; why: string; text: string; waitSeconds: number; skipped: Skipped[];
}
export interface PlacementView { nodes: NodeRule[]; recent: Placement[]; setAside?: true }

/** Carries one admin action to the primary. The page never sees a node id, a token or a path. */
export interface PlacementTransport {
  run(action: "placement.show" | "placement.set" | "node.drain" | "node.undrain", inputs: Inputs): Promise<unknown>;
}
export type Loaded = { phase: "loading" } | { phase: "ready"; view: PlacementView } | { phase: "failed" };

const isRule = (v: unknown): v is NodeRule => !!v && typeof v === "object" && typeof (v as NodeRule).node === "string"
  && typeof (v as NodeRule).accepts === "boolean" && typeof (v as NodeRule).drained === "boolean";

/** Reads `placement.show`; an answer of another shape is a failure, never a half-drawn page. */
export async function loadPlacement(transport: PlacementTransport): Promise<Loaded> {
  try {
    const raw = await transport.run("placement.show", {}) as { nodes?: unknown; recent?: unknown; setAside?: unknown };
    if (!Array.isArray(raw?.nodes) || !raw.nodes.every(isRule) || !Array.isArray(raw.recent)) return { phase: "failed" };
    const view: PlacementView = { nodes: raw.nodes, recent: raw.recent as Placement[] };
    if (raw.setAside) view.setAside = true;
    return { phase: "ready", view };
  } catch { return { phase: "failed" }; }
}

/** The stored rule for a node; `null` reservedFor clears the reservation. */
export async function setRule(
  transport: PlacementTransport, node: string, accepts: boolean, reservedFor: ReservedFor, setAside?: () => void,
): Promise<boolean> {
  const inputs: Inputs = { node, accepts };
  if (reservedFor) inputs[reservedFor.kind === "group" ? "reservedGroup" : "reservedUser"] = reservedFor.name;
  try {
    // The primary says this once: the next `placement.show` no longer carries it.
    const reply = await transport.run("placement.set", inputs) as { fields?: { setAside?: unknown } } | undefined;
    if (reply?.fields?.setAside) setAside?.();
    return true;
  } catch { return false; }
}

/** Drain waits for sessions, so it only runs after the admin confirmed it. */
export async function setDrain(
  transport: PlacementTransport, node: string, drain: boolean, confirm: (line: string) => Promise<boolean>,
): Promise<boolean | string | undefined> {
  const line = drain ? t["admin.placement.drainConfirm"](node) : t["admin.placement.undrainConfirm"](node);
  if (!(await confirm(line))) return undefined;
  try {
    const reply = await transport.run(drain ? "node.drain" : "node.undrain", { name: node }) as { job?: string } | undefined;
    return reply?.job || true;
  } catch { return false; }
}

export const reservedLabel = (r: ReservedFor): string => r === null ? t["admin.placement.reservedNone"]
  : r.kind === "group" ? t["admin.placement.reservedGroup"](r.name) : t["admin.placement.reservedUser"](r.name);

/** The sentences under one recent task: where it went and the reason the primary gave, then each node left out. */
export const placementLines = (p: Placement): string[] => [
  p.node ? t["admin.placement.on"](p.node) : t["admin.placement.noNode"],
  p.text,
  ...p.skipped.map(s => t["admin.placement.skipped"](s.node, s.text)),
];

/** A mock transport for tests and the preview: no process, no IPC, no network. */
export function mockPlacement(view: PlacementView): PlacementTransport & { calls: string[] } {
  const calls: string[] = [];
  return {
    calls,
    async run(action, inputs) {
      calls.push(`${action} ${JSON.stringify(inputs)}`);
      if (action === "placement.show") return view;
      return {};
    },
  };
}
