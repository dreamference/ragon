// The public sign-in and Account scripts in a non-English page: refusals read in the page's language (Create's
// expected ones say what to change), the service's own words go to the console only, dates follow the page's
// language.
import { afterEach, describe, expect, it, vi } from "vitest";
import accountJs from "../../../../ragon-rs/web/static/account.js?raw";
import deviceSessionJs from "../../../../ragon-rs/web/static/device-session.js?raw";
import frenchTable from "../../../../ragon-rs/web/static/i18n/fr.json";
import loginJs from "../../../../ragon-rs/web/static/login.js?raw";

type Answer = [status: number, body: unknown];
// A response whose body is not JSON at all (a proxy's HTML page, an empty 502).
const NOT_JSON = Symbol("not JSON");
type Fake = {
  id: string; textContent: string; value: string; hidden: boolean; className: string;
  children: Fake[]; firstChild: Fake | null; previousSibling: { textContent: string }; on: Record<string, (event?: unknown) => void>;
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
    previousSibling: { textContent: "" },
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
    // The browser's lock with one tab open: every request gets its turn at once.
    window: { navigator: { locks: { request: async (_name: string, turn: () => unknown) => turn() } } },
    document: { getElementById: byId, createElement: () => element(), documentElement: { lang: "fr", dataset: {} } },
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
      return { ok: status < 300, status, json: async () => { if (body === NOT_JSON) throw new SyntaxError("Unexpected token < in JSON"); return body; },
        text: async () => JSON.stringify(body) };
    },
  };
  // The page's globals are the script's parameters: nothing of this test's own environment reaches it.
  const names = Object.keys(context) as (keyof typeof context)[];
  new Function(...names, deviceSessionJs + "\n" + script)(...names.map(name => context[name]));
  return { byId, requests };
}

const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(resolve => setTimeout(resolve, 0)); };

describe("public sign-in in French (finding 3)", () => {
  it("says a refused sign-in in French, never the server's English", async () => {
    const { byId } = page(loginJs, "/login", url => url === "/api/admin/v1/access/logins"
      ? [401, { error: "invalid_grant", error_description: "Invalid username or password." }] : [404, {}]);
    await settle();
    byId("signin-form").on.submit({ preventDefault() {} });
    await settle();
    expect(byId("message").textContent).toBe(fr("access.js.signInFailed"));
    expect(byId("message").className).toBe("bad");
  });

  afterEach(() => { vi.restoreAllMocks(); });

  it("says an unknown sign-in failure generically, its code and words only in the console", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const { byId } = page(loginJs, "/login", url => url === "/api/admin/v1/access/logins"
      ? [502, { error: "server_error", error_description: "fixture backend diagnostic" }] : [404, {}]);
    await settle();
    byId("signin-form").on.submit({ preventDefault() {} });
    await settle();
    expect(byId("message").textContent).toBe(fr("access.js.signInFailed"));
    expect(warn).toHaveBeenCalledWith("refused:", "server_error", "fixture backend diagnostic");
  });

  it("shows the node's own first-account sentence as it is: it names the node and the command", async () => {
    const sentence = "studio has no accounts yet. Its first account is made on studio itself: run ragon in a terminal there.";
    const { byId } = page(loginJs, "/login", url => url === "/api/admin/v1/access/logins"
      ? [403, { error: "first_account_on_node", error_description: sentence }] : [404, {}]);
    await settle();
    byId("do-create").on.click();
    await settle();
    expect(byId("message").textContent).toBe(sentence);
  });

  const create = async (status: number, body: unknown, username = "sample-account") => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const { byId, requests } = page(loginJs, "/login", url => url === "/api/admin/v1/access/logins" ? [status, body] : [404, {}]);
    await settle();
    byId("username").value = username;
    byId("do-create").on.click();
    await settle();
    expect(requests).toContain("/api/admin/v1/access/logins");
    return byId("message");
  };

  it("tells Create a taken name in French and asks for another, naming the name typed", async () => {
    // The accounts service's answer for a name in use (accounts_oauth.py password grant, accounts_store.py create_user).
    const message = await create(400, { error: "invalid_request", error_description: "sample-account already exists." });
    expect(message.textContent).toBe(fr("access.js.nameTaken").replace("{name}", "sample-account"));
    expect(message.textContent).not.toBe(fr("access.js.signInFailed"));
    expect(message.className).toBe("bad");
  });

  it("tells Create what a valid name and password are when the service rejects them", async () => {
    for (const reason of [
      "A password is at most 256 characters.",
      "A username is 1 to 32 characters of letters, digits, '.', '_' and '-'.",
      "username, password and a valid client_id are required.",
    ]) {
      const message = await create(400, { error: "invalid_request", error_description: reason }, "bad name!");
      expect(message.textContent).toBe(fr("access.js.createInvalid"));
    }
  });

  it("says an unknown Create failure generically, without the service's words", async () => {
    const message = await create(502, { error: "server_error", error_description: "fixture backend diagnostic" });
    expect(message.textContent).toBe(fr("access.js.createFailed"));
    expect(message.textContent).not.toContain("fixture");
  });

  it("says why the relay refused when a signed-in Account page loads", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const refusal = { error: { code: "accounts_unavailable", reason: "unreachable", message: "fixture relay diagnostic" } };
    const { byId } = page(accountJs, "/account", url => url === "/api/admin/v1/account" ? [503, refusal] : [401, {}], { "ragon.account.token": "t" });
    await settle();
    expect(byId("status").textContent).toBe(fr("access.js.relayUnreachable"));
  });

  it("says a refused sign-in with a null or non-JSON body generically, without an error", async () => {
    for (const body of [null, NOT_JSON]) {
      vi.spyOn(console, "warn").mockImplementation(() => {});
      const { byId } = page(loginJs, "/login", url => url === "/api/admin/v1/access/logins" ? [500, body] : [404, {}]);
      await settle();
      byId("signin-form").on.submit({ preventDefault() {} });
      await settle();
      expect(byId("message").textContent).toBe(fr("access.js.signInFailed"));
      expect(byId("message").className).toBe("bad");
    }
  });

  it("says a refused Create with a null or non-JSON body generically, without an error", async () => {
    for (const body of [null, NOT_JSON]) {
      const message = await create(500, body);
      expect(message.textContent).toBe(fr("access.js.createFailed"));
      expect(message.className).toBe("bad");
    }
  });

  it("asks for a new password in French when the account must change it", async () => {
    const message = await create(400, { error: "password_change_required", error_description: "Choose a new password to sign in." });
    expect(message.textContent).toBe(fr("access.js.newPasswordNeeded"));
  });

  it("reads a device refusal in the service's API shape in French, an unknown one without its words", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const session = JSON.stringify({ access_token: "sample-access", refresh_token: "sample-refresh" });
    let answer: [number, unknown] = [400, { error: { code: "invalid_grant", message: "The code is unknown or has expired." } }];
    const { byId } = page(loginJs, "/device", url => {
      if (url === "/api/admin/v1/access/refresh") return [200, { access_token: "sample-access", refresh_token: "sample-refresh" }];
      if (url === "/api/admin/v1/access/session") return [200, {}];
      if (url === "/api/admin/v1/access/device-approvals") return answer;
      return [404, {}];
    }, { "ragon.session": session });
    await settle();
    byId("user-code").value = "ABCD-EFGH";
    byId("device-form").on.submit({ preventDefault() {} });
    await settle();
    expect(byId("message").textContent).toBe(fr("access.js.codeRejected"));
    answer = [503, { error: { code: "store_unavailable", message: "Store down." } }];
    byId("device-form").on.submit({ preventDefault() {} });
    await settle();
    expect(byId("message").textContent).toBe(fr("access.js.codeRejected"));
  });

  it("says an empty device approval was refused in French", async () => {
    const session = JSON.stringify({ access_token: "sample-access", refresh_token: "sample-refresh" });
    const { byId, requests } = page(loginJs, "/device", url => {
      if (url === "/api/admin/v1/access/refresh") return [200, { access_token: "sample-access", refresh_token: "sample-refresh" }];
      if (url === "/api/admin/v1/access/session") return [200, {}];
      if (url === "/api/admin/v1/access/device-approvals") return [400, { error: "invalid_request", error_description: "user_code is required." }];
      return [404, {}];
    }, { "ragon.session": session });
    await settle();
    expect(byId("device").hidden).toBe(false);
    byId("device-form").on.submit({ preventDefault() {} });
    await settle();
    expect(requests).toContain("/api/admin/v1/access/device-approvals");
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

  it.each([
    ["unreachable", "relayUnreachable"], ["bad_address", "relayBadAddress"], ["too_large", "relayTooLarge"],
    ["not_passed_on", "relayNotPassedOn"], ["timeout", "relayTimeout"], ["unreadable", "relayUnreadable"],
    ["toString", "signInFailed"],
  ])("says why the server's relay refused (%s) in French on both pages", async (reason, key) => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const refusal = { error: { code: "accounts_unavailable", reason, message: "fixture relay diagnostic" } };
    const account = page(accountJs, "/account", url => url === "/api/admin/v1/account/token" ? [503, refusal] : [401, {}]);
    const login = page(loginJs, "/login", url => url === "/api/admin/v1/access/logins" ? [503, refusal] : [404, {}]);
    await settle();
    account.byId("signin").on.submit({ preventDefault() {} });
    login.byId("signin-form").on.submit({ preventDefault() {} });
    await settle();
    expect(account.byId("status").textContent).toBe(fr(`access.js.${key}`));
    expect(login.byId("message").textContent).toBe(fr(`access.js.${key}`));
  });

  it("says a refused sign-in with a null or non-JSON body in French, never a parser's message", async () => {
    for (const body of [null, NOT_JSON]) {
      const { byId } = page(accountJs, "/account", url => url === "/oauth/token" ? [500, body] : [401, {}]);
      await settle();
      byId("signin").on.submit({ preventDefault() {} });
      await settle();
      expect(byId("status").textContent).toBe(fr("access.js.signInFailed"));
    }
  });

  it.each(["store_unavailable", "toString", "__proto__", "constructor"])("says an API failure with code %s in French and keeps the service's words in the console only", async code => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const { byId } = page(accountJs, "/account", url => url === "/api/admin/v1/account"
      ? [500, { error: { code, message: "fixture backend diagnostic" } }] : [404, {}], { "ragon.account.token": "sample-token" });
    await settle();
    expect(byId("status").textContent).toBe(fr("access.js.requestFailed").replace("{status}", "500"));
    expect(byId("status").textContent).not.toContain("fixture backend diagnostic");
    expect(warn.mock.calls.flat().join(" ")).toContain("fixture backend diagnostic");
    warn.mockRestore();
  });

  it.each([
    ["the current password is wrong", "/api/admin/v1/account/password", "password-form", [403, { error: { code: "invalid_password", message: "The current password is wrong." } }], "access.js.currentPasswordWrong"],
    ["a new password breaks the rule", "/api/admin/v1/account/password", "password-form", [400, { error: { code: "invalid_request", message: "Password is longer than 256 characters." } }], "access.js.passwordRule"],
    ["the last admin cannot be deleted", "/api/admin/v1/account", "delete-form", [409, { error: { code: "last_admin", message: "Cannot delete the last admin." } }], "access.js.lastAdmin"],
  ] as const)("says in French what to change when %s", async (_case, path, form, answer, key) => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    let submitted = false;
    const { byId } = page(accountJs, "/account", url => submitted && url === path ? [answer[0], answer[1]]
      : url === "/api/admin/v1/account" ? [200, { username: "sample-user", role: "admin" }] : [200, []],
      { "ragon.account.token": "sample-token" });
    await settle();
    byId("delete-confirm").value = "sample-user";
    submitted = true;
    byId(form).on.submit({ preventDefault() {} });
    await settle();
    expect(byId("status").textContent).toBe(fr(key));
  });

  it("writes session dates in the page's language", async () => {
    const lastUse = 1_765_000_000;
    const { byId } = page(accountJs, "/account", url => {
      if (url === "/api/admin/v1/account") return [200, { username: "sample-account", role: "user" }];
      if (url === "/api/admin/v1/account/sessions") return [200, { sessions: [{ id: "s1", machine: "m", client_id: "web", last_use: lastUse }] }];
      if (url === "/api/admin/v1/account/keys") return [200, { keys: [] }];
      return [200, {}];
    }, { "ragon.account.token": "sample-token" });
    await settle();
    const row = byId("sessions").children[0];
    expect(row.children[2].textContent).toBe(new Date(lastUse * 1000).toLocaleString("fr"));
    expect(row.children[2].textContent).not.toBe(new Date(lastUse * 1000).toLocaleString("en-US"));
  });
});
