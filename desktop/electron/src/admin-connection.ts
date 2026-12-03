// Where the Admin forwarder finds the primary (row A24). Placeholder source, one file the sign-in will
// fill (see the row's Questions): `<CODEX_HOME>/admin-connection.json` holding `url`, `pin` and `token`
// (an `aud: ragon-web` token), mode 0600. Read on every request, so a sign-out that removes it
// disconnects Admin mode at once. The page never reads it.

import fs from "node:fs";
import path from "node:path";

import type { AdminTarget } from "./admin-forward";

export const ADMIN_CONNECTION_FILE = "admin-connection.json";

/** The target the file names, or null when it is missing, unreadable or lacks a field. */
export function adminConnectionFrom(home: string | null): () => Promise<AdminTarget | null> {
  return async () => {
    if (!home) return null;
    try {
      const value = JSON.parse(fs.readFileSync(path.join(home, ADMIN_CONNECTION_FILE), "utf8")) as Record<string, unknown>;
      const { url, pin, token } = value;
      return typeof url === "string" && typeof pin === "string" && typeof token === "string" && url && pin && token ? { url, pin, token } : null;
    } catch {
      return null;
    }
  };
}
