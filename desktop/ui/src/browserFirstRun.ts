// The first-run message of browser use in Work (BROWSER_USE §5.2, §9.1; row BU28, P4.7). The launcher
// writes it into the running server's own record at every app start in which browser use is on, naming
// the browser and system found, and the app hands it over (`bridge.browserStatus`); this file checks
// its shape, decides whether it was shown, and bounds what is displayed. No message means browser use
// is off for this window. Pure.

export interface BrowserFirstRun {
  /** One per browser and system ("chrome-linux", "clean-node-linux"); a new key is a new first run. */
  key: string;
  title: string;
  lines: string[];
}

const MAX_LINES = 8;
const MAX_LINE = 600;
const KEY = /^[a-z0-9-]{1,48}$/;

/** The launcher's message; null when it is not the launcher's shape. */
export function parseFirstRun(value: unknown): BrowserFirstRun | null {
  if (typeof value !== "object" || value === null) return null;
  const { key, title, lines } = value as Record<string, unknown>;
  if (typeof key !== "string" || !KEY.test(key) || typeof title !== "string" || !Array.isArray(lines)) return null;
  const words = lines.filter((line): line is string => typeof line === "string" && line.trim() !== "");
  if (words.length === 0) return null;
  return { key, title: title.slice(0, 120), lines: words.slice(0, MAX_LINES).map((line) => line.slice(0, MAX_LINE)) };
}

/** Whether the note is still to be shown: browser use is on (there is a note) and its key was not seen. */
export function firstRunToShow(note: BrowserFirstRun | null, seen: readonly string[]): BrowserFirstRun | null {
  return note && !seen.includes(note.key) ? note : null;
}

/** The keys seen so far with this one added, kept short. */
export function withSeen(seen: readonly string[], key: string): string[] {
  return [...seen.filter((entry) => entry !== key), key].slice(-20);
}
