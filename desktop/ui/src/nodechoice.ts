// The start-up screen's node picker: when `ragon app-server` exits because several Ragon nodes
// answered and none is chosen, the window lists them and the user picks one (NODE §6.3). The
// launcher's refusal is the signal; the list and the choice go through `node/list` and `node/use`.

import type { NodeEntry } from "./bridge";

/** Whether the agent's last messages say it stopped for want of a chosen node. */
export function needsNodeChoice(lines: string[]): boolean {
  // The launcher's two refusals (ragon-rs/src/node.rs `choose`): several nodes and none remembered, or the remembered node gone.
  return lines.some((line) => line.includes("Several Ragon nodes are on this network") || /The remembered node, .*, is not on this network/.test(line));
}

/**
 * What `ragon app-server` says while the primary is away (ragon-rs/src/node.rs `Down::waiting`), or
 * null when it does not wait for that, or no longer: its next progress line replaces it.
 */
export function primaryWait(lines: string[]): string | null {
  const last = lines.filter((line) => line.startsWith("⏳ ")).at(-1);
  return last?.startsWith("⏳ Waiting for the primary (") ? last.slice(2) : null;
}

/** The nodes the user can pick from: those the list offers a choice for. */
export function pickable(nodes: NodeEntry[]): NodeEntry[] {
  return nodes.filter((node) => node.choice);
}

/** The other nodes Home's location menu lists: pickable ones this window is not using, by name. */
export function otherNodeChoices(nodes: NodeEntry[]): { name: string; choice: string }[] {
  return pickable(nodes).filter((node) => !node.inUse).map((node) => ({ name: node.name || `node ${node.id.slice(0, 8)}`, choice: node.choice as string }));
}
