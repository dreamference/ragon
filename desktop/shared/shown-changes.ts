// The list of files of a change as an approval names it: what a card shows, what its answer carries
// in `seen`, and what the host compares it with before it sends the answer. The cards and the hosts
// use this one function, so two spellings of the same change (`move_path` left out, or null) are the
// same on both ends. No imports: it runs in a page, in Electron and in an editor's extension host.

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);
const absent = (value: unknown): boolean => value === null || value === undefined;
/** Whether an object has only these fields; one that is null says nothing. */
const only = (value: Json, known: readonly string[]): boolean => Object.entries(value).every(([key, entry]) => known.includes(key) || absent(entry));
const named = (value: unknown): value is string => typeof value === "string" && value.trim() !== "";

/** One file of a change, without its text. */
export interface ShownChange {
  path: string;
  kind: { type: "add" | "delete" | "update"; move_path?: string };
}

/**
 * The files of a list of changes, or null when the list, or anything in it, is not known here or
 * cannot be read: such an entry could ask for anything. `texts`: each entry has to bring its diff, as
 * the server's does; the list in an answer comes without them.
 */
export function shownChanges(changes: unknown, texts: "with texts" | "without texts"): ShownChange[] | null {
  if (!Array.isArray(changes) || changes.length === 0) return null;
  const shown: ShownChange[] = [];
  for (const entry of changes as unknown[]) {
    if (!isObject(entry) || !isObject(entry.kind) || !named(entry.path)) return null;
    if (!only(entry, texts === "with texts" ? ["path", "kind", "diff"] : ["path", "kind"])) return null;
    if (texts === "with texts" && typeof entry.diff !== "string") return null;
    const { type } = entry.kind;
    if (type === "add" || type === "delete") {
      if (!only(entry.kind, ["type"])) return null;
      shown.push({ path: entry.path, kind: { type } });
    } else if (type === "update") {
      // `movePath` is an older server's spelling.
      const moves = [entry.kind.move_path, entry.kind.movePath].filter((move) => !absent(move));
      if (!only(entry.kind, ["type", "move_path", "movePath"]) || !moves.every((move) => named(move) && move === moves[0])) return null;
      shown.push({ path: entry.path, kind: { type, ...(moves.length ? { move_path: moves[0] as string } : {}) } });
    } else return null;
  }
  return shown;
}
