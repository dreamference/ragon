// The Older-Mac mode label of a node on an older Mac (owner ruling S29: slower, and clearly labelled).
// The launcher decides it from the engine's own /model_info (`gpu_path` "fallback", one session) and
// leaves the sentence for the page (`slower_mode` in the start answer); the page only shows it, in
// the line that already names the node, shortened when space is tight, the full sentence on hover.

import type { DesktopMessage } from "./i18n/desktopMessages";

export interface SlowerModeLabel {
  /** The short form for the node line. */
  text: string;
  /** The launcher's own sentence. */
  detail: string;
}

export function slowerModeLabel(line: string | null | undefined, words?: (key: DesktopMessage) => string): SlowerModeLabel | null {
  const detail = typeof line === "string" ? line.trim() : "";
  if (!detail.startsWith("Older-Mac mode")) return null;
  const cap = /limited to (\d+K) tokens of context/.exec(detail)?.[1];
  const text = ["Older-Mac mode", cap ? `${cap} context` : "older Mac"].join(": ") + (detail.includes("one conversation") ? ", one conversation at a time" : "");
  if (!words) return { text, detail };
  const limits = [cap ? words("olderMacContext").replace("{size}", cap) : null, detail.includes("one conversation") ? words("oneConversation") : null].filter(Boolean).join(", ");
  return { text: limits ? `${words("olderMacMode")}: ${limits}` : words("olderMacMode"), detail };
}
