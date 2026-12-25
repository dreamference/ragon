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

const MAX_LINES = 8;
const MAX_LINE = 600;
const KEY = /^[a-z0-9-]{1,48}$/;

/** Where the launcher writes the note, from the folder of the agent's own files. */
export function firstRunPath(codexHome: string): string {
  return `${codexHome.replace(/[\\/]+$/, "")}/browser/first-run.json`;
}

/** The launcher's note that browser use is off only in the user's own settings, so `@Browser` may turn it on for a chat (§10.3). */
export function switchablePath(codexHome: string): string {
  return `${codexHome.replace(/[\\/]+$/, "")}/browser/switchable.json`;
}

/** Whether the launcher enabled the composer, and whether it can switch browser use on. */
export function parseBrowserComposer(text: string | null): boolean | null {
  if (text === null) return null;
  try {
    const value = JSON.parse(text) as { switchable?: unknown } | null;
    return typeof value?.switchable === "boolean" ? value.switchable : null;
  } catch {
    return null;
  }
}

/** The note from the file's text; null when it is not the launcher's shape. */
export function parseFirstRun(text: string | null | undefined): BrowserFirstRun | null {
  if (!text) return null;
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  if (typeof value !== "object" || value === null) return null;
  const { key, title, lines } = value as Record<string, unknown>;
  if (typeof key !== "string" || !KEY.test(key) || typeof title !== "string" || !Array.isArray(lines)) return null;
  const words = lines.filter((line): line is string => typeof line === "string" && line.trim() !== "");
  if (words.length === 0) return null;
  return { key, title: title.slice(0, 120), lines: words.slice(0, MAX_LINES).map((line) => line.slice(0, MAX_LINE)) };
}

/** The file's text from `fs/readFile`'s base64 answer. */
export function decodeFirstRun(dataBase64: string | null | undefined): string | null {
  if (!dataBase64) return null;
  try {
    const bytes = Uint8Array.from(atob(dataBase64), (char) => char.charCodeAt(0));
    return new TextDecoder().decode(bytes);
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
