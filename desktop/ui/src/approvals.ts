// What a command's approval card offers (DESKTOP_PARITY §9.5.9, DESKTOP §16 B8, specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §6.1, §10 G7):
// beside Deny, Allow once and Allow for this session, **Always allow commands starting with …** when the
// server proposes a rule for them (`proposedExecpolicyAmendment`, answered `acceptWithExecpolicyAmendment`;
// `ragon` keeps it in its rules, so it holds in later sessions), and a host to allow or block from now on
// when it proposes one (`proposedNetworkPolicyAmendments`, answered `applyNetworkPolicyAmendment`), never a
// host to allow at `/airgapped on`. For a `chat-repos` thread in the web host, `phoneChoices` drops
// session-wide and policy-amendment choices. When the server lists `availableDecisions`, only those are offered.
// Pure: no DOM.

export type CommandDecision =
  | "accept"
  | "acceptForSession"
  | "decline"
  | "cancel"
  | { acceptWithExecpolicyAmendment: { execpolicy_amendment: string[] } }
  | { applyNetworkPolicyAmendment: { network_policy_amendment: { host: string; action: "allow" | "deny" } } };

export interface ApprovalChoice {
  label: string;
  /** A longer line for the button's title: what the choice keeps. */
  title: string;
  decision: CommandDecision;
  primary?: boolean;
}

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);

/** Characters that are not seen, or that reorder the text around them. */
export const UNSEEN = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g;
/** An unseen character, written out. */
export const unseen = (char: string): string => (char === "\n" ? "\\n" : char === "\t" ? "\\t" : `\\u{${char.charCodeAt(0).toString(16)}}`);

/** A value on one line, with every unseen character written out. */
export const plainLine = (value: string): string => value.replace(UNSEEN, unseen);

/** A command prefix as the button shows it: its words joined, quoted where they hold a space. */
export function prefixLabel(prefix: string[]): string {
  const words = plainLine(prefix.map((word) => (/[\s"'\\]/.test(word) ? JSON.stringify(word) : word)).join(" "));
  return words.length > 60 ? `${words.slice(0, 59)}…` : words;
}

function amendmentOf(value: unknown): string[] | null {
  return Array.isArray(value) && value.length > 0 && value.every((word) => typeof word === "string") ? (value as string[]) : null;
}

/** The one field of an object that has no other; undefined when it has. */
function only(value: unknown, field: string): unknown {
  return isObject(value) && Object.entries(value).every(([key, entry]) => key === field || entry === null || entry === undefined) ? value[field] : undefined;
}

/** A host rule that says nothing besides its host and what to do with it. */
function hostRule(value: unknown): { host: string; action: "allow" | "deny" } | null {
  if (!isObject(value) || typeof value.host !== "string" || !value.host.trim()) return null;
  if (Object.entries(value).some(([key, entry]) => key !== "host" && key !== "action" && entry !== null && entry !== undefined)) return null;
  return value.action === "allow" || value.action === "deny" ? { host: value.host, action: value.action } : null;
}

/** The choices a command approval offers, in order. */
export function commandChoices(params: unknown, airgappedOn: boolean, offerDeny = false): ApprovalChoice[] {
  const p = isObject(params) ? params : {};
  const always: ApprovalChoice[] = [];
  const hosts: ApprovalChoice[] = [];
  const addPrefix = (prefix: string[]) => {
    if (always.length) return;
    always.push({ label: `Always allow ${prefixLabel(prefix)} …`, title: `Run commands starting with ${plainLine(prefix.join(" "))} without asking, in this and later sessions`, decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: prefix } } });
  };
  const addHost = (rule: { host: string; action: "allow" | "deny" }) => {
    if (rule.action === "allow" && airgappedOn) return;
    if (hosts.some((choice) => typeof choice.decision === "object" && "applyNetworkPolicyAmendment" in choice.decision && choice.decision.applyNetworkPolicyAmendment.network_policy_amendment.host === rule.host && choice.decision.applyNetworkPolicyAmendment.network_policy_amendment.action === rule.action)) return;
    const host = plainLine(rule.host);
    hosts.push({
      label: rule.action === "allow" ? `Always allow ${host}` : `Always block ${host}`,
      title: rule.action === "allow" ? `Let commands reach ${host} from now on without asking` : `Refuse ${host} to commands from now on`,
      decision: { applyNetworkPolicyAmendment: { network_policy_amendment: rule } },
    });
  };
  // A list that cannot be read offers nothing; only a request without one offers every answer.
  const listed = p.availableDecisions === undefined || p.availableDecisions === null ? null : Array.isArray(p.availableDecisions) ? p.availableDecisions : [];
  const plain = new Set<string>();
  if (listed) {
    for (const decision of listed) {
      if (typeof decision === "string") plain.add(decision);
      else {
        // Only an answer that is understood whole: one with more in it would be sent back as another.
        const prefix = amendmentOf(only(only(decision, "acceptWithExecpolicyAmendment"), "execpolicy_amendment"));
        if (prefix) addPrefix(prefix);
        const rule = hostRule(only(only(decision, "applyNetworkPolicyAmendment"), "network_policy_amendment"));
        if (rule) addHost(rule);
      }
    }
    // The ordinary shell prompt (no `approvalId`) is built from `default_available_decisions`, which lists
    // `accept` and `cancel` (aborting the turn) while omitting `decline`, though the response handler
    // accepts `decline` ("do not run it; the agent goes on"). Behind `shellApprovalDeny`, on by default. Core's explicit lists (WriteStdin and
    // Execve: Approved/Abort, and they carry an `approvalId`) stay authoritative and get no Deny.
    if (offerDeny && plain.has("cancel") && !plain.has("decline") && (p.approvalId === undefined || p.approvalId === null)) plain.add("decline");
  } else {
    for (const decision of ["accept", "acceptForSession", "decline", "cancel"]) plain.add(decision);
    const prefix = amendmentOf(p.proposedExecpolicyAmendment);
    if (prefix) addPrefix(prefix);
    for (const rule of Array.isArray(p.proposedNetworkPolicyAmendments) ? p.proposedNetworkPolicyAmendments : []) {
      const parsed = hostRule(rule);
      if (parsed) addHost(parsed);
    }
  }
  const choices: ApprovalChoice[] = [];
  // Codex's order: Deny first, then Allow once, then the wider allowances; stopping the turn last.
  if (plain.has("decline")) choices.push({ label: "Deny", title: "Do not run it; the agent goes on", decision: "decline" });
  if (plain.has("accept")) choices.push({ label: "Allow once", title: "Run it this once", decision: "accept", primary: true });
  if (plain.has("acceptForSession")) choices.push({ label: "Allow for this session", title: "Run it, and the same again, without asking until this session ends", decision: "acceptForSession" });
  choices.push(...always, ...hosts);
  if (plain.has("cancel")) choices.push({ label: "Stop the turn", title: "Do not run it, and stop the turn", decision: "cancel" });
  return choices;
}

/** The choices a file-change approval offers, in order. */
export const FILE_CHOICES: ApprovalChoice[] = [
  { label: "Deny", title: "Do not apply them; the agent goes on", decision: "decline" },
  { label: "Allow once", title: "Apply these changes", decision: "accept", primary: true },
  { label: "Allow for this session", title: "Apply these, and later changes, without asking until this session ends", decision: "acceptForSession" },
  { label: "Stop the turn", title: "Do not apply them, and stop the turn", decision: "cancel" },
];

/**
 * Keep only once-only choices for a chat-repos checkout in the web host (specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §6.1, §10 G7):
 * drops session-wide approval (`acceptForSession`) and every policy-amendment choice.
 */
export function phoneChoices(choices: readonly ApprovalChoice[]): ApprovalChoice[] {
  return choices.filter((choice) => typeof choice.decision === "string" && choice.decision !== "acceptForSession");
}
