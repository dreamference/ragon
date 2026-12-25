// The palette's commands and keyboard handling, pure so a test can drive them without a page.
import { areas, type Area } from "../english";
import type { Action } from "../transport";
import { palette } from "./strings";

export interface Command { id: string; label: string; area: Area; action?: string }

/** Every area, then every action the node's catalogue offers: all of Admin is reachable from here. */
export function commandsFor(catalogue: Action[]): Command[] {
  const ids = Object.keys(areas) as Area[];
  return [
    ...ids.map(area => ({ id: `area:${area}`, label: palette.area(areas[area]), area })),
    ...catalogue.map(action => ({ id: `action:${action.id}`, label: palette.action(action.label, areas[action.area]), area: action.area, action: action.id })),
  ];
}

/** Case-insensitive match of every word of the query, best (earliest) hits first; an empty query lists all. */
export function filterCommands(commands: Command[], query: string): Command[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return commands;
  return commands
    .map((command, order) => ({ command, order, at: words.map(word => command.label.toLowerCase().indexOf(word)) }))
    .filter(item => item.at.every(at => at >= 0))
    .sort((a, b) => Math.min(...a.at) - Math.min(...b.at) || a.order - b.order)
    .map(item => item.command);
}

/** Ctrl or Cmd with K opens the palette; the page binds it once. */
export const opensPalette = (event: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">) =>
  event.key.toLowerCase() === "k" && (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey;

export interface PaletteState { open: boolean; query: string; index: number }
export const closed: PaletteState = { open: false, query: "", index: 0 };

/** One keystroke: Arrow keys wrap, Home and End jump, Escape closes; Enter is the caller's (it needs the list). */
export function press(state: PaletteState, key: string, count: number): PaletteState {
  if (!state.open) return state;
  const last = Math.max(count - 1, 0);
  switch (key) {
    case "ArrowDown": return { ...state, index: state.index >= last ? 0 : state.index + 1 };
    case "ArrowUp": return { ...state, index: state.index <= 0 ? last : state.index - 1 };
    case "Home": return { ...state, index: 0 };
    case "End": return { ...state, index: last };
    case "Escape": return closed;
    default: return state;
  }
}

/** A new query restarts at the top. */
export const typed = (state: PaletteState, query: string): PaletteState => ({ ...state, query, index: 0 });
