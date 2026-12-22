// The node monitor's chip (MONITORING §5.1): the main process reads `GET /api/monitor/status` from
// `ragon web` on this machine (loopback, port 3100, the route the web page's JSON comes from) and
// answers the chip's state and the items that are not ok. Nothing here is an app-server request,
// so ragon-rs/web/policy.json (which vets those) is not asked; the window's one channel carries
// only the message type `monitor/status`. No Electron here, so this tests on its own.

export const MONITOR_PATH = "/api/monitor/status";
/** The status page the chip opens. */
export const MONITOR_PAGE_PATH = "/status";

/** A signed-in session with `ragon web` on this machine: its port and its session cookie. */
export interface WebSession {
  port: number;
  cookie: string;
}
/** Gives the session; `fresh` asks for a new sign-in (the cookie was refused). */
export type SessionSource = (fresh: boolean) => Promise<WebSession | null>;

/** The URL of the status route on the port `ragon web` serves on. */
export function monitorUrl(port: number): string {
  return `http://127.0.0.1:${port}${MONITOR_PATH}`;
}

export type MonitorState = "ok" | "degraded" | "down" | "off" | "unknown";

export interface MonitorChip {
  state: MonitorState;
  /** The items that are not ok, as `name: detail`, for the chip's tooltip. */
  lines: string[];
  requests?: { running?: number; queue?: number };
}

export const maxMonitorBytes = 1 << 20;
const maxMonitorItems = 128;

const STATES: ReadonlyArray<string> = ["ok", "degraded", "down", "off", "unknown"];

function stateOf(value: unknown): MonitorState {
  return typeof value === "string" && STATES.includes(value) ? (value as MonitorState) : "unknown";
}

/** The chip from the document of `monitor status --json`; unknown for anything else. */
export function chipFrom(document: unknown): MonitorChip {
  if (typeof document !== "object" || document === null) return { state: "unknown", lines: [] };
  const record = document as Record<string, unknown>;
  const node = record.node as Record<string, unknown> | undefined;
  const lines: string[] = [];
  let requests: MonitorChip["requests"];
  if (Array.isArray(record.items)) {
    if (record.items.length > maxMonitorItems) return { state: "unknown", lines: [] };
    for (const item of record.items) {
      if (typeof item !== "object" || item === null) continue;
      const entry = item as Record<string, unknown>;
      if (entry.name === "engine_counters" && (entry.state === "ok" || entry.state === "degraded")
        && entry.values !== null && typeof entry.values === "object") {
        const { num_running_reqs, num_queue_reqs } = entry.values as Record<string, unknown>;
        const running = counter(num_running_reqs), queue = counter(num_queue_reqs);
        if (running !== undefined || queue !== undefined) requests = { running, queue };
      }
      if (lines.length >= 8 || typeof entry.name !== "string" || stateOf(entry.state) === "ok") continue;
      const detail = typeof entry.detail === "string" && entry.detail ? `: ${entry.detail}` : "";
      lines.push(`${entry.name.slice(0, 80)} ${stateOf(entry.state)}${detail.slice(0, 160)}`);
    }
  }
  return { state: stateOf(node?.state), lines, ...(requests && { requests }) };
}

function counter(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

async function boundedMonitorDocument(response: Response): Promise<unknown> {
  const body = response.body;
  if (!response.ok || !body || Number(response.headers.get("content-length")) > maxMonitorBytes) {
    await body?.cancel();
    return null;
  }
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let bytes = 0;
  let text = "";
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) return JSON.parse(text + decoder.decode());
      bytes += value.byteLength;
      if (bytes > maxMonitorBytes) {
        await reader.cancel();
        return null;
      }
      text += decoder.decode(value, { stream: true });
    }
  } finally {
    reader.releaseLock();
  }
}

/**
 * Asks `ragon web` for the monitor's status with a session cookie (the route is signed-in only,
 * ragon-rs/web/src/server.rs): signs in once more when the cookie is refused. Unknown when it
 * does not answer or there is no session, with the reason when `ragon web` refused one.
 */
export async function monitorChip(fetcher: typeof fetch, session: SessionSource): Promise<MonitorChip> {
  const unknown: MonitorChip = { state: "unknown", lines: [] };
  try {
    for (const fresh of [false, true]) {
      let signedIn: WebSession | null;
      try {
        signedIn = await session(fresh);
      } catch (err) {
        // `ragon web` runs and gives the app no session: the chip's tooltip says why.
        return { state: "unknown", lines: [`node monitor: ${err instanceof Error ? err.message : String(err)}`.slice(0, 240)] };
      }
      if (!signedIn) return unknown;
      const response = await fetcher(monitorUrl(signedIn.port), {
        headers: { Cookie: signedIn.cookie },
        signal: AbortSignal.timeout(20_000),
        redirect: "error",
      });
      if (response.status === 401 && !fresh) {
        await response.body?.cancel();
        continue;
      }
      return chipFrom(await boundedMonitorDocument(response));
    }
    return unknown;
  } catch {
    return unknown;
  }
}
