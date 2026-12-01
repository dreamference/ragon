// A step's commands as one folded row (spec DREAMFERENCE_APP_UI_MATCH R24): consecutive commands the
// agent ran are drawn as one row that opens on a click; the user's own `!` commands, messages and
// every other item stay where they are. Pure.
import type { ThreadItem } from "./protocol/v2/ThreadItem";

export type Block = { kind: "item"; item: ThreadItem } | { kind: "steps"; id: string; items: Extract<ThreadItem, { type: "commandExecution" }>[] };

const isStep = (item: ThreadItem): item is Extract<ThreadItem, { type: "commandExecution" }> => item.type === "commandExecution" && item.source !== "userShell";

/** The turn's items with each run of the agent's commands folded into one block. */
export function blocks(items: ThreadItem[]): Block[] {
  const out: Block[] = [];
  for (const item of items) {
    if (!isStep(item)) {
      out.push({ kind: "item", item });
      continue;
    }
    const last = out[out.length - 1];
    if (last?.kind === "steps") last.items.push(item);
    else out.push({ kind: "steps", id: item.id, items: [item] });
  }
  return out;
}

/** The folded row's words: what is running, or how many commands ran. */
export function stepsLabel(items: { command: string; status: string }[]): { text: string; command: string | null } {
  const running = items.filter((item) => item.status === "inProgress");
  if (running.length) return { text: items.length > 1 ? `Running commands (${items.length})` : "Running", command: running[running.length - 1].command };
  return { text: items.length === 1 ? "Ran a command" : `Ran ${items.length} commands`, command: null };
}
