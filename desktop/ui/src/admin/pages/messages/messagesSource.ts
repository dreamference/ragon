/** One logged message, as the admin API's `GET /api/admin/messages` returns it. */
export interface LoggedMessage { time: number; direction: "in" | "out"; chat: string; sender: string; text: string }
export interface MessageLog { enabled: boolean; messages: LoggedMessage[]; truncated: boolean }

/** Reads the answer fail closed: a shape this page does not know shows nothing. */
export function parseMessageLog(body: unknown): MessageLog | undefined {
  if (typeof body !== "object" || body === null) return undefined;
  const { enabled, messages, truncated } = body as Record<string, unknown>;
  if (typeof enabled !== "boolean" || !Array.isArray(messages)) return undefined;
  const kept: LoggedMessage[] = [];
  for (const item of messages) {
    if (typeof item !== "object" || item === null) return undefined;
    const { time, direction, chat, sender, text } = item as Record<string, unknown>;
    if (typeof time !== "number" || (direction !== "in" && direction !== "out")
      || typeof chat !== "string" || typeof sender !== "string" || typeof text !== "string") return undefined;
    kept.push({ time, direction, chat, sender, text });
  }
  return { enabled, messages: kept, truncated: truncated === true };
}

/** The web page's source: the admin API with the signed-in account's token. A refusal (the 404 a non-admin gets) is an error, never an empty page. */
export async function webMessageLog(): Promise<unknown> {
  const token = localStorage.getItem("ragon.account.token");
  const headers: Record<string, string> = { Accept: "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const reply = await fetch("/api/admin/messages", { method: "GET", headers, credentials: "same-origin", cache: "no-store", redirect: "error" });
  if (reply.status !== 200) throw new Error("refused");
  return reply.json();
}
