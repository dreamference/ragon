// English source for the Labs page and its source: switches are read and written through the shell's transport.
import { localized, msg } from "../../../i18n";
import type { AdminTransport } from "../../transport";

export interface LabsSwitch { name: string; on: boolean; effect: string; rollback: string }
export interface LabsSource {
  list(): Promise<LabsSwitch[]>;
  set(name: string, on: boolean): Promise<string>;
}

export const labsEn = localized({
  title: "Labs",
  intro: "Experimental switches. Every one is off until you switch it on, and each says how to go back.",
  effect: "What it does",
  rollback: "How to go back",
  on: "On",
  off: "Off",
  failed: "The switch could not be changed.",
  saving: "Saving…",
  saved: (state: string) => msg("Saved: {state}.", { state }),
  rowFailed: (state: string) => msg("Not saved: the switch is still {state}.", { state }),
  listFailed: "The switches could not be loaded.",
  none: "This node has no experimental switches.",
  diffusionEffect: "Allows the experimental diffusion sidecar to start alongside the main model on the next server start.",
  diffusionRollback: "Switch it off here. If the sidecar is running, the next `ragon-admin server start` on this node removes it. Reuse the same `--diffusion-port` if you set a custom port.",
});

/** The fields of one `labs.list` answer; anything else is dropped, a malformed answer is refused. */
export function parseSwitches(answer: unknown): LabsSwitch[] {
  const list = (answer as { switches?: unknown } | null)?.switches;
  if (!Array.isArray(list)) throw new Error("labs");
  return list.map(item => {
    const s = item as Record<string, unknown>;
    if (typeof s.name !== "string" || typeof s.on !== "boolean" || typeof s.effect !== "string" || typeof s.rollback !== "string") throw new Error("labs");
    return { name: s.name, on: s.on, effect: s.effect, rollback: s.rollback };
  });
}

/** The real source: the catalogue's `labs.list` (a read) and `labs.set` (a change, no step-up). */
export function transportLabs(transport: AdminTransport, node: string): LabsSource {
  return {
    async list() { return parseSwitches(await transport.read(node, "labs.list", {})); },
    async set(name, on) {
      if (transport.fetchPicks && !(await transport.fetchPicks(node, "labs.list")).includes(name)) throw new Error(labsEn.failed);
      const answer = await transport.run({ node, action: "labs.set", inputs: { switch: name, on } });
      // A refusal, a greyed (unavailable) answer or ok:false changed nothing: the row must say so, never "Saved".
      if ("stepUp" in answer || answer.ok === false || answer.greyed === true || answer.refused !== undefined) throw new Error(labsEn.failed);
      return answer.summary;
    },
  };
}

/** An in-memory source for tests and the mock primary: every switch starts off. */
export function mockLabs(): LabsSource {
  const state = new Map<string, boolean>([["diffusion_sidecar", false]]);
  const info = {
    diffusion_sidecar: {
      get effect() { return labsEn.diffusionEffect; },
      get rollback() { return labsEn.diffusionRollback; },
    },
  } as Record<string, { effect: string; rollback: string }>;
  return {
    async list() { return [...state].map(([name, on]) => ({ name, on, ...info[name] })); },
    async set(name, on) { if (!state.has(name)) throw new Error(labsEn.failed); state.set(name, on); return on ? labsEn.on : labsEn.off; },
  };
}
