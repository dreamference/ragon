// The first-run message of browser use in Work (BROWSER_USE §5.2, §9.1; row BU28, P4.7). The launcher
// writes `$CODEX_HOME/browser/first-run.json` at every app start in which browser use is on, naming
// the browser and system found; this file reads it, decides whether it was shown, and bounds what is
// displayed. No file means browser use is off for this window. Pure.

export interface BrowserFirstRun {
  /** One per browser and system ("chrome-linux", "clean-node-linux"); a new key is a new first run. */
  key: string;
  title: string;
  lines: string[];
}

const MAX_NOTICE_BYTES = 64 * 1024;
const MAX_BASE64_CHARS = 4 * Math.ceil(MAX_NOTICE_BYTES / 3);
const MAX_LINES = 8;
const MAX_LINE = 600;
const KEY = /^[a-z0-9-]{1,48}$/;

/** The note from the file's text; null when it is not the launcher's shape. */
export function parseFirstRun(text: string | null | undefined): BrowserFirstRun | null {
  if (!text || text.length > MAX_NOTICE_BYTES || new TextEncoder().encode(text).byteLength > MAX_NOTICE_BYTES) return null;
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) return null;
  const { key, title, lines } = value as Record<string, unknown>;
  if (typeof key !== "string" || !KEY.test(key) || typeof title !== "string" || !Array.isArray(lines)) return null;
  if (!title.trim() || title.length > 120 || lines.length === 0 || lines.length > MAX_LINES) return null;
  if (!lines.every((line): line is string => typeof line === "string" && line.trim() !== "" && line.length <= MAX_LINE)) return null;
  return { key, title, lines };
}

/** The file's text from the desktop host's bounded base64 answer. */
export function decodeFirstRun(dataBase64: string | null | undefined): string | null {
  if (!dataBase64 || dataBase64.length > MAX_BASE64_CHARS) return null;
  try {
    const bytes = Uint8Array.from(atob(dataBase64), (char) => char.charCodeAt(0));
    if (bytes.byteLength > MAX_NOTICE_BYTES) return null;
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}

/** Whether the note is still to be shown: browser use is on (there is a note) and its key was not seen. */
export function firstRunToShow(note: BrowserFirstRun | null, seen: readonly string[]): BrowserFirstRun | null {
  return note && !seen.includes(note.key) ? note : null;
}

/** The keys seen so far with this one added, kept short. */
export function withSeen(seen: readonly string[], key: string): string[] {
  return [...seen.filter((entry) => entry !== key), key].slice(-20);
}
