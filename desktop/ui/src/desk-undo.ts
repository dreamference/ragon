// The logic behind "Undo this change" and "Undo the whole task" (specs/DREAMFERENCE_RAGON_DESK_WORK.md §6.2, §7.3),
// apart from the page: what the buttons may do for a list of snapshots, and one undo run against any
// `ragon desk undo` caller, so the buttons can be tested without a window. Pure: no DOM.

import type { DeskUndoRecord } from "./bridge";

export interface DeskUndoApi {
  list: (dir: string) => Promise<DeskUndoRecord[]>;
  change: (dir: string) => Promise<{ restored: number; savedPresent: number | null }>;
  task: (dir: string) => Promise<{ restored: number; savedPresent: number | null }>;
  /** Brings back what the last `change` undid. */
  back: (dir: string) => Promise<{ restored: number; savedPresent: number | null }>;
}

export interface DeskUndoState {
  /** The folder has a snapshot to go back to (the last change, or a whole-task undo to bring back). */
  canChange: boolean;
  /** The task has a start to go back to. */
  canTask: boolean;
  /** The newest entry is an "Undo this change": what it undid can be brought back. */
  canBack: boolean;
}

/** What the buttons may do, from the folder's snapshots (oldest first). */
export function undoState(records: readonly DeskUndoRecord[]): DeskUndoState {
  const any = records.length > 0;
  return { canChange: any, canTask: records.some((record) => record.kind === "before_change" && record.task_start === true), canBack: records.at(-1)?.stepped_to !== undefined };
}

/** How the program begins where it lost the result of an undo (desktop/electron/src/desk-undo.ts): it may have worked. */
const UNSURE = /^It is not certain that the undo worked\. /;

/** The words for a refusal or a failure: the program's own sentence, without a path of ours or a code. */
export function undoErrorWords(error: unknown): string {
  const said = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  const line = said.split("\n")[0].replace(/^Error invoking remote method '[^']*':\s*(Error:\s*)?/, "").trim();
  if (UNSURE.test(line)) return line;
  return line ? `Undo did not work: ${line.charAt(0).toLowerCase()}${line.slice(1)}` : "Undo did not work.";
}

export type DeskUndoOutcome = { ok: true; message: string } | { ok: false; message: string };

const SAID = {
  change: "The change was undone. Press it again to go one change further back.",
  task: "The whole task was undone. “Undo this change” brings it back.",
  back: "The change is back.",
};

/** Runs one undo, then the page's refresh of the folder's files and preview; never throws. */
export async function runDeskUndo(kind: "change" | "task" | "back", dir: string, api: DeskUndoApi, refresh: () => void | Promise<void>): Promise<DeskUndoOutcome> {
  try {
    await api[kind](dir);
  } catch (error) {
    const message = undoErrorWords(error);
    // The files may be other ones now, and they are what the message says to look at.
    if (UNSURE.test(message)) await Promise.resolve().then(refresh).catch(() => undefined);
    return { ok: false, message };
  }
  try {
    await refresh();
  } catch {
    // The files list is read again by the folder's next change; the undo itself worked.
  }
  return { ok: true, message: SAID[kind] };
}
