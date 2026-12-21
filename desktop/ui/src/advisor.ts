// The app side of the advisor (rulings 72, 73, 87): the session's "Advisor" line and the words `/advisor`
// answers in. The state comes from `ragon advise --status` (electron/src/advisor.ts); "waiting" is a
// consult in flight: the hook's own run ("Advisor on <node> is reviewing (up to N min)", the launcher's
// statusMessage) or a `/advisor <question>` the window itself asked.

import type { AdvisorStatus } from "./bridge";

/** The prefix of the hook statusMessage the launcher registers (ragon-advise `status_message`). */
export const HOOK_STATUS_PREFIX = "Advisor on ";

/** Whether a hook run's statusMessage is the advisor's. */
export const isAdvisorHook = (statusMessage: string | null | undefined): boolean => typeof statusMessage === "string" && statusMessage.startsWith(HOOK_STATUS_PREFIX);

export type AdvisorLine = { state: "off" | "on" | "waiting" | "unknown"; text: string };

/** The session view's Advisor line: off, on (with the node and level) or waiting (with the node when known). */
export function advisorLine(status: AdvisorStatus | null, waiting: boolean): AdvisorLine {
  const node = status?.node ?? null;
  if (waiting) return { state: "waiting", text: node ? `waiting for ${node}` : "waiting for the advisor" };
  if (!status || status.state === "unknown") return { state: "unknown", text: "unknown" };
  if (status.state === "off") {
    return { state: "off", text: status.level === "off" ? "off (advisor.level is off)" : "off (no advisor node)" };
  }
  return { state: "on", text: `on (${node}, ${status.level === "verdict" ? "verdict only" : "auto"})` };
}
