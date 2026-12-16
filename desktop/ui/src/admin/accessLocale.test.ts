// The public sign-in and Account scripts in a non-English page: known refusals read in the page's
// language, unknown ones keep the server's words as diagnostics, dates follow the page's language.
import { describe, expect, it } from "vitest";
import accountJs from "../../../../ragon-rs/web/static/account.js?raw";
import frenchTable from "../../../../ragon-rs/web/static/i18n/fr.json";
import loginJs from "../../../../ragon-rs/web/static/login.js?raw";

type Answer = [status: number, body: unknown];
type Fake = {
  id: string; textContent: string; value: string; hidden: boolean; className: string;
  children: Fake[]; firstChild: Fake | null; on: Record<string, (event?: unknown) => void>;
  addEventListener(type: string, listener: (event?: unknown) => void): void;
  appendChild(child: Fake): Fake; removeChild(child: Fake): Fake;
};

const french = Object.fromEntries(Object.entries(frenchTable).filter(([key]) => key.startsWith("access.js.")));
const fr = (key: string) => {
  const value = (french as Record<string, string>)[key];
  expect(value, key).toBeTruthy();
  return value;
};

function element(id = ""): Fake {
  const fake: Fake = {
    id, textContent: "", value: "", hidden: false, className: "", children: [], on: {},
    get firstChild() { return fake.children[0] ?? null; },
    addEventListener(type, listener) { fake.on[type] = listener; },
    appendChild(child) { fake.children.push(child); return child; },
    removeChild(child) { fake.children.splice(fake.children.indexOf(child), 1); return child; },
  };
  return fake;
}

function page(script: string, path: string, answer: (url: string, body: string | undefined) => Answer, stored: Record<string, string> = {}) {
  const elements = new Map<string, Fake>();
  const byId = (id: string) => {
    if (!elements.has(id)) elements.set(id, element(id));
    return elements.get(id)!;
  };
  byId("ragon-i18n").textContent = JSON.stringify(french);
  const storage = new Map(Object.entries(stored));
  const requests: string[] = [];
  const context = {
    document: { getElementById: byId, createElement: () => element(), documentElement: { lang: "fr" } },
    localStorage: {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, String(value)),
      removeItem: (key: string) => storage.delete(key),
    },
    location: { pathname: path, search: "", href: "", reload() {} },
    URLSearchParams, Promise, JSON, Object, Array, Date, encodeURIComponent, console,
    fetch: async (url: string, init?: { body?: string }) => {
      requests.push(url);
      const [status, body] = answer(url, init?.body);
      return { ok: status < 300, status, json: async () => body, text: async () => JSON.stringify(body) };
    },
  };
  // The page's globals are the script's parameters: nothing of this test's own environment reaches it.
  const names = Object.keys(context) as (keyof typeof context)[];
  new Function(...names, script)(...names.map(name => context[name]));
  return { byId, requests };
}

const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(resolve => setTimeout(resolve, 0)); };

describe("public sign-in in French (finding 3)", () => {
  it("says a refused sign-in in French, never the server's English", async () => {
    const { byId } = page(loginJs, "/login", url => url === "/api/auth/login"
      ? [401, { error: "invalid_grant", error_description: "Invalid username or password." }] : [404, {}]);
    await settle();
    byId("do-signin").on.click();
    await settle();
    expect(byId("message").textContent).toBe(fr("access.js.signInFailed"));
    expect(byId("message").className).toBe("bad");
  });

  it("keeps an unknown failure's own words after the French sentence", async () => {
    const { byId } = page(loginJs, "/login", url => url === "/api/auth/login"
      ? [502, { error: "server_error", error_description: "accounts service unreachable" }] : [404, {}]);
    await settle();
    byId("do-signin").on.click();
    await settle();
    expect(byId("message").textContent).toBe(`${fr("access.js.signInFailed")} (accounts service unreachable)`);
  });

  it("shows the node's own first-account sentence as it is: it names the node and the command", async () => {
    const sentence = "studio has no accounts yet. Its first account is made on studio itself: run ragon in a terminal there.";
    const { byId } = page(loginJs, "/login", url => url === "/api/auth/login"
      ? [403, { error: "first_account_on_node", error_description: sentence }] : [404, {}]);
    await settle();
    byId("do-create").on.click();
    await settle();
    expect(byId("message").textContent).toBe(sentence);
  });

  it("keeps the service's reason when creating an account is refused for a cause the page cannot name", async () => {
    const { byId } = page(loginJs, "/login", url => url === "/api/auth/login"
      ? [400, { error: "invalid_request", error_description: "sample-account already exists." }] : [404, {}]);
    await settle();
    byId("do-create").on.click();
    await settle();
    expect(byId("message").textContent).toBe(`${fr("access.js.signInFailed")} (sample-account already exists.)`);
  });

  it("reads a device refusal in the service's API shape: a known code in French, an unknown one with its words", async () => {
    const session = JSON.stringify({ access_token: "sample-access", refresh_token: "sample-refresh" });
    let answer: [number, unknown] = [400, { error: { code: "invalid_grant", message: "The code is unknown or has expired." } }];
    const { byId } = page(loginJs, "/device", url => {
      if (url === "/api/auth/refresh") return [200, { access_token: "sample-access", refresh_token: "sample-refresh" }];
      if (url === "/api/auth/session") return [200, {}];
      if (url === "/api/auth/device") return answer;
      return [404, {}];
    }, { "ragon.session": session });
    await settle();
    byId("user-code").value = "ABCD-EFGH";
    byId("do-approve").on.click();
    await settle();
    expect(byId("message").textContent).toBe(fr("access.js.codeRejected"));
    answer = [503, { error: { code: "store_unavailable", message: "Store down." } }];
    byId("do-approve").on.click();
    await settle();
    expect(byId("message").textContent).toBe(`${fr("access.js.codeRejected")} (Store down.)`);
  });

  it("says an empty device approval was refused in French", async () => {
    const session = JSON.stringify({ access_token: "sample-access", refresh_token: "sample-refresh" });
    const { byId, requests } = page(loginJs, "/device", url => {
      if (url === "/api/auth/refresh") return [200, { access_token: "sample-access", refresh_token: "sample-refresh" }];
      if (url === "/api/auth/session") return [200, {}];
      if (url === "/api/auth/device") return [400, { error: "invalid_request", error_description: "user_code is required." }];
      return [404, {}];
    }, { "ragon.session": session });
    await settle();
    expect(byId("device").hidden).toBe(false);
    byId("do-approve").on.click();
    await settle();
    expect(requests).toContain("/api/auth/device");
    expect(byId("message").textContent).toBe(fr("access.js.codeRejected"));
  });
});

describe("public Account page in French (findings 1 and 3)", () => {
  it("says a refused sign-in in French", async () => {
    const { byId } = page(accountJs, "/account", url => url === "/oauth/token"
      ? [400, { error: "invalid_grant", error_description: "Invalid username or password." }] : [401, {}]);
    await settle();
    byId("signin").on.submit({ preventDefault() {} });
    await settle();
    expect(byId("status").textContent).toBe(fr("access.js.signInFailed"));
  });

  it("puts the French sentence first for an API failure and keeps the service's words after it", async () => {
    const { byId } = page(accountJs, "/account", url => url === "/ragon/v1/users/me"
      ? [500, { error: { code: "store_unavailable", message: "Store down." } }] : [404, {}], { "ragon.account.token": "sample-token" });
    await settle();
    expect(byId("status").textContent).toBe(`${fr("access.js.requestFailed").replace("{status}", "500")} (Store down.)`);
  });

  it("writes session dates in the page's language", async () => {
    const lastUse = 1_765_000_000;
    const { byId } = page(accountJs, "/account", url => {
      if (url === "/ragon/v1/users/me") return [200, { username: "sample-account", role: "user" }];
      if (url === "/ragon/v1/users/me/sessions") return [200, { sessions: [{ id: "s1", machine: "m", client_id: "web", last_use: lastUse }] }];
      if (url === "/ragon/v1/users/me/keys") return [200, { keys: [] }];
      return [200, {}];
    }, { "ragon.account.token": "sample-token" });
    await settle();
    const row = byId("sessions").children[0];
    expect(row.children[2].textContent).toBe(new Date(lastUse * 1000).toLocaleString("fr"));
    expect(row.children[2].textContent).not.toBe(new Date(lastUse * 1000).toLocaleString("en-US"));
  });
});
