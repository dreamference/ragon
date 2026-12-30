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

/** The blocks between a turn's last message of the user's and its answer: the work its "Worked for" row folds. */
export function workBlocks(all: Block[], answerId: string): Set<string> {
  const id = (block: Block) => (block.kind === "steps" ? block.id : block.item.id);
  const end = all.findIndex((block) => id(block) === answerId);
  let start = end;
  while (start > 0) {
    const before = all[start - 1];
    if (before.kind === "item" && before.item.type === "userMessage") break;
    start -= 1;
  }
  return new Set(all.slice(start, Math.max(end, 0)).map(id));
}

const RESULTS: ReadonlySet<ThreadItem["type"]> = new Set(["fileChange", "imageGeneration", "plan", "exitedReviewMode"]);

/** What a turn made for the user, not only did: files, pictures, a plan, a review. The "Worked for" row never hides it. */
export const isResult = (block: Block): boolean => block.kind === "item" && RESULTS.has(block.item.type);

/** The folded row's words: what is running, or how many commands ran. */
export function stepsLabel(items: { command: string; status: string }[]): { text: string; command: string | null } {
  const running = items.filter((item) => item.status === "inProgress");
  if (running.length) return { text: items.length > 1 ? `Running commands (${items.length})` : "Running", command: running[running.length - 1].command };
  const waiting = items.find((item) => item.status === "waitingForApproval");
  if (waiting) return { text: "Waiting for approval", command: waiting.command };
  return { text: items.length === 1 ? "Ran a command" : `Ran ${items.length} commands`, command: null };
}

/** "Worked for 4s", "Worked for 1m 05s", "Worked for 2h 3m": the grey line above a finished turn's answer; null when the length is not known or under a second. */
export function workedFor(durationMs: number | null | undefined): string | null {
  if (durationMs === null || durationMs === undefined || !Number.isFinite(durationMs) || durationMs < 1000) return null;
  const seconds = Math.round(durationMs / 1000);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const rest = seconds % 60;
  if (hours > 0) return `Worked for ${hours}h ${minutes}m`;
  if (minutes > 0) return `Worked for ${minutes}m ${String(rest).padStart(2, "0")}s`;
  return `Worked for ${rest}s`;
}
