import { afterEach, expect, it, vi } from "vitest";
import { webSession } from "./transport";

afterEach(() => { vi.unstubAllGlobals(); });
const noToken = () => vi.stubGlobal("localStorage", { getItem: () => null });

it("a signed-out web page never requests the unserved /ragon/v1/info", async () => {
  noToken();
  const seen: string[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    seen.push(url);
    if (url === "/ragon/v1/info") return new Response("", { status: 404 });
    return new Response(JSON.stringify({ accounts: false, local: true }), { status: 200 });
  }));
  const session = await webSession();
  expect(seen).not.toContain("/ragon/v1/info");
  expect(session?.local).toBe(true);
});

it("a signed-out page whose setup is not local has no session", async () => {
  noToken();
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ local: false }), { status: 200 })));
  expect(await webSession()).toBeNull();
});

it("a loopback setup document of a node WITH accounts is not a no-accounts session", async () => {
  noToken();
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ accounts: true, setup: false, local: true }), { status: 200 })));
  expect(await webSession()).toBeNull();
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ local: true }), { status: 200 })));
  expect(await webSession()).toBeNull();
});

it("a page with no token takes the account session its machine's own sign-in holds, once", async () => {
  const store = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => { store.set(k, v); } });
  const seen: string[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    seen.push(url);
    if (url === "/api/auth/browser-session") return new Response(JSON.stringify({ access_token: "at", refresh_token: "rt" }), { status: 200 });
    return new Response(JSON.stringify({ username: "ann", role: "admin" }), { status: 200 });
  }));
  const session = await webSession();
  expect(session).toMatchObject({ accounts: true, signedIn: true, user: "ann", role: "admin" });
  expect(store.get("ragon.account.token")).toBe("at");
  expect(store.get("ragon.account.refresh")).toBe("rt");
  await webSession();
  expect(seen.filter(url => url === "/api/auth/browser-session")).toHaveLength(1);
});

it("a refused browser session leaves the page as it was", async () => {
  noToken();
  vi.stubGlobal("fetch", vi.fn(async (url: string) =>
    url === "/api/auth/browser-session" ? new Response("{}", { status: 404 }) : new Response(JSON.stringify({ local: false }), { status: 200 })));
  expect(await webSession()).toBeNull();
});

const profileFor = (store: Map<string, string>, good: string, seen: string[]) => vi.fn(async (url: string, init?: { headers?: Record<string, string> }) => {
  seen.push(url);
  if (url === "/api/auth/browser-session") return new Response(JSON.stringify({ access_token: good, refresh_token: "rt2" }), { status: 200 });
  const bearer = init?.headers?.Authorization;
  return bearer === `Bearer ${good}` ? new Response(JSON.stringify({ username: "ann", role: "admin" }), { status: 200 }) : new Response("{}", { status: 401 });
});
const stubStore = (store: Map<string, string>) => vi.stubGlobal("localStorage", {
  getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => { store.set(k, v); }, removeItem: (k: string) => { store.delete(k); } });

it("a stored token the accounts service refuses is renewed from the node's session, so Admin returns", async () => {
  const store = new Map([["ragon.account.token", "expired.token.value"]]);
  stubStore(store);
  const seen: string[] = [];
  vi.stubGlobal("fetch", profileFor(store, "fresh", seen));
  const session = await webSession();
  expect(session).toMatchObject({ signedIn: true, user: "ann", role: "admin" });
  expect(store.get("ragon.account.token")).toBe("fresh");
  expect(seen.filter(u => u === "/api/auth/browser-session")).toHaveLength(1);
});

it("a refused stored token with no node session leaves the page signed out, asking once", async () => {
  const store = new Map([["ragon.account.token", "expired.token.value"]]);
  stubStore(store);
  const seen: string[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string) => { seen.push(url); return new Response("{}", { status: url === "/api/auth/browser-session" ? 404 : 401 }); }));
  expect(await webSession()).toBeNull();
  expect(seen.filter(u => u === "/api/auth/browser-session")).toHaveLength(1);
});
