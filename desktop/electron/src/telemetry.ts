// The desktop's part of a turn's trace (specs/DREAMFERENCE_OBSERVABILITY.md O2, O3, §2.1), behind
// `[features] telemetry`, off by default: then nothing here is made, no socket, no ID and no field
// on a message. On, the main process gives each turn the page sends a trace of its own after the
// message passed the policy, records `desktop.send` (from the page's click to the end of the turn)
// and `desktop.ipc` (from here to the app-server's answer), and names the latter as the parent in the
// request's `trace`, the app-server protocol's own field.
//
// A record holds numbers, generated IDs and words of closed tables, never text of the user. Records
// go to the local writer (ragon-rs/log/src/telemetry) over its private endpoint for this component,
// framed as its Rust producer frames them. Nothing waits for it: what does not fit in the bounded
// queue, or finds no writer, is dropped and counted.

import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { parse as parseToml } from "smol-toml";

/** The caps of ragon-rs/log/src/telemetry/mod.rs. */
export const RECORD_MAX_BYTES = 4096;
export const QUEUE_MAX_BYTES = 64 * 1024;
export const QUEUE_MAX_RECORDS = 256;
/** How long an absent writer is left alone, and how long one may take nothing before it is given up. */
const RETRY_MS = 1000;
/** Turns followed at once; the oldest is let go beyond it. */
const OPEN_MAX = 256;
/** A page that says it waited longer than this is not believed. */
const WAITED_MAX_MS = 10 * 60 * 1000;

/** Only `[features] telemetry = true` in the home's `config.toml` switches telemetry on. */
export function telemetryOn(home: string | null): boolean {
  if (!home) return false;
  try {
    const features = parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8")).features;
    return typeof features === "object" && features !== null && "telemetry" in features && features.telemetry === true;
  } catch {
    return false;
  }
}

/** The writer's folder, as `telemetry::default_dir` finds it; null without a home. */
export function telemetryDir(env: NodeJS.ProcessEnv = process.env, platform: NodeJS.Platform = process.platform): string | null {
  const absolute = (dir: string | undefined) => (dir && (platform === "win32" ? path.win32 : path.posix).isAbsolute(dir) ? dir : null);
  if (platform === "win32") {
    const local = absolute(env.LOCALAPPDATA);
    return local && path.win32.join(local, "dreamference", "logs", "telemetry");
  }
  const home = absolute(env.HOME ?? os.homedir());
  const state = absolute(env.XDG_STATE_HOME) ?? (home && path.posix.join(home, ".local", "state"));
  return state && path.posix.join(state, "dreamference", "logs", "telemetry");
}

/** The writer's endpoint for one component (telemetry/ipc.rs): a socket in its folder, a named pipe on Windows. */
export function endpoint(dir: string, component: string, platform: NodeJS.Platform = process.platform): string {
  if (platform !== "win32") return path.posix.join(dir, `${component}.sock`);
  const id = createHash("sha256").update(Buffer.from(dir, "utf16le")).digest("hex").slice(0, 32);
  return `\\\\.\\pipe\\ragon-telemetry-${id}-${component}`;
}

export type Outcome = "ok" | "error" | "cancelled" | "disconnected";
export type ErrorKind = "invalid_request" | "unavailable" | "internal";

/** A finished span as the schema names its fields (OBSERVABILITY §2.1). */
export interface SpanRecord {
  schema_version: 1;
  ts: number;
  component: "app";
  operation: "desktop.send" | "desktop.ipc";
  trace_id: string;
  span_id: string;
  parent_span_id?: string;
  outcome: Outcome;
  error_kind?: ErrorKind;
  duration_ns: number;
  bytes?: number;
  count?: number;
}

/** An event of the root span: how long the first word of the answer took. */
export interface FirstWordRecord {
  schema_version: 1;
  ts: number;
  component: "app";
  operation: "desktop.send";
  trace_id: string;
  span_id: string;
  duration_ns: number;
  severity: "info";
}

function frame(value: object): Buffer | null {
  const payload = Buffer.from(JSON.stringify(value), "utf8");
  if (payload.length + 4 > RECORD_MAX_BYTES) return null;
  const head = Buffer.alloc(4);
  head.writeUInt32BE(payload.length);
  return Buffer.concat([head, payload]);
}

type Dropped = Partial<Record<"record_too_large" | "queue_full" | "unavailable", number>>;

/** The way to the writer: `emit` returns at once. */
export class Producer {
  private socket: net.Socket | null = null;
  private retryAt = 0;
  private bytes = 0;
  private records = 0;
  /** What was dropped since the start, told under a name of this producer's own. */
  readonly dropped: Dropped = {};
  private readonly id = randomBytes(8).toString("hex");
  /** Whether `dropped` holds more than the present connection was told. */
  private untold = false;

  constructor(private readonly address: string) {}

  emit(record: SpanRecord | FirstWordRecord): void {
    const framed = frame(record);
    if (!framed) return this.drop("record_too_large");
    if (this.records >= QUEUE_MAX_RECORDS || this.bytes + framed.length > QUEUE_MAX_BYTES) return this.drop("queue_full");
    const socket = this.connected();
    if (!socket) return this.drop("unavailable");
    // Whether the last connection was read, or died with a report in its buffer, cannot be seen from
    // here: each one is told the totals, and the writer counts what is new (tracker #1577).
    const report = this.untold && Object.keys(this.dropped).length > 0 ? frame({ producer: this.id, dropped: this.dropped }) : null;
    this.untold = false;
    if (report) socket.write(report);
    this.records += 1;
    this.bytes += framed.length;
    socket.write(framed, (error) => {
      this.records -= 1;
      this.bytes -= framed.length;
      if (error) this.drop("unavailable");
    });
  }

  /** Sends what is queued and lets the connection go. */
  close(): void {
    this.socket?.end();
    this.socket = null;
  }

  private drop(reason: keyof Dropped): void {
    this.dropped[reason] = (this.dropped[reason] ?? 0) + 1;
    this.untold = true;
  }

  private connected(): net.Socket | null {
    if (this.socket) return this.socket;
    if (Date.now() < this.retryAt) return null;
    this.retryAt = Date.now() + RETRY_MS;
    const socket = net.connect(this.address);
    this.socket = socket;
    this.untold = true;
    // The app never stays open for it.
    socket.unref();
    socket.setTimeout(RETRY_MS, () => {
      if (socket.writableLength > 0) socket.destroy(new Error("the telemetry writer stalled"));
    });
    // Each queued write is told of the failure and counts itself.
    socket.on("error", () => {});
    socket.on("close", () => {
      if (this.socket === socket) this.socket = null;
    });
    return socket;
  }
}

/** The clocks and the random IDs, replaced in tests. */
export interface Sources {
  /** UTC Unix time in milliseconds. */
  now(): number;
  /** A monotonic clock in nanoseconds. */
  elapsed(): bigint;
  random(bytes: number): Buffer;
}

const REAL: Sources = { now: () => Date.now(), elapsed: () => process.hrtime.bigint(), random: randomBytes };

interface OpenTurn {
  traceId: string;
  sendSpan: string;
  ipcSpan: string;
  /** How long the page held it before this process saw it, in nanoseconds. */
  before: number;
  /** When this process saw it: UTC milliseconds, and the monotonic clock. */
  seen: number;
  seenAt: bigint;
  bytes: number;
  count: number;
  thread: string | null;
  /** The request's id until it is answered, then the turn's. */
  request: string | null;
  turn: string | null;
  /** Whether the first word of its answer was seen. */
  spoken: boolean;
}

const objectOf = (value: unknown): Record<string, unknown> => (typeof value === "object" && value !== null ? (value as Record<string, unknown>) : {});
const textOf = (value: unknown): string | null => (typeof value === "string" ? value : null);

const TURN_OUTCOMES: Record<string, Outcome> = { completed: "ok", interrupted: "cancelled", failed: "error" };

/** Follows the turns the page sends, from the click to their end, and records both spans of each. */
export class TurnTraces {
  private open: OpenTurn[] = [];
  /** Turns that ended before the answer that names them came, by turn id, while a request waits. */
  private readonly ended = new Map<string, Outcome>();

  constructor(
    private readonly record: (record: SpanRecord | FirstWordRecord) => void,
    private readonly sources: Sources = REAL,
  ) {}

  /** A turn the policy let through: gives the request its trace. `waitedMs`: how long the page held it. */
  begin(message: Record<string, unknown>, waitedMs: unknown): void {
    if (message.method !== "turn/start" || message.id === undefined) return;
    const seen = this.sources.now();
    const before = typeof waitedMs === "number" && waitedMs >= 0 && waitedMs <= WAITED_MAX_MS ? waitedMs : 0;
    const params = objectOf(message.params);
    const input = Array.isArray(params.input) ? params.input : [];
    const turn: OpenTurn = {
      traceId: this.id(16), sendSpan: this.id(8), ipcSpan: this.id(8),
      before: Math.round(before * 1e6), seen, seenAt: this.sources.elapsed(),
      bytes: input.reduce<number>((sum, item) => sum + Buffer.byteLength(textOf(objectOf(item).text) ?? "", "utf8"), 0),
      count: input.length, thread: textOf(params.threadId), request: JSON.stringify(message.id), turn: null, spoken: false,
    };
    message.trace = { traceparent: `00-${turn.traceId}-${turn.ipcSpan}-01` };
    this.open.push(turn);
    if (this.open.length > OPEN_MAX) this.open.shift();
  }

  /** The request could not be written to the app-server. */
  unsent(id: unknown): void {
    this.answered(id, "disconnected", null, "unavailable");
  }

  /** An answer of the app-server. */
  response(value: unknown): void {
    const { id, result, error } = objectOf(value);
    if (error === undefined) return this.answered(id, "ok", textOf(objectOf(objectOf(result).turn).id));
    const code = objectOf(error).code;
    this.answered(id, "error", null, code === -32600 || code === -32602 ? "invalid_request" : "internal");
  }

  /** The first piece of an answer's text; of the text only whether there is any is read. */
  private firstWord(params: unknown): void {
    const { threadId, turnId, delta } = objectOf(params);
    if (typeof delta !== "string" || delta === "") return;
    // The words may come before the answer that names the turn.
    const turn = this.open.find((o) => o.turn !== null && o.turn === turnId) ?? this.open.find((o) => o.turn === null && o.thread !== null && o.thread === threadId);
    if (!turn || turn.spoken) return;
    turn.spoken = true;
    const since = Number(this.sources.elapsed() - turn.seenAt);
    this.record({
      schema_version: 1, ts: Math.round(turn.seen * 1e6 + since), component: "app", operation: "desktop.send",
      trace_id: turn.traceId, span_id: turn.sendSpan, duration_ns: Math.round(turn.before + since), severity: "info",
    });
  }

  /** A notification of the app-server: `turn/completed` ends a turn. */
  notification(method: string, params: unknown): void {
    if (method === "item/agentMessage/delta" && this.open.some((o) => !o.spoken)) return this.firstWord(params);
    if (method !== "turn/completed" || this.open.length === 0) return;
    const { threadId, turn } = objectOf(params);
    const id = textOf(objectOf(turn).id);
    const outcome = TURN_OUTCOMES[String(objectOf(turn).status)];
    if (!id || !outcome) return;
    if (this.open.some((o) => o.request !== null && o.thread === threadId)) this.ended.set(id, outcome);
    this.finish((o) => o.turn === id, outcome);
  }

  /** The app-server is gone, and with it every open turn. */
  disconnected(): void {
    for (const turn of this.open) if (turn.request !== null) this.ipc(turn, "disconnected");
    this.finish(() => true, "disconnected");
    this.ended.clear();
  }

  private id(bytes: number): string {
    let value = this.sources.random(bytes);
    while (value.every((b) => b === 0)) value = this.sources.random(bytes);
    return value.toString("hex");
  }

  private answered(id: unknown, outcome: Outcome, turnId: string | null, kind?: ErrorKind): void {
    const key = JSON.stringify(id);
    const turn = this.open.find((o) => o.request === key);
    if (!turn) return;
    turn.request = null;
    turn.turn = turnId;
    this.ipc(turn, outcome, kind);
    const early = turnId === null ? undefined : this.ended.get(turnId);
    if (outcome !== "ok") this.finish((o) => o === turn, outcome, kind);
    else if (early) this.finish((o) => o === turn, early);
    if (!this.open.some((o) => o.request !== null)) this.ended.clear();
  }

  private ipc(turn: OpenTurn, outcome: Outcome, kind?: ErrorKind): void {
    this.span(turn, "desktop.ipc", turn.seen * 1e6, Number(this.sources.elapsed() - turn.seenAt), outcome, kind);
  }

  private finish(which: (turn: OpenTurn) => boolean, outcome: Outcome, kind?: ErrorKind): void {
    for (const turn of this.open.filter(which)) {
      this.span(turn, "desktop.send", turn.seen * 1e6 - turn.before, turn.before + Number(this.sources.elapsed() - turn.seenAt), outcome, kind);
    }
    this.open = this.open.filter((turn) => !which(turn));
  }

  private span(turn: OpenTurn, operation: SpanRecord["operation"], ts: number, duration: number, outcome: Outcome, kind?: ErrorKind): void {
    const root = operation === "desktop.send";
    this.record({
      schema_version: 1, ts: Math.round(ts), component: "app", operation,
      trace_id: turn.traceId, span_id: root ? turn.sendSpan : turn.ipcSpan,
      ...(root ? {} : { parent_span_id: turn.sendSpan }),
      outcome, ...(kind ? { error_kind: kind } : {}), duration_ns: Math.round(duration),
      ...(root ? { bytes: turn.bytes, count: turn.count } : {}),
    });
  }
}
