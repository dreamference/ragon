// The desktop's part of a turn's trace (telemetry.ts), through the real AppServer against a
// stand-in `ragon` and a stand-in writer. The records are those of the shared fixture, which the
// Rust writer's own reader checks too (ragon-rs/log/tests/telemetry_desktop.rs).

import { once } from "node:events";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ForView } from "./api";
import { AppServer } from "./server";
import { nodeScript } from "./test-ragon";
import { Producer, TurnTraces, endpoint, telemetryDir, telemetryOn, type FirstWordRecord, type SpanRecord } from "./telemetry";

const VECTORS = path.join(import.meta.dirname, "../../../ragon-rs/vectors/logging");
const read = (file: string) => JSON.parse(fs.readFileSync(path.join(VECTORS, file), "utf8"));
const SENTINELS = read("telemetry-v1.json").content as { name: string; input: string; expected_bytes: number }[];

/** Clocks at a fixed time and IDs that count up. */
function fixed() {
  let next = 0;
  const clock = { ms: 1_800_000_000_000, ns: 0n };
  return {
    clock,
    pass(ms: number) {
      clock.ms += ms;
      clock.ns += BigInt(ms) * 1_000_000n;
    },
    sources: { now: () => clock.ms, elapsed: () => clock.ns, random: (n: number) => Buffer.alloc(n, ++next) },
  };
}

const start = (id: number, thread = "t1", texts = ["hello"]) => ({ id, method: "turn/start", params: { threadId: thread, input: texts.map((text) => ({ type: "text", text })) } }) as Record<string, unknown>;
const done = (turn: string, status: string, thread = "t1") => ({ threadId: thread, turn: { id: turn, status, items: [], error: null } });

describe("a turn's two spans", () => {
  let spans: SpanRecord[];
  let words: FirstWordRecord[];
  let time: ReturnType<typeof fixed>;
  let traces: TurnTraces;
  beforeEach(() => {
    spans = [];
    time = fixed();
    words = [];
    traces = new TurnTraces((record) => ("severity" in record ? words.push(record) : spans.push(record)), time.sources);
  });
  const short = () => spans.map((s) => [s.operation, s.outcome, s.error_kind]);

  it("are the shared fixture's records, for an answered, an interrupted and a refused turn", () => {
    const texts = SENTINELS.map((s) => s.input);
    traces.begin(start(1, "t1", texts), 5);
    time.pass(20);
    traces.response({ id: 1, result: { turn: { id: "u1" } } });
    time.pass(3000);
    traces.notification("turn/completed", done("u1", "completed"));
    traces.begin(start(2), 0);
    time.pass(1);
    traces.response({ id: 2, result: { turn: { id: "u2" } } });
    time.pass(2);
    traces.notification("turn/completed", done("u2", "interrupted"));
    traces.begin(start(3), 0);
    time.pass(4);
    traces.response({ id: 3, error: { code: -32600, message: texts[0] } });
    expect(spans).toEqual(read("desktop-spans.json"));
    expect(spans[1].bytes).toBe(SENTINELS.reduce((sum, s) => sum + s.expected_bytes, 0));
  });

  it("say once how long the first word took, from the click, also when it comes before the turn's name", () => {
    const say = (turnId: string, delta: string, threadId = "t1") => traces.notification("item/agentMessage/delta", { threadId, turnId, itemId: "m", delta });
    traces.begin(start(1), 5);
    time.pass(20);
    traces.response({ id: 1, result: { turn: { id: "u1" } } });
    time.pass(400);
    say("other", "x");
    say("u1", "");
    expect(words).toEqual([]);
    say("u1", "secret words");
    time.pass(100);
    say("u1", "more");
    expect(words).toEqual(read("desktop-first-word.json"));
    traces.begin(start(2, "t2"), 0);
    time.pass(7);
    say("u2", "early", "t2");
    expect(words.map((w) => w.duration_ns)).toEqual([425_000_000, 7_000_000]);
  });

  it("end when the turn ends before its answer came, and when the server goes away", () => {
    traces.begin(start(1), undefined);
    traces.notification("turn/completed", done("u1", "failed"));
    expect(spans).toEqual([]);
    traces.response({ id: 1, result: { turn: { id: "u1" } } });
    expect(short()).toEqual([["desktop.ipc", "ok", undefined], ["desktop.send", "error", undefined]]);

    spans.length = 0;
    traces.begin(start(2), undefined);
    traces.begin(start(3, "t2"), undefined);
    traces.response({ id: 3, result: { turn: { id: "u3" } } });
    traces.disconnected();
    expect(short().slice(1)).toEqual([["desktop.ipc", "disconnected", undefined], ["desktop.send", "disconnected", undefined], ["desktop.send", "disconnected", undefined]]);
    traces.disconnected();
    expect(spans).toHaveLength(4);
  });

  it("take no waiting time that is not a short one", () => {
    for (const at of [undefined, "1", Number.NaN, Infinity, -1, 11 * 60 * 1000]) {
      traces.begin(start(1), at);
      traces.unsent(1);
      expect(spans.pop()).toMatchObject({ operation: "desktop.send", ts: time.clock.ms * 1e6, duration_ns: 0, error_kind: "unavailable" });
    }
  });

  it("follow turns only", () => {
    const message: Record<string, unknown> = { id: 1, method: "thread/start", params: {} };
    traces.begin(message, undefined);
    traces.response({ id: 1, result: { thread: { id: "t" } } });
    expect([message.trace, spans]).toEqual([undefined, []]);
  });
});

describe("the switch and the writer's place", () => {
  it("only the boolean true switches it on", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-tel-switch-"));
    try {
      expect(telemetryOn(home)).toBe(false);
      for (const [text, on] of [["[features]\ntelemetry = true\n", true], ["features.telemetry = true\n", true], ["[features]\ntelemetry = false\n", false], ['[features]\ntelemetry = "true"\n', false], ["[features]\ntelemetry = 1\n", false], ["telemetry = true\n", false], ["[features]\ntelemetry = true\nbroken", false]] as const) {
        fs.writeFileSync(path.join(home, "config.toml"), text);
        expect(telemetryOn(home), text).toBe(on);
      }
      expect(telemetryOn(null)).toBe(false);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("is the Rust writer's on each platform", () => {
    expect(telemetryDir({ HOME: "/h" }, "linux")).toBe("/h/.local/state/dreamference/logs/telemetry");
    expect(telemetryDir({ HOME: "/h", XDG_STATE_HOME: "/s" }, "linux")).toBe("/s/dreamference/logs/telemetry");
    expect(telemetryDir({ HOME: "/h", XDG_STATE_HOME: "relative" }, "darwin")).toBe("/h/.local/state/dreamference/logs/telemetry");
    expect(telemetryDir({ LOCALAPPDATA: "C:\\L" }, "win32")).toBe("C:\\L\\dreamference\\logs\\telemetry");
    expect(telemetryDir({}, "win32")).toBeNull();
    expect(endpoint("/d", "app", "linux")).toBe("/d/app.sock");
    expect(endpoint("C:\\L\\dreamference\\logs\\telemetry", "app", "win32")).toBe(read("telemetry-pipe.json").app);
  });
});

/** A writer that keeps what it is sent, on the app's endpoint in `dir`. */
class StandInWriter {
  readonly got: Record<string, unknown>[] = [];
  readonly sizes: number[] = [];
  ended = 0;
  private readonly sockets: net.Socket[] = [];
  private readonly server = net.createServer((socket) => {
    this.sockets.push(socket);
    socket.on("error", () => {});
    socket.on("end", () => { this.ended++; });
    let buffer = Buffer.alloc(0);
    socket.on("data", (data) => {
      buffer = Buffer.concat([buffer, data]);
      while (buffer.length >= 4 && buffer.length >= 4 + buffer.readUInt32BE()) {
        const end = 4 + buffer.readUInt32BE();
        this.sizes.push(end);
        this.got.push(JSON.parse(buffer.subarray(4, end).toString("utf8")));
        buffer = buffer.subarray(end);
      }
    });
  });
  async listen(dir: string): Promise<this> {
    fs.mkdirSync(dir, { recursive: true });
    const ready = once(this.server, "listening", { signal: AbortSignal.timeout(2_000) });
    this.server.listen(endpoint(dir, "app"));
    await ready;
    return this;
  }
  async close(): Promise<void> {
    for (const socket of this.sockets) socket.destroy();
    const closed = once(this.server, "close", { signal: AbortSignal.timeout(2_000) });
    this.server.close();
    await closed;
  }
}

async function until(met: () => boolean): Promise<void> {
  for (let i = 0; i < 250 && !met(); i++) await new Promise((resolve) => setTimeout(resolve, 20));
  expect(met()).toBe(true);
}

interface WireAttribute {
  key: string;
  value: { stringValue?: string; intValue?: string; boolValue?: boolean };
}

interface WireSpan {
  name: string;
  traceId: string;
  spanId: string;
  parentSpanId?: string;
  startTimeUnixNano: string;
  endTimeUnixNano: string;
  attributes: WireAttribute[];
}

function wireSpan(payload: unknown): WireSpan {
  expect(payload).toHaveProperty("resourceSpans");
  const { resourceSpans } = payload as { resourceSpans: { scopeSpans: { spans: WireSpan[] }[] }[] };
  expect(resourceSpans).toHaveLength(1);
  expect(resourceSpans[0].scopeSpans).toHaveLength(1);
  const { spans } = resourceSpans[0].scopeSpans[0];
  expect(spans).toHaveLength(1);
  return spans[0];
}

function spanCase(name: string) {
  const cases = read("telemetry-otlp-v1.json").records as {
    name: string;
    record: SpanRecord;
    payload: { resourceSpans: { scopeSpans: { scope: { name: string }; spans: WireSpan[] }[] }[] };
  }[];
  const result = cases.find((item) => item.name === name);
  if (!result) throw new Error(`Missing shared vector ${name}`);
  return result;
}

function cumulativeLoss(payload: unknown, totals: Record<string, number>): string {
  const template = read("telemetry-otlp-v1.json").dropped.find(
    (item: { cumulative: boolean }) => item.cumulative,
  ).payload;
  expect(payload).toHaveProperty("resourceMetrics");
  const { resourceMetrics } = payload as { resourceMetrics: { resource: { attributes: WireAttribute[] } }[] };
  const id = resourceMetrics[0].resource.attributes.find((attr) => attr.key === "ragon.producer")?.value.stringValue;
  expect(id).toMatch(/^[0-9a-f]{16}$/);
  const [resource] = template.resourceMetrics;
  resource.resource.attributes[1].value.stringValue = id;
  const sum = resource.scopeMetrics[0].metrics[0].sum;
  sum.dataPoints = sum.dataPoints
    .filter((point: { attributes: WireAttribute[] }) => point.attributes[0].value.stringValue! in totals)
    .map((point: { attributes: WireAttribute[]; asInt: string }) => ({
      ...point, asInt: String(totals[point.attributes[0].value.stringValue!]),
    }));
  expect(payload).toEqual(template);
  return id!;
}

/** Answers every `turn/start` and ends the turn, and says each line it was sent. */
const STAND_IN = `
require("readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  const say = (o) => console.log(JSON.stringify(o));
  say({ method: "test/got", params: m });
  if (m.method !== "turn/start") return;
  say({ id: m.id, result: { turn: { id: "u" + m.id, items: [], status: "inProgress", error: null } } });
  say({ method: "turn/completed", params: { threadId: m.params.threadId, turn: { id: "u" + m.id, items: [], status: "completed", error: null } } });
});`;

describe.skipIf(process.platform === "win32")("a turn sent through the app-server's process", () => {
  const names = ["CODEX_HOME", "RAGON_BIN", "XDG_STATE_HOME"] as const;
  const saved = names.map((name) => [name, process.env[name]] as const);
  let dir: string;
  let server: AppServer;
  let delivered: ForView[];
  const got = () => delivered.flatMap((m) => (m.channel === "work://message" && (m.payload as { method?: string }).method === "test/got" ? [(m.payload as { params: Record<string, unknown> }).params] : []));

  beforeEach(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "rtel-"));
    fs.mkdirSync(path.join(dir, "home"));
    process.env.CODEX_HOME = path.join(dir, "home");
    process.env.XDG_STATE_HOME = path.join(dir, "s");
    process.env.RAGON_BIN = nodeScript(dir, "ragon", STAND_IN);
    delivered = [];
    server = new AppServer(null, { deliver: (m) => delivered.push(m), busyChanged: () => {} });
  });
  async function cleanUp() {
    await server.stop();
    for (const [name, value] of saved) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    fs.rmSync(dir, { recursive: true, force: true });
  }
  afterEach(cleanUp);

  it("waits for the stopped process to close before teardown returns (bug #5216)", async () => {
    server.start();
    expect(server.running).toBe(true);

    const stop = vi.spyOn(server, "stop");
    try {
      await cleanUp();
      const pending = Symbol("the process is still closing");
      expect(await Promise.race([stop.mock.results[0].value, pending])).toBeUndefined();
      expect(fs.existsSync(dir)).toBe(false);
    } finally {
      stop.mockRestore();
      await server.allStopped();
    }
  });

  const theirs = { traceparent: "00-1234567890abcdef1234567890abcdef-1234567890abcdef-01" };

  it("carries one trace from the page to the server, and no text into a record", async () => {
    fs.writeFileSync(path.join(dir, "home", "config.toml"), "[features]\ntelemetry = true\n");
    const writer = await new StandInWriter().listen(telemetryDir()!);
    try {
      expect(server.start().telemetry).toBe(true);
      expect(server.start().telemetry).toBe(true);
      const before = Date.now();
      await server.send({ ...start(7, "t1", SENTINELS.map((s) => s.input)), trace: theirs }, 50);
      await until(() => writer.got.length === 2);
      for (const { input } of SENTINELS) expect(JSON.stringify(writer.got)).not.toContain(JSON.stringify(input).slice(1, 20));
      const [ipc, send] = writer.got.map(wireSpan);
      expect([ipc.name, send.name]).toEqual(["desktop.ipc", "desktop.send"]);
      expect(send).not.toHaveProperty("parentSpanId");
      expect(ipc.parentSpanId).toBe(send.spanId);
      expect(ipc.traceId).toBe(send.traceId);
      expect(ipc.traceId).toMatch(/^(?!0{32})[0-9a-f]{32}$/);
      expect(got()[0].trace).toEqual({ traceparent: `00-${ipc.traceId}-${ipc.spanId}-01` });
      expect(ipc.traceId).not.toBe("1234567890abcdef1234567890abcdef");
      expect(BigInt(send.startTimeUnixNano)).toBeGreaterThanOrEqual(BigInt(before - 50) * 1_000_000n - 1000n);
      expect(BigInt(send.startTimeUnixNano)).toBeLessThan(BigInt(ipc.startTimeUnixNano));
      expect(BigInt(send.endTimeUnixNano) - BigInt(send.startTimeUnixNano)).toBeGreaterThanOrEqual(50_000_000n);
    } finally {
      await writer.close();
    }
  });

  it("carries nothing with the switch off, not even a trace the page names (bug #5216)", async () => {
    process.env.RAGON_BIN = nodeScript(dir, "ragon", `setTimeout(() => { ${STAND_IN} }, 6000);`);
    const writer = await new StandInWriter().listen(telemetryDir()!);
    try {
      expect(server.start()).not.toHaveProperty("telemetry");
      await server.send({ ...start(7), trace: theirs }, 0);
      await vi.waitFor(() => expect(got()).toHaveLength(1), { timeout: 36_000 });
      expect(got()[0]).not.toHaveProperty("trace");
      expect(writer.got).toEqual([]);
    } finally {
      await writer.close();
    }
  }, 45_000);

  it("makes no telemetry path with the switch off", async () => {
    expect(server.start()).not.toHaveProperty("telemetry");
    await server.send({ ...start(7), trace: theirs }, 0);
    await vi.waitFor(() => expect(got()).toHaveLength(1), { timeout: 36_000 });
    expect(fs.existsSync(telemetryDir()!)).toBe(false);
  }, 45_000);

  it("records a turn whose server went away as disconnected", async () => {
    process.env.RAGON_BIN = nodeScript(dir, "ragon", 'process.stdin.once("data", () => process.exit(1));');
    fs.writeFileSync(path.join(dir, "home", "config.toml"), "[features]\ntelemetry = true\n");
    const writer = await new StandInWriter().listen(telemetryDir()!);
    try {
      server.start();
      await server.send(start(7), 0);
      await until(() => writer.got.length === 2);
      expect(writer.got.map(wireSpan).map((r) => [r.name, r.attributes.find((a) => a.key === "ragon.outcome")?.value.stringValue])).toEqual([["desktop.ipc", "disconnected"], ["desktop.send", "disconnected"]]);
    } finally {
      await writer.close();
    }
  });

  it("sends the turn whether or not a writer is there", async () => {
    fs.writeFileSync(path.join(dir, "home", "config.toml"), "[features]\ntelemetry = true\n");
    server.start();
    await server.send(start(7), 0);
    await until(() => got().length === 1);
    expect(got()[0]).toHaveProperty("trace.traceparent");
    expect(fs.existsSync(path.join(dir, "s"))).toBe(false);
  });

  it("sends the shared OTLP span and first-word event in separate bounded frames", async () => {
    const where = path.join(dir, "w");
    const writer = await new StandInWriter().listen(where);
    const producer = new Producer(endpoint(where, "app"));
    try {
      // The desktop takes numbers. Start and duration are safe integers, but their sum is odd
      // and outside the safe range. Both the exact sum and the 64-bit JSON strings must survive.
      const { record, payload } = spanCase("a span at the first and the last time there is");
      record.ts = Number.MAX_SAFE_INTEGER;
      record.duration_ns = Number.MAX_SAFE_INTEGER - 1;
      record.parent_span_id = "fedcba0987654321";
      record.outcome = "error";
      record.error_kind = "invalid_request";
      record.bytes = Number.MAX_SAFE_INTEGER;
      record.count = Number.MAX_SAFE_INTEGER;
      const span = payload.resourceSpans[0].scopeSpans[0].spans[0];
      span.startTimeUnixNano = String(record.ts);
      span.endTimeUnixNano = String(BigInt(record.ts) + BigInt(record.duration_ns));
      span.parentSpanId = record.parent_span_id;
      span.attributes = [
        { key: "ragon.outcome", value: { stringValue: record.outcome } },
        { key: "ragon.error_kind", value: { stringValue: record.error_kind } },
        { key: "ragon.bytes", value: { intValue: String(record.bytes) } },
        { key: "ragon.count", value: { intValue: String(record.count) } },
      ];
      Object.assign(span, { status: { code: 2 } });

      const eventCase = read("telemetry-otlp-v1.json").records.find(
        (item: { name: string }) => item.name === "the first word of a client",
      );
      const word: FirstWordRecord = {
        schema_version: 1, component: "app", operation: "desktop.send", severity: "info",
        trace_id: record.trace_id, span_id: record.span_id, ts: record.ts, duration_ns: record.duration_ns,
      };
      const scope = eventCase.payload.resourceLogs[0].scopeLogs[0];
      scope.scope.name = "ragon.app";
      const [log] = scope.logRecords;
      log.timeUnixNano = String(word.ts);
      log.body.stringValue = word.operation;
      log.attributes = log.attributes.filter((attribute: WireAttribute) => attribute.key !== "ragon.exportable");
      log.attributes.find((attribute: WireAttribute) => attribute.key === "ragon.operation").value.stringValue = word.operation;
      log.attributes.find((attribute: WireAttribute) => attribute.key === "ragon.duration_ns").value.intValue = String(word.duration_ns);

      producer.emit(record);
      producer.emit(word);
      producer.close();
      await until(() => writer.ended === 1);
      expect(writer.got).toEqual([payload, eventCase.payload]);
      expect(writer.sizes.every((size) => size <= 4096)).toBe(true);
    } finally {
      producer.close();
      await writer.close();
    }
  });

  it("sends every ending with the status of the shared cases", async () => {
    const where = path.join(dir, "w");
    const writer = await new StandInWriter().listen(where);
    const producer = new Producer(endpoint(where, "app"));
    const endings = (["error", "cancelled", "disconnected"] as const).map((outcome) => ({ outcome, ...spanCase(`a span that ended ${outcome}`) }));
    try {
      const { record } = spanCase("a span at the first and the last time there is");
      record.duration_ns = 9;
      for (const { outcome } of endings) producer.emit({ ...record, outcome });
      producer.close();
      await until(() => writer.ended === 1);
      const status = (payload: unknown) => (wireSpan(payload) as WireSpan & { status: object }).status;
      expect(writer.got.map(status)).toEqual(endings.map(({ payload }) => status(payload)));
    } finally {
      producer.close();
      await writer.close();
    }
  });

  it("keeps extra text fields off the producer wire", async () => {
    const where = path.join(dir, "w");
    const writer = await new StandInWriter().listen(where);
    const producer = new Producer(endpoint(where, "app"));
    const { record, payload } = spanCase("a span at the first and the last time there is");
    record.duration_ns = 9;
    wireSpan(payload).endTimeUnixNano = "9";
    try {
      producer.emit({ ...record, prompt: SENTINELS.map((item) => item.input) } as SpanRecord);
      producer.emit(record);
      producer.close();
      await until(() => writer.ended === 1);
      expect(JSON.stringify(writer.got)).not.toContain('"prompt"');
      expect(writer.got.length).toBeGreaterThanOrEqual(1);
      expect(writer.got.length).toBeLessThanOrEqual(2);
      for (const received of writer.got) expect(received).toEqual(payload);
    } finally {
      producer.close();
      await writer.close();
    }
  });

  it("bounds its queue and repeats cumulative OTLP losses before the first record on reconnect", async () => {
    const where = path.join(dir, "w");
    const producer = new Producer(endpoint(where, "app"));
    const { record } = spanCase("a span at the first and the last time there is");
    record.duration_ns = Number.MAX_SAFE_INTEGER;
    let now = Date.now();
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    const connections = vi.spyOn(net, "connect");
    try {
      const before = performance.now();
      for (let i = 0; i < 266; i++) producer.emit(record);
      expect(performance.now() - before).toBeLessThan(1_000);
      expect(producer.dropped.queue_full).toBeGreaterThanOrEqual(10);
      const queued = 266 - (producer.dropped.queue_full ?? 0);
      await until(() => (producer.dropped.queue_full ?? 0) + (producer.dropped.unavailable ?? 0) === 266);
      const totals = { ...producer.dropped };

      let firstId: string | undefined;
      for (let connection = 0; connection < 2; connection++) {
        const writer = await new StandInWriter().listen(where);
        try {
          now += 10_000;
          producer.emit(record);
          producer.emit(record);
          await until(() => writer.got.length >= 3);
          expect(queued * writer.sizes[1]).toBeLessThanOrEqual(64 * 1024);
          const id = cumulativeLoss(writer.got[0], totals);
          if (firstId !== undefined) expect(id).toBe(firstId);
          firstId = id;
          expect(writer.got.slice(1).map(wireSpan).map((span) => span.name)).toEqual(["desktop.ipc", "desktop.ipc"]);
          expect(writer.sizes.every((size) => size <= 4096)).toBe(true);
        } finally {
          // Observe the real sender socket ending so the next emit cannot race its close handler.
          const socket = connections.mock.results.at(-1)?.value as net.Socket | undefined;
          const ended = socket && !socket.destroyed
            ? once(socket, "close", { signal: AbortSignal.timeout(2_000) })
            : undefined;
          await writer.close();
          await ended;
        }
      }
    } finally {
      producer.close();
      clock.mockRestore();
      connections.mockRestore();
    }
  }, 15_000);
});

it.skipIf(!process.env.RAGON_TELEMETRY_SEND_TEST_DIR)("sends one span to the prototype", async () => {
  const dir = process.env.RAGON_TELEMETRY_SEND_TEST_DIR!;
  const producer = new Producer(endpoint(dir, "app"));
  const { record } = spanCase("a span at the first and the last time there is");
  record.trace_id = "22".repeat(16);
  record.span_id = "22".repeat(8);
  record.ts = 7;
  record.duration_ns = 9;
  try {
    producer.emit(record);
    producer.close();
    const store = path.join(dir, "otlp");
    await until(() => fs.existsSync(store) && fs.readdirSync(store).some((file) => (
      file.startsWith("traces-") && fs.readFileSync(path.join(store, file), "utf8").includes(record.trace_id)
    )));
  } finally {
    producer.close();
  }
}, 8_000);
