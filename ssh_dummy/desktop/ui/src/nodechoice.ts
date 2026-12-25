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

/**
 * The machine whose model server the launcher waits for (`progress_line` in ragon-rs/src/lib.rs), and
 * whether that is this one; null before it says so. A client has no `ragon-admin` to start it with.
 */
export function modelWait(lines: string[]): { node: string; here: boolean } | null {
  const last = lines.filter((line) => line.startsWith("⏳ ")).at(-1);
  const url = last?.match(/^⏳ Waiting for the model server at (https?:\/\/\S+): \d+s/)?.[1];
  if (!url || !URL.canParse(url)) return null;
  const node = new URL(url).hostname;
  return { node, here: node === "localhost" || node === "[::1]" || node.startsWith("127.") };
}

/**
 * Whether a connection failed as macOS refuses an app the local network (#1690): "No route to host" by
 * its number there. A node that is off gives the same error, so this says what may be, not what is.
 */
export function mayLackLocalNetwork(lines: string[]): boolean {
  return lines.some((line) => line.includes("(os error 65)"));
}

/** The nodes the user can pick from: those the list offers a choice for. */
export function pickable(nodes: NodeEntry[]): NodeEntry[] {
  return nodes.filter((node) => node.choice);
}

/** The other nodes Home's location menu lists: pickable ones this window is not using, by name. */
export function otherNodeChoices(nodes: NodeEntry[]): { name: string; choice: string }[] {
  return pickable(nodes).filter((node) => !node.inUse).map((node) => ({ name: node.name || `node ${node.id.slice(0, 8)}`, choice: node.choice as string }));
}
