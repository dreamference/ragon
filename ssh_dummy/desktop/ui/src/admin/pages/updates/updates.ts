import type { Action, Inputs } from "../../transport";

/** One kept version: `id` names it exactly, `version` is what people read. */
export interface KeptVersion { id: string; version: string }

/** `host.check`'s `rollback`, the answer of `ragon-rescue --offer` on the node. */
export interface RollbackOffer {
  state: string;
  enabled: boolean | undefined;
  installed?: KeptVersion;
  previous?: KeptVersion;
  stops: string[];
  modelLoads: boolean;
  /** The node's root helper can do it; else an administrator types `command` there. */
  button: boolean;
  command: string;
}

const record = (value: unknown): Record<string, unknown> | undefined =>
  value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;

function version(value: unknown): KeptVersion | undefined {
  const found = record(value);
  return typeof found?.id === "string" && found.id !== "" && typeof found.version === "string"
    ? { id: found.id, version: found.version || found.id } : undefined;
}

/** Null: the node never set up the kept versions, so the older restore is its only way back. */
export function parseRollbackOffer(fields: unknown): RollbackOffer | null {
  const checked = record(fields);
  if (!checked || checked.rollback === undefined || checked.rollback === null) return null;
  const offer = record(checked.rollback);
  return {
    state: typeof offer?.state === "string" ? offer.state : "unknown",
    enabled: typeof offer?.enabled === "boolean" ? offer.enabled : undefined,
    installed: version(offer?.installed),
    previous: version(offer?.previous),
    stops: Array.isArray(offer?.stops) ? offer.stops.filter(name => typeof name === "string") : [],
    // Where the node does not say, it may.
    modelLoads: offer?.model_loads !== false,
    button: offer?.button === true,
    command: typeof offer?.command === "string" ? offer.command : "",
  };
}

/** What the section shows for an offer. */
export type RollbackView = "nothing" | "offer" | "noPrevious" | "unfinished" | "unknown";

export function rollbackView(offer: RollbackOffer): RollbackView {
  if (offer.enabled === false) return "nothing";
  if (offer.enabled === undefined || !offer.installed || ["none", "repair", "unknown"].includes(offer.state)) return "unknown";
  if (offer.state !== "stable") return "unfinished";
  return offer.previous ? "offer" : "noPrevious";
}

/** What the page calls the two versions: two builds of one version need their exact names. */
export function versionNames(installed: KeptVersion, previous: KeptVersion): [string, string] {
  return installed.version === previous.version ? [installed.id, previous.id] : [installed.version, previous.version];
}

/** The older restore's form: the two confirmed versions belong to the button and are nothing to type. */
export function withoutVersions(action: Action): Action {
  const { installed: _installed, previous: _previous, ...inputs } = action.inputs;
  return { ...action, inputs };
}

export const rollbackInputs = (node: string, installed: KeptVersion, previous: KeptVersion): Inputs =>
  ({ nodes: [node], installed: installed.id, previous: previous.id });
