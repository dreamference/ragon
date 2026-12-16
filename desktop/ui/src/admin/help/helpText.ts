// Help texts, docs links and the "Ask Ragon" context for Admin mode (RQ-43.1, RQ-43.2, RQ-43.3).
// English source until the translation table lands; every value below is keyed so the table can take it in one step.
import { localized } from "../../i18n";
import type { Action } from "../transport";

export const helpEn = localized({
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
    "node.user.stop": "Stops one signed-in device, active session or user API key on the primary accounts store and leaves a notice for the account.",
    "cert.list": "Reads verified TLS certificate metadata for the selected node and all-users API key metadata from the primary without reading private keys or exposing key values.",
    "cert.renew": "Renews a selected certificate once authoritative provider renewal enforcement is enabled.",
    "cert.revoke": "Revokes a selected certificate once authoritative relying-service revocation enforcement is enabled.",
    "admin.key.list": "Lists active scoped Admin API key names, allowed actions, expiry and last use for the signed-in admin.",
    "admin.key.revoke": "Revokes one scoped Admin API key of the signed-in admin so it can no longer call Admin actions.",
  } as Record<string, string>,
  fieldHelp: {
    "server.stop.port": "Stop only the server on this port. Leave empty to stop the default one.",
    "node.user.reset.name": "The account that gets the reset link.",
    "node.user.reset.channel": "The person's own chat that receives the link. Leave empty to get a hand-over link.",
    "node.user.invite.role": "What the new account may do. Admin lets the person manage this node.",
    "node.user.stop.name": "The user account whose device, session or API key will be stopped.",
    "node.user.stop.device": "The signed-in device name to sign out across sessions.",
    "node.user.stop.key": "The opaque account API key reference to revoke on the primary store.",
    "node.user.stop.session": "The active session identifier to terminate.",
    "cert.renew.cert": "The certificate entry selected from the fleet certificate inventory.",
    "cert.revoke.cert": "The certificate entry selected from the fleet certificate inventory.",
    "admin.key.revoke.key": "The name of the scoped Admin API key to revoke.",
  } as Record<string, string>,
});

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
