import { describe, expect, it } from "vitest";

import { chipFrom, monitorChip } from "./monitor";

const DOWN = { node: { state: "down" }, items: [{ name: "engine", state: "ok", detail: "healthy" }, { name: "disk", state: "down", detail: "2% free" }] };

describe("the monitor chip", () => {
  it("takes the node state and lists the items that are not ok", () => {
    expect(chipFrom(DOWN)).toEqual({ state: "down", lines: ["disk down: 2% free"] });
    expect(chipFrom({ node: { state: "ok" }, items: [] })).toEqual({ state: "ok", lines: [] });
  });
  it("is unknown for anything it cannot read", () => {
    for (const bad of [null, "x", 3, {}, { node: { state: "bogus" } }]) expect(chipFrom(bad).state).toBe("unknown");
  });
  it("asks its signed-in session for the monitor route", async () => {
    const seen: Array<[string, string]> = [];
    const chip = await monitorChip(async () => ({
      request: async (method, route) => {
        seen.push([method, route]);
        return { status: 200, body: JSON.stringify(DOWN) };
      },
    }));
    expect(chip.state).toBe("down");
    expect(seen).toEqual([["GET", "/api/monitor/status"]]);
    expect((await monitorChip(async () => null)).state).toBe("unknown");
  });
  it("signs in again once when the cookie is refused", async () => {
    const fresh: boolean[] = [];
    const chip = await monitorChip(async (again) => {
      fresh.push(again);
      return {
        request: async () => again ? { status: 200, body: JSON.stringify(DOWN) } : { status: 401, body: "" },
      };
    });
    expect(chip.state).toBe("down");
    expect(fresh).toEqual([false, true]);
  });
  it("says why when ragon web gives the app no session", async () => {
    const chip = await monitorChip(async () => { throw new Error("Sign in to the app"); });
    expect(chip).toEqual({ state: "unknown", lines: ["node monitor: Sign in to the app"] });
  });
  it("is unknown when the answer fails", async () => {
    expect((await monitorChip(async () => ({ request: async () => ({ status: 404, body: "" }) }))).state).toBe("unknown");
    expect((await monitorChip(async () => ({ request: async () => { throw new Error("refused"); } }))).state).toBe("unknown");
  });
});
