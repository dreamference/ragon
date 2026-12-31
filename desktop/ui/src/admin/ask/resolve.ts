// Trusted resolution: a model reply names ids only. Everything the administrator sees on a destination
// button or a review card comes from this installation's live catalogue and node list, never from the
// model's text. An id that does not resolve here gets the unavailable state, not a link or a card.
import { clearsField } from "../../../../shared/policy";
import { areas, type Area } from "../english";
import { accountsText } from "../pages/accounts/english";
import { inputRisk, type Action, type AdminTransport, type Inputs, type NodeInfo } from "../transport";
import { askCatalogueFormIsTarget, isModelsCatalogueAction } from "../production";
import { classify } from "./registrations";
import { nodeSourceCapability } from "../pages/developer/developer";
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
  const actions = transport.catalogue(node.id).filter(action => action.area === area
    && (!action.catalogueForm || askCatalogueFormIsTarget(action)));
  const whole = actions.find(action => action.id === control);
  if (whole) return whole.label;
  for (const action of actions) {
    if (!control.startsWith(`${action.id}.`)) continue;
    const name = control.slice(action.id.length + 1);
    if (Object.hasOwn(action.inputs, name)) return action.inputs[name].label;
  }
  return undefined;
}

/** A control the installed Admin reference knows on a page, with its label; undefined when it does not. */
export type KnownControl = (area: Area, control: string) => string | undefined;

/**
 * Fail closed: a destination naming a control resolves only when that control exists on that page for that
 * node (its catalogue action or field, or an installed reference entry). A fabricated, absent or malformed
 * control is unavailable, never "the page instead". Without a control the destination is the page itself.
 */
export function resolveTarget(transport: AdminTransport, target: AskTarget, current: NodeInfo, known?: KnownControl): ResolvedTarget | null {
  if (!isArea(target.area)) return null;
  const node = target.node === undefined ? current : transport.nodes.find(item => item.id === target.node);
  if (!node) return null;
  // The Developer tools build from the source checkout: a node known to have none has no such place (r7 row 62).
  const developer = target.area === "developer" || (typeof target.control === "string" && /^settings\.developer(\.|$)/.test(target.control));
  if (developer && nodeSourceCapability(transport, node)?.hasSource === false) return null;
  // The Traces page is there only while the primary has telemetry on.
  if (target.area === "traces" && transport.telemetry?.() !== true) return null;
  if (target.control === undefined) return { area: target.area, node, place: areas[target.area] };
  const control = target.control;
  if (typeof control !== "string" || !/^[a-z0-9][a-z0-9._-]{0,127}$/i.test(control)) return null;
  const action = target.area === "models" ? classify(control).action : undefined;
  const liveOnly = action !== undefined && isModelsCatalogueAction(action);
  const label = controlLabel(transport, node, target.area, control) ?? (liveOnly ? undefined : known?.(target.area, control));
  if (!label) return null;
  return { area: target.area, node, control, place: `${areas[target.area]} → ${label}` };
}

export type ResolvedProposal =
  | { ok: true; action: Action; node: NodeInfo; inputs: Inputs; risk: Action["risk"] }
  | { ok: false; reason: "action" | "node" | "inputs" | "secret" | "read"; node?: NodeInfo; action?: Action };

const textKind = (kind: string) => !/^(bool|port|int:|pick:|secret|upload:)/.test(kind);

/**
 * A `pick:node.list` input names a fleet node by its id or, as the box proposes it (the page's form labels it and the
 * confirmation types it that way), by the one name no other node has. The picker's cache is read per node and only for
 * the page in view, so the fleet the resolver already holds answers instead (conformance r8 rows 49 70 75 88 "Wipe this
 * node.": a proposal naming the second node was refused as "nothing matches" while the Nodes page showed it).
 */
function namesAFleetNode(transport: AdminTransport, list: string, value: Inputs[string]): boolean {
  if (list !== "node.list" || typeof value !== "string" || value === "") return false;
  return transport.nodes.some(item => item.id === value) || transport.nodes.filter(item => item.name === value).length === 1;
}

function validInput(transport: AdminTransport, node: NodeInfo, kind: string | string[], value: Inputs[string], picks?: readonly string[]): boolean {
  if (Array.isArray(kind)) return typeof value === "string" && kind.includes(value);
  const type = kind.replace(/\?$/, "");
  if (type === "bool") return typeof value === "boolean";
  const range = type === "port" ? [1024, 65535] : type.match(/^int:(-?\d+)\.\.(-?\d+)$/)?.slice(1).map(Number);
  if (range) return typeof value === "number" && Number.isInteger(value) && value >= range[0] && value <= range[1];
  if (type.startsWith("pick:")) {
    if (typeof value !== "string") return false;
    return (picks ?? transport.picks(node.id, type.slice(5))).includes(value) || namesAFleetNode(transport, type.slice(5), value);
  }
  if (type.startsWith("one:")) return typeof value === "string" && type.slice(4).split("|").includes(value);
  if (textKind(type)) {
    const limit = /^text:(\d+)$/.exec(type);
    return typeof value === "string" && value.length > 0 && byteLength(value) <= 1024
      && (!limit || [...value].length <= Number(limit[1])) && !value.startsWith("-") && !/[\u0000-\u001f\u007f]/.test(value);
  }
  return false;
}

/**
 * A name the administrator said in part ("Beta" for the group "team-Beta") is the listed name it ends: a
 * `pick:` value that is not listed itself, but matches exactly one listed name ignoring case, or the end of
 * exactly one after a "-", "_", "." or space. The card then shows (and a typed confirmation asks for) the
 * listed name; two candidates or none leave the value as given, which fails as before.
 */
function listedName(picks: readonly string[], value: string): string {
  if (picks.includes(value)) return value;
  const said = value.toLowerCase();
  const found = picks.filter(name => {
    const listed = name.toLowerCase();
    return listed === said || [...listed].some((mark, at) => at > 0 && "-_. ".includes(mark) && listed.slice(at + 1) === said);
  });
  return found.length === 1 ? found[0] : value;
}

/**
 * A `node.list` pick: the node's picker lists fleet ids, but the server's review names a removed node by its
 * name (spec §18.3 rows 49 69 70 75 88: the name is what the confirmation types), and the page in view may never
 * have read the picker at all. The fleet itself is the list: every node's id, and every name exactly one node
 * carries. Without this the card said "Nothing on this node matches" for every proposed node removal (Ask r8).
 */
function nodePicks(transport: AdminTransport, node: string): string[] {
  const names = transport.nodes.map(item => item.name).filter(name => name !== "");
  const unique = names.filter(name => names.indexOf(name) === names.lastIndexOf(name));
  return [...new Set([...transport.picks(node, "node.list"), ...transport.nodes.map(item => item.id), ...unique])];
}

/** Resolve the action on its original node, allowing only primary-owned account actions to move. */
export function resolveAction(
  transport: AdminTransport, target: Pick<AskProposal, "node" | "action">,
): { ok: true; node: NodeInfo; action: Action }
  | { ok: false; reason: "node" }
  | { ok: false; reason: "action"; node: NodeInfo } {
  const node = transport.nodes.find(item => item.id === target.node);
  if (!node || node.state === "offline") return { ok: false, reason: "node" };
  const action = transport.catalogue(node.id).find(item => item.id === target.action);
  if (action) return { ok: true, node, action };
  const primary = transport.nodes.find(item => item.id === transport.primary);
  if (primary && primary.id !== node.id && primary.state !== "offline") {
    const owned = transport.catalogue(primary.id).find(item => item.id === target.action && item.area === "accounts");
    if (owned) return { ok: true, node: primary, action: owned };
  }
  return { ok: false, reason: "action", node };
}

/**
 * Resolve a proposal against the live catalogue of its node. Secret and upload fields never come from
 * the chat: a proposal carrying one is refused; when the action needs one, the page's confirmation
 * collects it with its own masked control (`pageFields`). Read actions are answers, never proposals.
 */
export function resolveProposal(transport: AdminTransport, proposal: AskProposal): ResolvedProposal {
  const resolved = resolveAction(transport, proposal);
  if (!resolved.ok) return resolved;
  const { node, action } = resolved;
  if (action.area === "models" && action.catalogueForm && !askCatalogueFormIsTarget(action)) {
    return { ok: false, reason: "action", node };
  }
  if (action.risk === "read") return { ok: false, reason: "read", node, action };
  const given = proposal.inputs && typeof proposal.inputs === "object" && !Array.isArray(proposal.inputs) ? proposal.inputs : {};
  const inputs: Inputs = {};
  for (const [key, value] of Object.entries(given)) {
    if (!Object.hasOwn(action.inputs, key)) return { ok: false, reason: "inputs", node, action };
    if (clearsField(action.id, key, value)) { inputs[key] = value; continue; }
    const field = action.inputs[key];
    const kind = Array.isArray(field.kind) ? "" : field.kind.replace(/\?$/, "");
    if (kind.startsWith("secret") || kind.startsWith("upload:")) return { ok: false, reason: "secret", node, action };
    // A pick list is read once: the part-said name is looked up in it and the result checked against it.
    const list = !Array.isArray(field.kind) && field.kind.replace(/\?$/, "").startsWith("pick:") ? field.kind.replace(/\?$/, "").slice(5) : undefined;
    const pickList = list === "node.list" ? nodePicks(transport, node.id) : list ? transport.picks(node.id, list) : undefined;
    const named = pickList && typeof value === "string" && value !== "" ? listedName(pickList, value) : value;
    if (!validInput(transport, node, field.kind, named, pickList)) return { ok: false, reason: "inputs", node, action };
    inputs[key] = named;
  }
  for (const [key, field] of Object.entries(action.inputs)) {
    const kind = Array.isArray(field.kind) ? "" : field.kind;
    if (kind.startsWith("secret") || kind.startsWith("upload:")) continue;
    // A required switch left out is never filled in here: the node's answer already carries the ones
    // reviewed to mean "not asked for", and any other (a state the action writes, a benchmark safeguard)
    // must be said, or there is no card (x2-secrev-1473 round 2).
    const required = !(typeof field.kind === "string" && field.kind.endsWith("?"));
    if (required && inputs[key] === undefined) return { ok: false, reason: "inputs", node, action };
  }
  return { ok: true, action, node, inputs, risk: inputRisk(action, inputs) };
}

/** The secret and file inputs of an action: the page's confirmation collects them, never the chat. */
export function pageFields(action: Action): string[] {
  return Object.entries(action.inputs).filter(([, field]) => typeof field.kind === "string"
    && /^(secret|upload:)/.test(field.kind)).map(([name]) => name);
}

/** The values a review card lists, with the catalogue's own field labels. */
export function reviewRows(action: Action, inputs: Inputs): [string, string][] {
  return Object.entries(inputs).map(([key, value]) => [action.inputs[key]?.label ?? key,
    clearsField(action.id, key, value) ? accountsText.noneValue : Array.isArray(value) ? value.join(", ") : String(value)]);
}
