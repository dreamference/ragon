import { describe, expect, it } from "vitest";

import { chipFrom, monitorChip, monitorUrl } from "./monitor";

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
