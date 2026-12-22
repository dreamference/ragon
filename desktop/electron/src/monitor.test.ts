import { describe, expect, it } from "vitest";

import { chipFrom, maxMonitorBytes, monitorChip, monitorUrl } from "./monitor";

const DOWN = { node: { state: "down" }, items: [{ name: "engine", state: "ok", detail: "healthy" }, { name: "disk", state: "down", detail: "2% free" }] };

describe("the monitor chip", () => {
  it("takes the node state and lists the items that are not ok", () => {
    expect(chipFrom(DOWN)).toEqual({ state: "down", lines: ["disk down: 2% free"] });
    expect(chipFrom({ node: { state: "ok" }, items: [] })).toEqual({ state: "ok", lines: [] });
  });
  it("is unknown for anything it cannot read", () => {
    for (const bad of [null, "x", 3, {}, { node: { state: "bogus" } }]) expect(chipFrom(bad).state).toBe("unknown");
  });
  it("asks the route on the port ragon web serves on, with the session cookie", async () => {
    const seen: Array<{ url: string; cookie: string | undefined }> = [];
    const gate = (async (url: string, init?: RequestInit) => {
      const cookie = (init?.headers as Record<string, string> | undefined)?.Cookie;
      seen.push({ url, cookie });
      // As `ragon web` does: no cookie, no status (ragon-rs/web/tests/server.rs answers 401).
      return cookie === "ragon_session=a" ? new Response(JSON.stringify(DOWN)) : new Response("", { status: 401 });
    }) as unknown as typeof fetch;
    const chip = await monitorChip(gate, async () => ({ port: 8788, cookie: "ragon_session=a" }));
    expect(chip.state).toBe("down");
    expect(seen).toEqual([{ url: monitorUrl(8788), cookie: "ragon_session=a" }]);
    expect(monitorUrl(3100)).toMatch(/^http:\/\/127\.0\.0\.1:3100\//);
    // Without a session the node's health is not guessed.
    expect((await monitorChip(gate, async () => null)).state).toBe("unknown");
  });
  it("signs in again once when the cookie is refused", async () => {
    const fresh: boolean[] = [];
    const gate = (async (_url: string, init?: RequestInit) =>
      (init?.headers as Record<string, string>).Cookie === "ragon_session=new" ? new Response(JSON.stringify(DOWN)) : new Response("", { status: 401 })) as unknown as typeof fetch;
    const chip = await monitorChip(gate, async (again) => (fresh.push(again), { port: 3100, cookie: again ? "ragon_session=new" : "ragon_session=old" }));
    expect(chip.state).toBe("down");
    expect(fresh).toEqual([false, true]);
  });
  it("takes only aggregate counters even after the tooltip has filled up", () => {
    const report = {
      node: { state: "ok" },
      items: [
        ...Array.from({ length: 8 }, () => ({ name: "test", state: "degraded" })),
        { name: "engine_counters", state: "ok", values: { num_running_reqs: 2, num_queue_reqs: 0, requests: ["sample-private"] } },
      ],
    };
    const chip = chipFrom(report);
    expect(chip.requests).toEqual({ running: 2, queue: 0 });
    expect(chip.lines).toHaveLength(8);
    expect(chipFrom({ ...report, items: [
      { name: "engine_counters", state: "ok", values: { num_running_reqs: "2", num_queue_reqs: -1 } },
      { name: "engine_counters", state: "down", values: { num_running_reqs: 2 } },
    ] }).requests).toBeUndefined();
    expect(chipFrom({ ...report, items: Array.from({ length: 129 }, () => report.items[0]) })).toEqual({ state: "unknown", lines: [] });
  });

  it("discards monitor responses above the byte cap with or without a length header", async () => {
    const session = async () => ({ port: 3100, cookie: "ragon_session=sample" });
    const text = JSON.stringify({ ...DOWN, padding: "x".repeat(maxMonitorBytes) });
    for (const [body, headers] of [["{}", { "content-length": String(maxMonitorBytes + 1) }], [text, {}]] as const) {
      const fetcher: typeof fetch = async () => new Response(body, { headers });
      expect(await monitorChip(fetcher, session)).toEqual({ state: "unknown", lines: [] });
    }
  });

  it("says why when ragon web gives the app no session", async () => {
    const never = (async () => { throw new Error("must not be asked"); }) as unknown as typeof fetch;
    const chip = await monitorChip(never, async () => { throw new Error("Sign in to the app"); });
    expect(chip).toEqual({ state: "unknown", lines: ["node monitor: Sign in to the app"] });
  });
  it("is unknown when the answer fails", async () => {
    const session = async () => ({ port: 3100, cookie: "ragon_session=a" });
    expect((await monitorChip((async () => new Response("", { status: 404 })) as unknown as typeof fetch, session)).state).toBe("unknown");
    expect((await monitorChip((async () => { throw new Error("refused"); }) as unknown as typeof fetch, session)).state).toBe("unknown");
  });
});
