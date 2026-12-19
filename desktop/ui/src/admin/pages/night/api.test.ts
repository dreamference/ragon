import { describe, expect, it } from "vitest";
import type { AdminTransport } from "../../transport";
import { mockNight, move, transportNight, WINDOW, type NightStatus } from "./api";

type Run = AdminTransport["run"];
type Answer = Awaited<ReturnType<Run>>;

const valid: NightStatus = { enabled: true, window: "22:00-06:00", queue: [{ id: "a", text: "one", status: "queued" }], finished: [], reports: ["r.md"] };

function fake(opts: { read?: unknown; ids?: string[]; answer?: unknown } = {}) {
  const runs: { action: string; inputs?: Record<string, string> }[] = [];
  const transport = {
    catalogue: () => (opts.ids ?? ["night.enable", "night.pause", "night.resume"]).map(id => ({ id })),
    read: async () => ("read" in opts ? opts.read : valid),
    run: async (request: { action: string; inputs?: Record<string, string> }) => {
      runs.push(request);
      return (opts.answer ?? { ok: true }) as Answer;
    },
  } as unknown as AdminTransport;
  return { api: transportNight(transport, "n1"), runs };
}

describe("night api", () => {
  it("returns a valid status and rejects malformed ones", async () => {
    expect(await fake().api.status()).toEqual(valid);
    for (const bad of [null, { ...valid, enabled: "yes" }, { ...valid, window: 3 }, { ...valid, queue: [{ id: 1 }] },
      { ...valid, finished: "x" }, { ...valid, reports: [1] }]) {
      await expect(fake({ read: bad }).api.status()).rejects.toThrow();
    }
  });

  it("runs the published actions with their inputs", async () => {
    const { api, runs } = fake();
    await api.setWindow("20:00-08:00");
    await api.pause("2h");
    await api.resume();
    expect(runs.map(r => r.action)).toEqual(["night.enable", "night.pause", "night.resume"]);
    expect(runs[0].inputs).toEqual({ window: "20:00-08:00" });
    expect(runs[1].inputs).toEqual({ for: "2h" });
    expect(fake().api.reorder).toBeUndefined();
  });

  it("fails when the action is missing, step-up is needed or the answer is not ok", async () => {
    await expect(fake({ ids: [] }).api.resume()).rejects.toThrow();
    await expect(fake({ answer: { stepUp: "required", risk: "risky" } }).api.resume()).rejects.toThrow();
    await expect(fake({ answer: { ok: false } }).api.resume()).rejects.toThrow();
    await expect(fake({ answer: { ok: true, greyed: true } }).api.resume()).rejects.toThrow();
  });

  it("matches only well-formed windows", () => {
    expect(WINDOW.test("00:00-23:59")).toBe(true);
    for (const bad of ["24:00-06:00", "22:60-06:00", "22:00", "2200-0600"]) expect(WINDOW.test(bad)).toBe(false);
  });

  it("moves one entry and leaves the ends alone", () => {
    const ids = ["a", "b", "c"];
    expect(move(ids, 0, 1)).toEqual(["b", "a", "c"]);
    expect(move(ids, 2, -1)).toEqual(["a", "c", "b"]);
    expect(move(ids, 0, -1)).toBe(ids);
    expect(move(ids, 2, 1)).toBe(ids);
    expect(move(ids, 5, -1)).toBe(ids);
    expect(ids).toEqual(["a", "b", "c"]);
  });

  it("mocks the primary state", async () => {
    const m = mockNight();
    await m.reorder(["t3", "t1", "t2"]);
    expect((await m.status()).queue.map(t => t.id)).toEqual(["t3", "t1", "t2"]);
    await expect(m.reorder(["t1"])).rejects.toThrow();
    await expect(m.setWindow("bad")).rejects.toThrow();
    await m.pause("1h");
    expect(m.state.pausedUntil).toBe("1h");
    await m.resume();
    expect(m.state.pausedUntil).toBeUndefined();
    expect(await m.report("2026-12-01.md")).toBe("# 2026-12-01.md");
    await expect(m.report("x")).rejects.toThrow();
    await m.decide("t0", "taken");
    await expect(m.decide("t0", "dropped")).rejects.toThrow();
    expect(m.calls).toEqual(["reorder", "reorder", "window", "pause", "resume", "taken", "dropped"]);
  });
});
