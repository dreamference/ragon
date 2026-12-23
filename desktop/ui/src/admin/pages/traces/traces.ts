// What the primary's trace routes answer (`Traces` and `Trace` in ragon-rs/web/admin-rest-types.json), checked
// before the page draws it: names, times and counts, never words.
export interface TraceRoot { component: string; operation: string; durationNs: number | null; outcome: string | null; errorKind: string | null }
export interface TraceSummary {
  id: string; startMs: number; root: TraceRoot | null; spans: number; errors: number; retries: number; firstWordNs: number | null;
}
export interface Chart { unit: string; points: [number, number][] }
export interface ErrorCount { component: string; outcome: string; errorKind: string | null; count: number }
export interface Overview {
  traces: TraceSummary[]; total: number; charts: Record<string, Chart>; nodeCharts: Record<string, Chart> | null;
  errors: ErrorCount[]; written: number; dropped: Record<string, number>;
}
export interface Span extends TraceRoot { missing: false; depth: number; id: string; offsetNs: number; attempt: number | null }
export interface MissingSpan { missing: true; depth: number; id: string }
export interface Trace {
  id: string; startMs: number; spans: (Span | MissingSpan)[]; total: number;
  firstWordNs: number | null; engineFirstTokenNs: number | null; queueWaitNs: number | null;
}

export const TRACE_DAYS = [1, 7, 14] as const;
/** The span shown when a trace has more than the primary sends is only counted; the depth drawn stops here. */
export const MAX_INDENT = 12;

class BadAnswer extends Error {}
type Fields = Record<string, unknown>;
function object(value: unknown): Fields {
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw new BadAnswer("object");
  return value as Fields;
}
function list(value: unknown): unknown[] {
  if (!Array.isArray(value)) throw new BadAnswer("list");
  return value;
}
function count(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) throw new BadAnswer("number");
  return value;
}
function word(value: unknown): string {
  if (typeof value !== "string") throw new BadAnswer("text");
  return value;
}
const orNull = <T>(value: unknown, read: (value: unknown) => T): T | null => (value === null || value === undefined ? null : read(value));

function root(value: unknown): TraceRoot {
  const from = object(value);
  return {
    component: word(from.component), operation: word(from.operation), durationNs: orNull(from.duration_ns, count),
    outcome: orNull(from.outcome, word), errorKind: orNull(from.error_kind, word),
  };
}

function charts(value: unknown): Record<string, Chart> {
  return Object.fromEntries(Object.entries(object(value)).map(([name, raw]) => {
    const chart = object(raw);
    const points = list(chart.points).map((point): [number, number] => {
      const [at, reading] = list(point);
      if (typeof reading !== "number" || !Number.isFinite(reading)) throw new BadAnswer("point");
      return [count(at), reading];
    });
    return [name, { unit: word(chart.unit), points }];
  }));
}

export function parseOverview(value: unknown): Overview {
  const from = object(value);
  return {
    traces: list(from.traces).map(raw => {
      const trace = object(raw);
      return {
        id: word(trace.id), startMs: count(trace.start_ms), root: orNull(trace.root, root), spans: count(trace.spans),
        errors: count(trace.errors), retries: count(trace.retries), firstWordNs: orNull(trace.first_word_ns, count),
      };
    }),
    total: count(from.total),
    charts: charts(from.charts),
    nodeCharts: orNull(from.nodeCharts, charts),
    errors: list(from.errors).map(raw => {
      const error = object(raw);
      return { component: word(error.component), outcome: word(error.outcome), errorKind: orNull(error.error_kind, word), count: count(error.count) };
    }),
    written: count(from.written),
    dropped: Object.fromEntries(Object.entries(object(from.dropped)).map(([reason, n]) => [reason, count(n)])),
  };
}

export function parseTrace(value: unknown): Trace {
  const from = object(value);
  return {
    id: word(from.id), startMs: count(from.start_ms), total: count(from.total),
    spans: list(from.spans).map(raw => {
      const span = object(raw);
      const at = { depth: count(span.depth), id: word(span.span_id) };
      if (span.missing === true) return { missing: true as const, ...at };
      return { missing: false as const, ...at, ...root(span), offsetNs: count(span.offset_ns), attempt: orNull(span.attempt, count) };
    }),
    firstWordNs: orNull(from.first_word_ns, count),
    engineFirstTokenNs: orNull(from.engine_first_token_ns, count),
    queueWaitNs: orNull(from.queue_wait_ns, count),
  };
}

/** The charts the page draws, in this order; one the node did not send, or sent empty, says so. */
export const CHARTS = [
  "ragon.client.first_word", "ragon.engine.first_token", "ragon.queue.wait", "ragon.engine.queue_depth",
  "ragon.engine.output_speed", "ragon.engine.sessions", "ragon.node.memory_free", "ragon.node.memory_pressure",
  "ragon.node.memory_used", "ragon.node.disk_used", "ragon.node.temperature", "ragon.node.power", "ragon.operation.errors",
] as const;
export type ChartName = (typeof CHARTS)[number];
export const chartOf = (overview: Overview, name: ChartName): Chart | undefined => {
  const chart = Object.hasOwn(overview.charts, name) ? overview.charts[name]
    : overview.nodeCharts && Object.hasOwn(overview.nodeCharts, name) ? overview.nodeCharts[name] : undefined;
  return chart?.points.length ? chart : undefined;
};
