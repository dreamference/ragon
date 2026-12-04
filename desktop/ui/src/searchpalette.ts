// The search palette's rules (APP_UI_MATCH F023, F024, F029, F030): it searches every chat, Ask and
// Work alike, the current mode's first; its rows are one list the arrow keys walk, chats, then pages,
// then quick actions; Enter runs the highlighted row.

export interface PaletteThread { id: string; ask: boolean; updatedAt: number }

/** The ids of the chats the palette lists: the mode on screen first, in the sidebar's order, then the other mode's, newest first. */
export function paletteOrder(inMode: readonly string[], all: readonly PaletteThread[], ask: boolean): string[] {
  const seen = new Set(inMode);
  const others = all.filter((thread) => thread.ask !== ask && !seen.has(thread.id)).sort((a, b) => b.updatedAt - a.updatedAt);
  return [...inMode, ...others.map((thread) => thread.id)];
}

/** The row after a key press: Down and Up wrap round, Home and End go to the ends; -1 when there is no row. */
export function moveHighlight(current: number, count: number, key: string): number {
  if (count <= 0) return -1;
  if (key === "ArrowDown") return current < 0 ? 0 : (current + 1) % count;
  if (key === "ArrowUp") return current <= 0 ? count - 1 : current - 1;
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  return Math.min(Math.max(current, 0), count - 1);
}
