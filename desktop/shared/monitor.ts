export type MonitorState = "ok" | "degraded" | "down" | "off" | "unknown";

export interface MonitorChip {
  state: MonitorState;
  requests?: { running?: number; queue?: number };
  /** The items that are not ok, as `name: detail`, for the chip's tooltip. */
  lines: string[];
}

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
    if (record.items.length > 128) return { state: "unknown", lines: [] };
    for (const item of record.items) {
      if (typeof item !== "object" || item === null) continue;
      const entry = item as Record<string, unknown>;
      if (entry.name === "engine_counters" && (entry.state === "ok" || entry.state === "degraded")) {
        const values = entry.values as Record<string, unknown> | null;
        const running = counter(values?.num_running_reqs), queue = counter(values?.num_queue_reqs);
        if (running !== undefined || queue !== undefined) requests = { running, queue };
      }
      if (lines.length >= 8 || typeof entry.name !== "string" || stateOf(entry.state) === "ok") continue;
      const detail = typeof entry.detail === "string" && entry.detail ? `: ${entry.detail}` : "";
      lines.push(`${entry.name.slice(0, 80)} ${stateOf(entry.state)}${detail.slice(0, 160)}`);
    }
  }
  return { state: stateOf(node?.state), lines, ...(requests ? { requests } : {}) };
}

function counter(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

export const maxMonitorBytes = 1 << 20;

/** Both hosts read the same monitor document, including responses without a length header. */
export async function readMonitor(fetcher: typeof fetch, url: string): Promise<MonitorChip> {
  const unknown: MonitorChip = { state: "unknown", lines: [] };
  try {
    const response = await fetcher(url, { signal: AbortSignal.timeout(20_000), redirect: "error" });
    if (!response.ok || !response.body || Number(response.headers.get("content-length")) > maxMonitorBytes) {
      await response.body?.cancel();
      return unknown;
    }
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let bytes = 0, text = "";
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) return chipFrom(JSON.parse(text + decoder.decode()));
        bytes += value.byteLength;
        if (bytes > maxMonitorBytes) {
          await reader.cancel();
          return unknown;
        }
        text += decoder.decode(value, { stream: true });
      }
    } finally {
      reader.releaseLock();
    }
  } catch {
    return unknown;
  }
}
