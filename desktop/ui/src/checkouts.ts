// Two threads on one checkout (DESKTOP_PARITY §4.5 item 28, DESKTOP §16 B9): when another thread is
// working in the folder the shown thread (or a new one) works in, the window names it and pauses
// hand-off. A thread's folder is its worktree's after a hand-off (`turnCwd`), else its own. Pure: no DOM.

import type { WorktreeLink } from "./prefs";
import type { WorkState } from "./store";

import { isWorking } from "./store";
import { turnCwd } from "./worktrees";

const trimmed = (folder: string) => folder.replace(/[\\/]+$/, "") || folder;

/** Whether two folders are one checkout's: the same folder, or one inside the other. */
export function sameCheckout(a: string, b: string): boolean {
  const x = trimmed(a);
  const y = trimmed(b);
  return x === y || x.startsWith(`${y}/`) || y.startsWith(`${x}/`) || x.startsWith(`${y}\\`) || y.startsWith(`${x}\\`);
}

export const workingChats = (state: WorkState, self: string | null) =>
  Object.values(state.threads).filter(({ thread }) =>
    thread.id !== self && !thread.parentThreadId && !thread.ephemeral && isWorking(state, thread.id));

/**
 * The other threads working now in `folder`'s checkout, by id: top-level threads only (a subagent
 * works for its parent), never `self`.
 */
export function busyHere(state: WorkState, links: Record<string, WorktreeLink>, folder: string | null, self: string | null): string[] {
  if (!folder) return [];
  return workingChats(state, self)
    .filter((view) => sameCheckout(turnCwd(links[view.thread.id]) ?? view.thread.cwd, folder))
    .map((view) => view.thread.id);
}

// Git resolves the roots on disk. Match their Windows spelling the same way worktree paths
// are compared by the main process.
export const checkoutKey = (root: string) => /^[a-z]:[\\/]|^\\\\/i.test(root)
  ? trimmed(root).replace(/\\/g, "/").toLowerCase()
  : root;

type CheckoutState = { state: WorkState; links: Record<string, WorktreeLink> };

/** Find running chats in either checkout. Read again after looking up roots in case a turn started. */
export async function busyInCheckouts(
  read: () => CheckoutState,
  roots: string[],
  self: string | null,
  enclosingRoot: (folder: string) => Promise<string | null>,
): Promise<string[]> {
  if (!roots.length) return [];
  const targets = new Set(roots.map(checkoutKey));
  const resolved = new Map<string, string | null>();
  while (true) {
    const { state, links } = read();
    const matching: string[] = [];
    const missing = new Set<string>();
    for (const { thread } of workingChats(state, self)) {
      const link = links[thread.id];
      const folder = link?.checkout ?? thread.cwd;
      const root = link?.location === "local" ? link.source : resolved.get(folder);
      if (root === undefined) missing.add(folder);
      else if (root && targets.has(checkoutKey(root))) matching.push(thread.id);
    }
    if (matching.length || !missing.size) return matching;
    await Promise.all([...missing].map(async (folder) => {
      resolved.set(folder, await enclosingRoot(folder));
    }));
  }
}
