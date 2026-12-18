// The Older-Mac mode label of a node on an older Mac (owner ruling S29: slower, and clearly labelled).
// The launcher decides it from the engine's own /model_info (`gpu_path` "fallback", one session) and
// leaves the sentence for the page (`slower_mode` in the start answer); the page only shows it, in
// the line that already names the node, shortened when space is tight, the full sentence on hover.

export interface SlowerModeLabel {
  /** The short form for the node line. */
  text: string;
  /** The launcher's own sentence. */
  detail: string;
}

export function slowerModeLabel(line: string | null | undefined): SlowerModeLabel | null {
  const detail = typeof line === "string" ? line.trim() : "";
  if (!detail.startsWith("Older-Mac mode")) return null;
  return {
    text: detail.includes("one conversation") ? "Older-Mac mode: older Mac, one conversation at a time" : "Older-Mac mode: older Mac",
    detail,
  };
}
