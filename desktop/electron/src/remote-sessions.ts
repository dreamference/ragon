import fs from "node:fs";
import path from "node:path";
import { parse } from "smol-toml";

import type { Requester } from "../../shared/login";

export type RemoteSessionsAction =
  | { action: "status" | "enable" | "disable" | "pair" }
  | { action: "pair-status"; code: string }
  | { action: "clients"; environmentId: string; cursor: string | null }
  | { action: "revoke"; environmentId: string; clientId: string };

/** Read the desktop user's release switch at app-server startup. */
export function remoteSessionsEnabled(home: string | null): boolean {
  if (!home) return false;
  try {
    const { features } = parse(fs.readFileSync(path.join(home, "config.toml"), "utf8"));
    return !!features && typeof features === "object" && "remote_sessions" in features && features.remote_sessions === true;
  } catch {
    return false;
  }
}

function identifier(value: string): string {
  if (typeof value !== "string" || !/^[\w-]{1,256}$/.test(value)) throw new Error("Invalid remote session identifier.");
  return value;
}

/** Desktop-only requests. The shared renderer and web policy still refuse remoteControl/*. */
export async function remoteSessionsRequest(server: Requester, enabled: boolean, action: RemoteSessionsAction): Promise<unknown> {
  if (!enabled) {
    if (action.action === "status") return null;
    throw new Error("Remote sessions are switched off.");
  }

  async function request(method: string, params: object = {}) {
    const reply = await server.request(`remoteControl/${method}`, params) as { result?: unknown; error?: { message?: string } } | null;
    if (reply?.error || reply?.result === undefined) throw new Error(reply?.error?.message || "The remote session request failed.");
    return reply.result;
  }

  switch (action.action) {
    case "status": return request("status/read");
    case "enable": return request("enable");
    case "disable": return request("disable");
    case "pair": return request("pairing/start", { manualCode: true });
    case "pair-status": return request("pairing/status", { manualPairingCode: identifier(action.code) });
    case "clients": {
      if (action.cursor !== null && (typeof action.cursor !== "string" || action.cursor.length > 256)) throw new Error("Invalid remote session cursor.");
      return request("client/list", { environmentId: identifier(action.environmentId), cursor: action.cursor, limit: 100 });
    }
    case "revoke": return request("client/revoke", { environmentId: identifier(action.environmentId), clientId: identifier(action.clientId) });
    default: throw new Error("Unknown remote sessions action.");
  }
}
