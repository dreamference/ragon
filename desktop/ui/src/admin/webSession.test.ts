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
  expect(session).toMatchObject({ local: true });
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

it.each([
  { stored: null, status: 200, expected: null },
  { stored: "refused.token.value", status: 401, expected: "refused" },
  { stored: "refused.token.value", status: 403, expected: "refused" },
  { stored: "sample.token.value", status: 503, expected: null },
])("a browser with token $stored and status $status asks the node for no credential", async ({ stored, status, expected }) => {
  const store = new Map(stored ? [["ragon.account.token", stored]] : []);
  vi.stubGlobal("localStorage", { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => { store.set(k, v); } });
  const seen: string[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    seen.push(url);
    return url === "/ragon/v1/setup" ? new Response(JSON.stringify({ local: true }), { status: 200 }) : new Response("{}", { status });
  }));
  expect(await webSession()).toBe(expected);
  expect(seen).toEqual([stored ? "/ragon/v1/users/me" : "/ragon/v1/setup"]);
  expect(store.get("ragon.account.token") ?? null).toBe(stored);
});

it.each([
  ["secondary", { error: { code: "invalid_api_key", message: "authentication server unreachable" } }],
  ["Windows forwarder", { error: "authentication server unreachable" }],
  ["browser guard", { error: { code: "accounts_unavailable" } }],
])("keeps the browser credential when the %s reports an outage as 401", async (_source, body) => {
  const localStorage = { getItem: vi.fn(() => "sample.token.value"), setItem: vi.fn(), removeItem: vi.fn() };
  vi.stubGlobal("localStorage", localStorage);
  vi.stubGlobal("fetch", vi.fn(async () => Response.json(body, { status: 401 })));

  expect(await webSession()).toBeNull();
  expect(localStorage.setItem).not.toHaveBeenCalled();
  expect(localStorage.removeItem).not.toHaveBeenCalled();
});
