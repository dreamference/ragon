import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { mockNight, move, WINDOW } from "./api";
import { NightView, type NightHandlers } from "./NightPage";

const handlers: NightHandlers = { moveTask() {}, saveOrder() {}, setWindow() {}, togglePause() {}, readReport() {}, decide() {} };
const view = (status: ReturnType<typeof mockNight>["state"], extra = {}) =>
  render(h(NightView, { status, order: status.queue.map(task => task.id), node: "Primary", handlers, ...extra }));

describe("T15 Night Shift", () => {
  it("shows the queue in order with its first and last moves disabled", () => {
    const html = view(mockNight().state);
    expect(html.indexOf("first")).toBeLessThan(html.indexOf("second"));
    expect(html).toMatch(/<li>first[^]*?<button disabled="">Move up/);
    expect(html).toContain("2026-12-02.md");
    expect(html).toContain("Take the result");
  });
  it("says so when nothing waits, no report and no result", () => {
    const html = view(mockNight({ queue: [], finished: [], reports: [] }).state);
    for (const text of ["No tasks are waiting.", "No report yet.", "No finished task is waiting for a decision."]) expect(html).toContain(text);
  });
  it("moves one place and stops at the ends", () => {
    expect(move(["a", "b", "c"], 2, -1)).toEqual(["a", "c", "b"]);
    expect(move(["a", "b"], 0, -1)).toEqual(["a", "b"]);
    expect(move(["a", "b"], 1, 1)).toEqual(["a", "b"]);
  });
  it("reorders only with every waiting task once", async () => {
    const api = mockNight();
    await api.reorder(["t3", "t1", "t2"]);
    expect((await api.status()).queue.map(task => task.id)).toEqual(["t3", "t1", "t2"]);
    await expect(api.reorder(["t1", "t2"])).rejects.toThrow();
    await expect(api.reorder(["t1", "t1", "t2", "t3"])).rejects.toThrow();
  });
  it("accepts only an HH:MM-HH:MM window", async () => {
    for (const bad of ["25:00-06:00", "22:00", "22:00-6:00", "x"]) expect(WINDOW.test(bad)).toBe(false);
    const api = mockNight();
    await expect(api.setWindow("nope")).rejects.toThrow();
    await api.setWindow("23:00-05:00");
    expect(api.state.window).toBe("23:00-05:00");
  });
  it("pauses and resumes", async () => {
    const api = mockNight();
    await api.pause("8h");
    expect(view((await api.status())).includes("Paused until 8h.")).toBe(true);
    await api.resume();
    expect(view(await api.status())).not.toContain("Paused until");
  });
  it("reads a listed report and nothing else", async () => {
    const api = mockNight();
    expect(await api.report("2026-12-01.md")).toContain("2026-12-01");
    await expect(api.report("../../etc/passwd")).rejects.toThrow();
  });
  it("takes or drops a result once, the drop naming its effect", async () => {
    const api = mockNight();
    await api.decide("t0", "taken");
    await expect(api.decide("t0", "dropped")).rejects.toThrow();
    expect(view(await api.status())).toContain("· taken");
    const html = view(mockNight().state, { confirm: { id: "t0", decision: "dropped" } });
    expect(html).toContain("Deletes the branch of t0. This cannot be undone.");
  });
});
