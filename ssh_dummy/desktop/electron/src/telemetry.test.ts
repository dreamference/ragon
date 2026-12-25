// The desktop's part of a turn's trace (telemetry.ts), through the real AppServer against a
// stand-in `ragon` and a stand-in writer. The records are those of the shared fixture, which the
// Rust writer's own reader checks too (ragon-rs/log/tests/telemetry_desktop.rs).

import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { ForView } from "./api";
import { AppServer } from "./server";
import { nodeScript } from "./test-ragon";
import { Producer, QUEUE_MAX_RECORDS, TurnTraces, endpoint, telemetryDir, telemetryOn, type FirstWordRecord, type SpanRecord } from "./telemetry";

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
  private buffer = Buffer.alloc(0);
  private readonly sockets: net.Socket[] = [];
  private readonly server = net.createServer((socket) => {
    this.sockets.push(socket);
    socket.on("error", () => {});
    socket.on("data", (data) => {
      this.buffer = Buffer.concat([this.buffer, data]);
      while (this.buffer.length >= 4 && this.buffer.length >= 4 + this.buffer.readUInt32BE()) {
        const end = 4 + this.buffer.readUInt32BE();
        this.got.push(JSON.parse(this.buffer.subarray(4, end).toString("utf8")));
        this.buffer = this.buffer.subarray(end);
      }
    });
  });
  async listen(dir: string): Promise<this> {
    fs.mkdirSync(dir, { recursive: true });
    await new Promise<void>((resolve) => this.server.listen(endpoint(dir, "app"), resolve));
    return this;
  }
  close(): void {
    for (const socket of this.sockets) socket.destroy();
    this.server.close();
  }
}

async function until(met: () => boolean): Promise<void> {
  for (let i = 0; i < 250 && !met(); i++) await new Promise((resolve) => setTimeout(resolve, 20));
  expect(met()).toBe(true);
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
  afterEach(() => {
    server.stop();
    for (const [name, value] of saved) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    fs.rmSync(dir, { recursive: true, force: true });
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
      const [ipc, send] = writer.got as unknown as SpanRecord[];
      expect([ipc.operation, send.operation]).toEqual(["desktop.ipc", "desktop.send"]);
      expect(send).not.toHaveProperty("parent_span_id");
      expect(ipc.parent_span_id).toBe(send.span_id);
      expect(ipc.trace_id).toBe(send.trace_id);
      expect(ipc.trace_id).toMatch(/^(?!0{32})[0-9a-f]{32}$/);
      expect(got()[0].trace).toEqual({ traceparent: `00-${ipc.trace_id}-${ipc.span_id}-01` });
      expect(ipc.trace_id).not.toBe("1234567890abcdef1234567890abcdef");
      expect(send.ts).toBeGreaterThanOrEqual((before - 50) * 1e6 - 1000);
      expect(send.ts).toBeLessThan(ipc.ts);
      expect(send.duration_ns).toBeGreaterThanOrEqual(50e6);
      for (const { input } of SENTINELS) expect(JSON.stringify(writer.got)).not.toContain(JSON.stringify(input).slice(1, 20));
    } finally {
      writer.close();
    }
  });

  it("carries nothing with the switch off, not even a trace the page names", async () => {
    const writer = await new StandInWriter().listen(telemetryDir()!);
    try {
      expect(server.start()).not.toHaveProperty("telemetry");
      await server.send({ ...start(7), trace: theirs }, 0);
      await until(() => got().length === 1);
      expect(got()[0]).not.toHaveProperty("trace");
      expect(writer.got).toEqual([]);
    } finally {
      writer.close();
    }
  });

  it("records a turn whose server went away as disconnected", async () => {
    process.env.RAGON_BIN = nodeScript(dir, "ragon", 'process.stdin.once("data", () => process.exit(1));');
    fs.writeFileSync(path.join(dir, "home", "config.toml"), "[features]\ntelemetry = true\n");
    const writer = await new StandInWriter().listen(telemetryDir()!);
    try {
      server.start();
      await server.send(start(7), 0);
      await until(() => writer.got.length === 2);
      expect(writer.got.map((r) => [r.operation, r.outcome])).toEqual([["desktop.ipc", "disconnected"], ["desktop.send", "disconnected"]]);
    } finally {
      writer.close();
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

  it("the producer holds its caps, counts what it drops and tells the next writer", async () => {
    const where = path.join(dir, "w");
    const producer = new Producer(endpoint(where, "app"));
    const spans: SpanRecord[] = [];
    const traces = new TurnTraces((span) => spans.push(span as SpanRecord));
    traces.begin(start(1), undefined);
    traces.unsent(1);
    for (let i = 0; i < QUEUE_MAX_RECORDS + 10; i++) producer.emit(spans[0]);
    expect(producer.dropped.queue_full).toBeGreaterThanOrEqual(10);
    await until(() => (producer.dropped.queue_full ?? 0) + (producer.dropped.unavailable ?? 0) === QUEUE_MAX_RECORDS + 10);
    const writer = await new StandInWriter().listen(where);
    try {
      await new Promise((resolve) => setTimeout(resolve, 1100));
      producer.emit(spans[0]);
      await until(() => writer.got.length === 2);
      expect(writer.got[0]).toEqual({ producer: expect.stringMatching(/^[0-9a-f]{16}$/), dropped: { ...producer.dropped } });
      expect(writer.got[1]).toEqual(spans[0]);
      // The same connection is told again only when more was lost.
      producer.emit(spans[0]);
      await until(() => writer.got.length === 3);
      expect(writer.got[2]).toEqual(spans[0]);
    } finally {
      producer.close();
      writer.close();
    }
  });

  it("tells a connection the shared drop reports", async () => {
    const reports = read("drop-reports.json").totals as { producer: string; dropped: Record<string, number> }[];
    expect(reports.length).toBeGreaterThan(0);
    for (const [number, wanted] of reports.entries()) {
      const where = path.join(dir, `w${number}`);
      const writer = await new StandInWriter().listen(where);
      const producer = new Producer(endpoint(where, "app"));
      Object.assign(producer, { id: wanted.producer, dropped: { ...wanted.dropped } });
      const traces = new TurnTraces((span) => producer.emit(span));
      try {
        traces.begin(start(1), undefined);
        traces.unsent(1);
        await until(() => writer.got.length > 1);
        expect(writer.got[0]).toEqual(wanted);
      } finally {
        producer.close();
        writer.close();
      }
    }
  });

  it("tells the next writer the drops that the last one never read", async () => {
    const where = path.join(dir, "w");
    const producer = new Producer(endpoint(where, "app"));
    const traces = new TurnTraces((span) => producer.emit(span));
    const lose = () => {
      traces.begin(start(1), undefined);
      traces.unsent(1);
    };
    lose();
    await until(() => producer.dropped.unavailable === 2);
    // It takes the connection and never reads it.
    const held: net.Socket[] = [];
    const deaf = net.createServer({ pauseOnConnect: true }, (socket) => void held.push(socket));
    if (process.platform !== "win32") fs.mkdirSync(where, { recursive: true });
    await new Promise<void>((resolve) => deaf.listen(endpoint(where, "app"), resolve));
    await new Promise((resolve) => setTimeout(resolve, 1100));
    lose();
    await until(() => held.length === 1);
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(producer.dropped).toEqual({ unavailable: 2 });
    held[0].destroy();
    await new Promise((resolve) => deaf.close(resolve));
    const writer = await new StandInWriter().listen(where);
    try {
      await new Promise((resolve) => setTimeout(resolve, 1100));
      lose();
      await until(() => writer.got.length === 3);
      expect(writer.got[0]).toEqual({ producer: expect.stringMatching(/^[0-9a-f]{16}$/), dropped: { unavailable: 2 } });
    } finally {
      producer.close();
      writer.close();
    }
  }, 20_000);
});
