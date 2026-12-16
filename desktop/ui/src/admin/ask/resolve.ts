// Trusted resolution: a model reply names ids only. Everything the administrator sees on a destination
// button or a review card comes from this installation's live catalogue and node list, never from the
// model's text. An id that does not resolve here gets the unavailable state, not a link or a card.
import { areas, type Area } from "../english";
import { inputRisk, type Action, type AdminTransport, type Inputs, type NodeInfo } from "../transport";
import { byteLength } from "./session";
import type { AskProposal, AskTarget } from "./port";

export interface ResolvedTarget {
  area: Area;
  node: NodeInfo;
  control?: string;
  /** Trusted label: the area's name and, when the catalogue knows it, the action or field label. */
  place: string;
}

const isArea = (value: unknown): value is Area => typeof value === "string" && Object.hasOwn(areas, value);

function controlLabel(transport: AdminTransport, node: NodeInfo, area: Area, control: string): string | undefined {
  const actions = transport.catalogue(node.id).filter(action => action.area === area);
  const whole = actions.find(action => action.id === control);
  if (whole) return whole.label;
  for (const action of actions) {
    if (!control.startsWith(`${action.id}.`)) continue;
    const name = control.slice(action.id.length + 1);
    if (Object.hasOwn(action.inputs, name)) return action.inputs[name].label;
  }
  return undefined;
}

export function resolveTarget(transport: AdminTransport, target: AskTarget, current: NodeInfo): ResolvedTarget | null {
  if (!isArea(target.area)) return null;
  const node = target.node === undefined ? current : transport.nodes.find(item => item.id === target.node);
  if (!node) return null;
  const control = typeof target.control === "string" && /^[a-z0-9][a-z0-9._-]{0,127}$/i.test(target.control)
    ? target.control : undefined;
  const label = control ? controlLabel(transport, node, target.area, control) : undefined;
  const place = label ? `${areas[target.area]} → ${label}` : areas[target.area];
  return { area: target.area, node, control, place };
}

export type ResolvedProposal =
  | { ok: true; action: Action; node: NodeInfo; inputs: Inputs; risk: Action["risk"] }
  | { ok: false; reason: "action" | "node" | "inputs" | "secret" | "read"; node?: NodeInfo; action?: Action };

const textKind = (kind: string) => !/^(bool|port|int:|pick:|secret|upload:)/.test(kind);

function validInput(transport: AdminTransport, node: NodeInfo, kind: string | string[], value: Inputs[string]): boolean {
  if (Array.isArray(kind)) return typeof value === "string" && kind.includes(value);
  const type = kind.replace(/\?$/, "");
  if (type === "bool") return typeof value === "boolean";
  const range = type === "port" ? [1024, 65535] : type.match(/^int:(-?\d+)\.\.(-?\d+)$/)?.slice(1).map(Number);
  if (range) return typeof value === "number" && Number.isInteger(value) && value >= range[0] && value <= range[1];
  if (type.startsWith("pick:")) {
    if (typeof value !== "string") return false;
    const picks = transport.picks(node.id, type.slice(5));
    return picks.includes(value);
  }
  if (textKind(type)) {
    return typeof value === "string" && value.length > 0 && byteLength(value) <= 1024
      && !/[\u0000-\u001f\u007f]/.test(value);
  }
  return false;
}

/**
 * Resolve a proposal against the live catalogue of its node. Secret and upload fields never come from
 * the chat: such an action is handed to the page. Read actions are answers, never proposals.
 */
export function resolveProposal(transport: AdminTransport, proposal: AskProposal): ResolvedProposal {
  const node = transport.nodes.find(item => item.id === proposal.node);
  if (!node || node.state === "offline") return { ok: false, reason: "node" };
  const action = transport.catalogue(node.id).find(item => item.id === proposal.action);
  if (!action) return { ok: false, reason: "action", node };
  if (action.risk === "read") return { ok: false, reason: "read", node, action };
  const given = proposal.inputs && typeof proposal.inputs === "object" && !Array.isArray(proposal.inputs) ? proposal.inputs : {};
  const inputs: Inputs = {};
  for (const [key, value] of Object.entries(given)) {
    if (!Object.hasOwn(action.inputs, key)) return { ok: false, reason: "inputs", node, action };
    const field = action.inputs[key];
    const kind = Array.isArray(field.kind) ? "" : field.kind.replace(/\?$/, "");
    if (kind.startsWith("secret") || kind.startsWith("upload:")) return { ok: false, reason: "secret", node, action };
    if (!validInput(transport, node, field.kind, value)) return { ok: false, reason: "inputs", node, action };
    inputs[key] = value;
  }
  for (const [key, field] of Object.entries(action.inputs)) {
    const kind = Array.isArray(field.kind) ? "" : field.kind;
    if (kind.startsWith("secret") || kind.startsWith("upload:")) {
      if (!kind.endsWith("?")) return { ok: false, reason: "secret", node, action };
      continue;
    }
    if (kind === "bool" && inputs[key] === undefined) inputs[key] = false;
    const required = !(typeof field.kind === "string" && field.kind.endsWith("?"));
    if (required && inputs[key] === undefined) return { ok: false, reason: "inputs", node, action };
  }
  return { ok: true, action, node, inputs, risk: inputRisk(action, inputs) };
}

/** The values a review card lists, with the catalogue's own field labels. */
export function reviewRows(action: Action, inputs: Inputs): [string, string][] {
  return Object.entries(inputs).map(([key, value]) => [action.inputs[key]?.label ?? key,
    Array.isArray(value) ? value.join(", ") : String(value)]);
}
