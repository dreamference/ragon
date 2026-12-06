// Help texts, docs links and the "Ask Ragon" context for Admin mode (RQ-43.1, RQ-43.2, RQ-43.3).
// English source until the translation table lands; every value below is keyed so the table can take it in one step.
import type { Action } from "../transport";

export const helpEn = {
  ask: "Ask Ragon",
  askHint: "Opens Ask with this page's context. Ragon explains and suggests; it never runs an admin action.",
  docs: "Read the documentation",
  help: "What is this?",
  actionHelp: {
    status: "Shows a summary of the node: what runs, what is healthy and what needs attention.",
    "server.start": "Starts the model server on the node with its configured options after checking host safety.",
    "server.stop": "Stops the model server on the node. Running requests end; the port is freed.",
    "node.user.reset": "Sends the person a reset link and signs the account out on every device.",
    "node.user.invite": "Creates a single-use invitation. The person chooses their own password.",
  } as Record<string, string>,
  fieldHelp: {
    "server.stop.port": "Stop only the server on this port. Leave empty to stop the default one.",
    "node.user.reset.name": "The account that gets the reset link.",
    "node.user.reset.channel": "The person's own chat that receives the link. Leave empty to get a hand-over link.",
    "node.user.invite.role": "What the new account may do. Admin lets the person manage this node.",
  } as Record<string, string>,
};

/** The key of one field's help text. */
export const fieldKey = (action: string, field: string): string => `${action}.${field}`;

/** Help text for an action, or undefined when the table has none. */
export const actionHelp = (action: Pick<Action, "id">): string | undefined => helpEn.actionHelp[action.id];

/** Help text for one field of an action, or undefined when the table has none. */
export const fieldHelp = (action: string, field: string): string | undefined => helpEn.fieldHelp[fieldKey(action, field)];

/** Every help key an action needs: the action's own and one per field. */
export const requiredKeys = (action: Pick<Action, "id" | "inputs">): string[] =>
  [action.id, ...Object.keys(action.inputs).map(field => fieldKey(action.id, field))];

/** Whether a key has its text. */
export const hasHelp = (key: string): boolean => key in helpEn.actionHelp || key in helpEn.fieldHelp;

/** The docs page of an area: a relative path in the user docs, never an address of a node. */
export const docsLink = (area: string, action?: string): string =>
  `docs/admin/${encodeURIComponent(area)}.md${action ? `#${encodeURIComponent(action.replace(/\./g, "-"))}` : ""}`;

export interface AskContext { area: string; node: string; action?: Pick<Action, "id" | "label" | "inputs"> }

/**
 * The prompt "Ask Ragon" opens Ask with: the area, the node's name, the action and its field labels.
 * It carries no entered value, no credential and no address: Ragon explains and never calls `/api/admin/*`.
 */
export function askPrompt({ area, node, action }: AskContext): string {
  const lines = [`I am on the "${area}" page of Admin mode, looking at the node "${node}".`];
  if (action) {
    lines.push(`I am looking at the action "${action.label}" (${action.id}).`);
    const fields = Object.values(action.inputs).map(field => field.label);
    if (fields.length) lines.push(`Its fields: ${fields.join(", ")}.`);
    const text = actionHelp(action);
    if (text) lines.push(`The page says: ${text}`);
  }
  lines.push("Please explain what this does and what I should check first. Do not run anything.");
  return lines.join("\n");
}
