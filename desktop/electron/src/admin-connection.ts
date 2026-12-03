// Where the Admin forwarder finds the primary (row A24).
//
// The token lives in the main process's memory only: nothing under CODEX_HOME holds it, because every
// `ragon` session runs as the user and can read that folder (a tool must never hold an `aud ragon-web`
// token). The sign-in calls `AdminSession.set` after it has the token and clears it on sign-out.
// The trust root is the launcher's pin store, `<CODEX_HOME>/nodes/<node id>/ca.pem` (ragon-rs/src/auth/pin.rs):
// the primary's certificate must chain to that pinned CA and carry the name that was dialled. The page reads none of it.

import fs from "node:fs";
import path from "node:path";

import type { AdminTarget } from "./admin-forward";

/** The signed-in primary: its address, its node id (names the pinned CA) and the token. Memory only. */
export class AdminSession {
  private current: AdminTarget | null = null;

  /** Remembers the primary after sign-in; a malformed value disconnects. */
  set(target: AdminTarget): void {
    const ok = [target?.url, target?.nodeId, target?.token].every((value) => typeof value === "string" && value.length > 0);
    this.current = ok ? { url: target.url, nodeId: target.nodeId, token: target.token } : null;
  }

  /** Sign-out: Admin mode is disconnected at once. */
  clear(): void {
    this.current = null;
  }

  async target(): Promise<AdminTarget | null> {
    return this.current;
  }
}

/** The pin store's file name for a node id: the same reduction as `pin::path` in the launcher. */
export function pinnedCaPath(home: string, nodeId: string): string {
  const safe = Array.from(nodeId, (c) => (/[A-Za-z0-9\-_.]/.test(c) ? c : "_")).join("").replace(/^\.+|\.+$/g, "");
  return path.join(home, "nodes", safe, "ca.pem");
}

/** The pinned CA (PEM) of `nodeId`, or null when the node was never pinned. */
export function pinnedCaFrom(home: string | null): (nodeId: string) => Promise<string | null> {
  return async (nodeId) => {
    if (!home) return null;
    try {
      const pem = fs.readFileSync(pinnedCaPath(home, nodeId), "utf8");
      return pem.includes("BEGIN CERTIFICATE") ? pem : null;
    } catch {
      return null;
    }
  };
}
