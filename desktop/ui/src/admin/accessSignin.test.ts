import { describe, expect, it } from "vitest";

import LOCKED_HTML from "../../../../ragon-rs/web/static/locked.html?raw";
import LOGIN_FAILED_HTML from "../../../../ragon-rs/web/static/login-failed.html?raw";
import LOGIN_HTML from "../../../../ragon-rs/web/static/login.html?raw";
import DEVICE_SESSION_JS from "../../../../ragon-rs/web/static/device-session.js?raw";
import LOGIN_JS from "../../../../ragon-rs/web/static/login.js?raw";

interface FakeNode {
  tagName: string;
  id: string;
  className: string;
  textContent: string;
  value: string;
  type: string;
  hidden: boolean;
  listeners: Map<string, Array<(ev: { preventDefault: () => void }) => void>>;
  addEventListener: (type: string, fn: (ev: { preventDefault: () => void }) => void) => void;
  click: () => void;
  submit: () => void;
  focus: () => void;
}

function makeNode(tagName: string, id = "", hidden = false, className = "", type = "", textContent = ""): FakeNode {
  const listeners = new Map<string, Array<(ev: { preventDefault: () => void }) => void>>();
  const node: FakeNode = {
    tagName: tagName.toUpperCase(),
    id,
    className,
    textContent,
    value: "",
    type,
    hidden,
    listeners,
    focus() {},
    addEventListener(evType, fn) {
      const list = listeners.get(evType) ?? [];
      list.push(fn);
      listeners.set(evType, list);
    },
    click() {
      for (const fn of listeners.get("click") ?? []) fn({ preventDefault: () => {} });
    },
    submit() {
      for (const fn of listeners.get("submit") ?? []) fn({ preventDefault: () => {} });
    },
  };
  return node;
}

function parseLoginDom(opts: { appSession?: boolean; authorizeApp?: string; authorizeHost?: string }) {
  const byId = new Map<string, FakeNode>();
  let headingNode: FakeNode | null = null;
  const tagRegex = /<([a-z0-9]+)\b([^>]*)>([^<]*)/gi;
  let match: RegExpExecArray | null;
  while ((match = tagRegex.exec(LOGIN_HTML)) !== null) {
    const tag = match[1];
    const attrs = match[2];
    const text = match[3].trim();
    const idMatch = /\bid="([^"]+)"/.exec(attrs);
    const classMatch = /\bclass="([^"]+)"/.exec(attrs);
    const typeMatch = /\btype="([^"]+)"/.exec(attrs);
    const hidden = /\bhidden\b/.test(attrs);
    const node = makeNode(tag, idMatch?.[1] ?? "", hidden, classMatch?.[1] ?? "", typeMatch?.[1] ?? "", text);
    if (tag.toLowerCase() === "h1" && !headingNode) headingNode = node;
    if (idMatch) byId.set(idMatch[1], node);
  }
  const dataset: Record<string, string> = {};
  if (opts.appSession) dataset.appSession = "1";
  if (opts.authorizeApp) dataset.authorizeApp = opts.authorizeApp;
  if (opts.authorizeHost) dataset.authorizeHost = opts.authorizeHost;
  return {
    byId,
    headingNode,
    document: {
      title: "Sign in - Ragon",
      documentElement: { dataset },
      getElementById: (id: string) => byId.get(id) ?? null,
      querySelector: (sel: string) => (sel === "h1" ? headingNode : null),
    },
  };
}

async function flushMicrotasks(rounds = 8) {
  for (let i = 0; i < rounds; i++) {
    await new Promise<void>((r) => setTimeout(r, 0));
  }
}

interface Call {
  method: string;
  url: string;
  body: unknown;
  auth?: string;
}

function bootLoginPage(opts: {
  pathname: string;
  search?: string;
  appSession?: boolean;
  authorizeApp?: string;
  authorizeHost?: string;
  accountToken?: string;
  savedSession?: { access_token: string; refresh_token: string };
  responder?: (method: string, url: string, body: unknown) => { status: number; body: unknown; retryAfter?: string };
}) {
  const { byId, headingNode, document } = parseLoginDom({
    appSession: opts.appSession,
    authorizeApp: opts.authorizeApp,
    authorizeHost: opts.authorizeHost,
  });
  const storage = new Map<string, string>();
  if (opts.accountToken) storage.set("ragon.account.token", opts.accountToken);
  if (opts.savedSession) {
    storage.set("ragon.session", JSON.stringify({ ...opts.savedSession, at: 1 }));
  }
  const calls: Call[] = [];
  const location = { pathname: opts.pathname, search: opts.search ?? "", href: opts.pathname + (opts.search ?? "") };

  const localStorage = {
    getItem: (k: string) => storage.get(k) ?? null,
    setItem: (k: string, v: string) => storage.set(k, v),
    removeItem: (k: string) => storage.delete(k),
  };

  const fetchFn = (url: string, init?: { method?: string; headers?: Record<string, string>; body?: string }) => {
    const method = init?.method ?? "GET";
    const parsed = init?.body ? JSON.parse(init.body) : null;
    calls.push({ method, url, body: parsed, auth: init?.headers?.Authorization });
    const reply: { status: number; body: unknown; retryAfter?: string } = opts.responder
      ? opts.responder(method, url, parsed)
      : { status: 200, body: { access_token: "at-new", refresh_token: "rt-new" } };
    return Promise.resolve({
      ok: reply.status >= 200 && reply.status < 300,
      status: reply.status,
      headers: { get: (name: string) => (name.toLowerCase() === "retry-after" ? reply.retryAfter ?? null : null) },
      json: () => Promise.resolve(reply.body),
    });
  };

  // The browser's lock with one tab open: every request gets its turn at once.
  const oneTab = { request: (_name: string, turn: () => unknown) => Promise.resolve(turn()) };
  const run = new Function("document", "location", "localStorage", "fetch", "history", "window", "setTimeout",
    DEVICE_SESSION_JS + "\n" + LOGIN_JS);
  // Only the home-code poll uses a timer in the sign-in script.
  const pollSoon = (fn: () => void) => setTimeout(fn, 0);
  run(document, location, localStorage, fetchFn, { replaceState: () => {} }, { navigator: { locks: oneTab } }, pollSoon);

  return { byId, headingNode, document, calls, storage, location };
}

describe("access sign-in, device approval, consent & expired-link pages (S02, F13b, F23)", () => {
  it("uses a native submit form for sign-in (Enter submits primary Sign in) with Create account secondary (F13b)", async () => {
    const signinSection = /<section id="signin"[\s\S]*?<\/section>/i.exec(LOGIN_HTML)?.[0] ?? "";
    expect(signinSection).toMatch(/<form\b[^>]*id="signin-form"/i);
    const formContent = /<form\b[^>]*id="signin-form"[^>]*>([\s\S]*?)<\/form>/i.exec(signinSection)?.[1] ?? "";
    expect(formContent).toContain('id="username"');
    expect(formContent).toContain('id="password"');
    expect(formContent).toMatch(/<button\b[^>]*class="primary"[^>]*id="do-signin"[^>]*type="submit"/i);
    expect(formContent).toMatch(/<button\b(?![^>]*\bprimary\b)[^>]*id="do-create"[^>]*type="button"/i);

    const env = bootLoginPage({
      pathname: "/signin",
      appSession: true,
      responder: (_method, url, body) => {
        if (url === "/api/admin/v1/access/logins") return { status: 200, body: { access_token: "at1", refresh_token: "rt1", echo: body } };
        return { status: 200, body: { username: "ann", role: "admin" } };
      },
    });
    await flushMicrotasks();

    env.byId.get("username")!.value = "ann";
    env.byId.get("password")!.value = "secret";
    // Pressing Enter in #password fires submit on #signin-form.
    env.byId.get("signin-form")?.submit();
    await flushMicrotasks();

    const loginCall = env.calls.find((c) => c.url === "/api/admin/v1/access/logins");
    expect(loginCall?.body).toEqual({ username: "ann", password: "secret", create: false });
    expect(env.byId.get("done")?.hidden).toBe(false);
  });

  it("skips /api/admin/v1/access/session only when neither cookie nor served account exists, hands over when served account exists, tolerates 403 on /device, preserves session on 503, and always sends DELETE on sign-out (S02, R1)", async () => {
    // No cookie + no served account (appSession=false): zero /api/admin/v1/access/session POST calls on /device and /signin.
    const unconfiguredDevice = bootLoginPage({
      pathname: "/device",
      appSession: false,
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(unconfiguredDevice.calls.some((c) => c.url === "/api/admin/v1/access/session")).toBe(false);
    expect(unconfiguredDevice.byId.get("device")?.hidden).toBe(false);

    // Sign-out ALWAYS sends DELETE /api/admin/v1/access/session when a saved token exists, even when appSession=false.
    unconfiguredDevice.byId.get("do-device-logout")?.click();
    await flushMicrotasks();
    expect(unconfiguredDevice.calls.some((c) => c.method === "DELETE" && c.url === "/api/admin/v1/access/session" && c.auth === "Bearer at-new")).toBe(true);

    // Served account with no cookie (appSession=true): hands tokens to /api/admin/v1/access/session!
    const servedNoCookie = bootLoginPage({
      pathname: "/signin",
      appSession: true,
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(servedNoCookie.calls.some((c) => c.method === "POST" && c.url === "/api/admin/v1/access/session")).toBe(true);
    expect(servedNoCookie.byId.get("done")?.hidden).toBe(false);

    // On /device with appSession=true, a 403 on /api/admin/v1/access/session does not block device approval.
    const device403 = bootLoginPage({
      pathname: "/device",
      appSession: true,
      savedSession: { access_token: "at0", refresh_token: "rt0" },
      responder: (_method, url) => {
        if (url === "/api/admin/v1/access/session") return { status: 403, body: { error: "wrong_account" } };
        return { status: 200, body: { access_token: "at1", refresh_token: "rt1" } };
      },
    });
    await flushMicrotasks();
    expect(device403.byId.get("device")?.hidden).toBe(false);

    // Transient 503 on /api/admin/v1/access/session preserves saved session in localStorage instead of deleting it.
    const transient503 = bootLoginPage({
      pathname: "/signin",
      appSession: true,
      responder: (_method, url) => {
        if (url === "/api/admin/v1/access/logins") return { status: 200, body: { access_token: "at1", refresh_token: "rt1" } };
        if (url === "/api/admin/v1/access/session") return { status: 503, body: { error_description: "Accounts service busy." } };
        return { status: 200, body: {} };
      },
    });
    await flushMicrotasks();
    transient503.byId.get("username")!.value = "ann";
    transient503.byId.get("password")!.value = "pw";
    transient503.byId.get("signin-form")?.submit();
    await flushMicrotasks();
    expect(transient503.storage.has("ragon.session")).toBe(true);

    // 403 wrong_account on /signin drops saved session and surfaces error_description instead of showing #done.
    const wrongAccount = bootLoginPage({
      pathname: "/signin",
      appSession: true,
      responder: (_method, url) => {
        if (url === "/api/admin/v1/access/logins") return { status: 200, body: { access_token: "bt1", refresh_token: "rtb" } };
        if (url === "/api/admin/v1/access/session") {
          return { status: 403, body: { error: "wrong_account", error_description: "This ragon web belongs to another account." } };
        }
        return { status: 200, body: {} };
      },
    });
    await flushMicrotasks();
    wrongAccount.byId.get("username")!.value = "bea";
    wrongAccount.byId.get("password")!.value = "pw";
    wrongAccount.byId.get("signin-form")?.submit();
    await flushMicrotasks();

    expect(wrongAccount.byId.get("done")?.hidden).toBe(true);
    expect(wrongAccount.byId.get("signin")?.hidden).toBe(false);
    expect(wrongAccount.byId.get("message")?.textContent).toContain("belongs to another account");
    expect(wrongAccount.storage.has("ragon.session")).toBe(false);
  });

  it("renders task-specific headings, server-verified requester identity without extra UI calls, named approval actions, and safe ways back (F23)", async () => {
    expect(LOGIN_HTML).toMatch(/<form\b[^>]*id="signin-form"[^>]*method="post"/i);
    expect(LOGIN_HTML).toMatch(/<form\b[^>]*id="device-form"[^>]*method="post"/i);
    expect(LOGIN_FAILED_HTML).toMatch(/<h1\b[^>]*>Link expired<\/h1>/);
    expect(LOGIN_FAILED_HTML).toContain("two minutes");
    expect(LOGIN_FAILED_HTML).toContain('href="/"');
    expect(LOGIN_FAILED_HTML).not.toContain('href="/pair"');

    expect(LOCKED_HTML).toMatch(/<title\b[^>]*>Sign in to Ragon<\/title>/);

    const dev = bootLoginPage({
      pathname: "/device",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(dev.headingNode?.textContent).toBe("Approve a device");
    expect(dev.byId.get("do-approve")?.textContent).toBe("Approve device");

    // Unverified application query must NEVER echo attacker client_id into the consent prompt, and makes no GET /api/admin/v1/access/authorizations call.
    const unverified = bootLoginPage({
      pathname: "/oauth/authorize",
      search: "?client_id=PhishingBackupApp&redirect_uri=https://evil.invalid/cb",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(unverified.calls.some((c) => c.method === "GET" && c.url !== "/auth/enterprise/mode")).toBe(false);
    expect(unverified.headingNode?.textContent).toBe("Allow an application");
    expect(unverified.byId.get("authorize-detail")?.textContent).not.toContain("PhishingBackupApp");
    expect(unverified.byId.get("do-allow")?.textContent).toBe("Allow application");

    // Server-verified registered Forgejo client names Forgejo and its verified host without extra UI fetch calls.
    const verified = bootLoginPage({
      pathname: "/oauth/authorize",
      search: "?client_id=forgejo-node1&redirect_uri=https://node-alpha.local:3100/forge/user/oauth2/ragon/callback",
      authorizeApp: "Forgejo",
      authorizeHost: "node-alpha.local",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(verified.calls.some((c) => c.method === "GET" && c.url !== "/auth/enterprise/mode")).toBe(false);
    expect(verified.byId.get("authorize-detail")?.textContent).toContain("Forgejo");
    expect(verified.byId.get("authorize-detail")?.textContent).toContain("node-alpha.local");
    expect(verified.byId.get("do-allow")?.textContent).toBe("Allow Forgejo");
  });

  it("follows the v1 authorization answer's redirect", async () => {
    const env = bootLoginPage({
      pathname: "/oauth/authorize",
      search: "?client_id=forgejo",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
      responder: (_method, url) => url === "/api/admin/v1/access/authorizations"
        ? { status: 200, body: { state: "authorized", redirect: "https://forge.test/callback" } }
        : { status: 200, body: { access_token: "at1", refresh_token: "rt1" } },
    });
    await flushMicrotasks();
    env.byId.get("do-allow")?.click();
    await flushMicrotasks();
    expect(env.location.href).toBe("https://forge.test/callback");
  });

  it.each([
    ["the first sign-in", "?company=new", true],
    ["the company handoff", "?company=1", false],
  ])("shows the v1 session refusal's own message after %s", async (_, search, first) => {
    const env = bootLoginPage({
      pathname: "/signin",
      search,
      appSession: true,
      responder: (_method, url) => {
        if (url === "/api/admin/v1/access/session") return { status: 403, body: { error: { code: "policy_refused", message: "Refused by the node." } } };
        if (url === "/auth/enterprise/first") return { status: 200, body: { access_token: "at1", refresh_token: "rt1", suggested: "ann" } };
        if (url === "/auth/enterprise/session") return { status: 200, body: { access_token: "at1", refresh_token: "rt1" } };
        return { status: 200, body: {} };
      },
    });
    await flushMicrotasks();
    if (first) {
      env.byId.get("do-first")?.click();
      await flushMicrotasks();
    }
    expect(env.byId.get("message")?.textContent).toBe("Refused by the node.");
    expect(env.byId.get("signin")?.hidden).toBe(false);
  });


  it.each([
    ["company redirect", "?company=1", "/auth/enterprise/session", null, true],
    ["home code", "?reauth=1", "/auth/enterprise/home/session", "do-company", true],
    ["first name", "?company=new", "/auth/enterprise/first", "do-first", false],
  ])("replaces a refused browser account after verified %s sign-in", async (flow, search, endpoint, button, device) => {
    const grant = { access_token: "at-company", refresh_token: "rt-company", expires_in: 3600 };
    const env = bootLoginPage({
      pathname: "/signin",
      search,
      appSession: true,
      accountToken: "at-refused",
      savedSession: { access_token: "at-refused", refresh_token: "rt-refused" },
      responder: (_method, url, body) => {
        if (url === "/auth/enterprise/mode") return { status: 200, body: { enabled: true, home: flow === "home code" } };
        if (url === "/auth/enterprise/home/start") return { status: 200, body: { user_code: "ABCD" } };
        if (url === "/auth/enterprise/first" && !(body as { username?: string }).username) {
          return { status: 200, body: { suggested: "ann", return_to: "/signin?company=1" } };
        }
        if (url === endpoint) return { status: 200, body: grant };
        if (url === "/api/admin/v1/access/session") {
          if (_method === "DELETE") return { status: 200, body: {} };
          expect(env.storage.get("ragon.account.token")).toBe("at-refused");
          return { status: 200, body: {} };
        }
        throw new Error(`Unexpected request: ${url}`);
      },
    });
    await flushMicrotasks();
    if (button) env.byId.get(button)?.click();
    await flushMicrotasks();

    expect(env.calls).toContainEqual({ method: "POST", url: "/api/admin/v1/access/session",
      body: { refresh_token: grant.refresh_token }, auth: "Bearer " + grant.access_token });
    expect(env.byId.get("done")?.hidden).toBe(false);
    expect(env.storage.get("ragon.account.token")).toBe(grant.access_token);
    expect(env.storage.get("ragon.account.refresh")).toBe(grant.refresh_token);
    expect(JSON.parse(env.storage.get("ragon.session")!)).toMatchObject({ access_token: grant.access_token, refresh_token: grant.refresh_token, device });
    // A browser that holds a web account asks for the cookie that opens the web page with the grant
    // (#1289); the choice of a first name does not.
    const asked = env.calls.filter((call) => call.url === endpoint).map((call) => call.body as { remember_device?: boolean } | null | undefined);
    expect(asked.length).toBeGreaterThan(0);
    expect(asked.every((body) => (body?.remember_device ?? false) === device)).toBe(true);

    env.byId.get("do-logout")?.click();
    expect(env.storage.get("ragon.account.token"), "kept until the node has answered").toBe(grant.access_token);
    await flushMicrotasks();
    expect(env.storage.get("ragon.account.token")).toBeUndefined();
    expect(env.storage.get("ragon.account.refresh")).toBeUndefined();
    expect(env.storage.get("ragon.session")).toBeUndefined();
  });

  it("preserves the browser account when the company grant fails attachment", async () => {
    const env = bootLoginPage({
      pathname: "/signin",
      search: "?company=1",
      appSession: true,
      accountToken: "at-refused",
      savedSession: { access_token: "at-refused", refresh_token: "rt-refused" },
      responder: (_method, url) => url === "/api/admin/v1/access/session"
        ? { status: 403, body: { error: "wrong_account", error_description: "Wrong account." } }
        : { status: 200, body: { access_token: "at-other", refresh_token: "rt-other", expires_in: 3600 } },
    });
    await flushMicrotasks();

    expect(env.byId.get("signin")?.hidden).toBe(false);
    expect(env.storage.get("ragon.account.token")).toBe("at-refused");
    expect(JSON.parse(env.storage.get("ragon.session")!).refresh_token).toBe("rt-refused");
  });

  it("says that the page is another account's when the password sign-in is refused for it", async () => {
    const env = bootLoginPage({
      pathname: "/signin",
      appSession: true,
      accountToken: "at-refused",
      responder: (_method, url) => url === "/api/admin/v1/access/logins"
        ? { status: 403, body: { error: { code: "wrong_account", message: "fixture service words" } } }
        : { status: 200, body: { enabled: false } },
    });
    await flushMicrotasks();
    env.byId.get("username")!.value = "bob";
    env.byId.get("password")!.value = "bobs-own";
    env.byId.get("signin-form")?.submit();
    await flushMicrotasks();

    expect(env.calls.some((call) => call.url === "/api/admin/v1/access/logins")).toBe(true);
    expect(env.byId.get("message")?.textContent).toBe("This ragon web belongs to another account.");
    expect(env.storage.get("ragon.account.token")).toBe("at-refused");
  });

  it("keeps the two presses of a device approval through the form", async () => {
    const env = bootLoginPage({
      pathname: "/device",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
      responder: (_method, url) => url === "/api/admin/v1/access/device-approvals"
        ? { status: 200, body: { client: "ragon", machine: "laptop", requested_at: 0 } }
        : { status: 200, body: { access_token: "at1", refresh_token: "rt1" } },
    });
    await flushMicrotasks();
    env.byId.get("user-code")!.value = "abcd-efgh";
    const approvals = () => env.calls.filter((c) => c.url === "/api/admin/v1/access/device-approvals").map((c) => c.body);
    env.byId.get("device-form")?.submit();
    await flushMicrotasks();
    expect(approvals()).toEqual([{ user_code: "ABCDEFGH", decision: "check" }]);
    expect(env.byId.get("request-info")?.textContent).toContain("ragon, laptop");
    env.byId.get("device-form")?.submit();
    await flushMicrotasks();
    expect(approvals()[1]).toEqual({ user_code: "ABCDEFGH" });
  });

  it("asks for a new password when the node requires a change", async () => {
    const env = bootLoginPage({
      pathname: "/signin",
      responder: () => ({ status: 403, body: { error: { code: "password_change_required" } } }),
    });
    await flushMicrotasks();
    env.byId.get("signin-form")?.submit();
    await flushMicrotasks();
    expect(env.byId.get("new-password-row")?.hidden).toBe(false);
  });
});

describe("the sign-in limit's wait", () => {
  async function refusedSignIn(status: number, code: string, retryAfter?: string) {
    const env = bootLoginPage({
      pathname: "/signin",
      responder: (_method, url) => (url === "/api/admin/v1/access/logins"
        ? { status, body: { error: { code, message: "no" } }, retryAfter }
        : { status: 401, body: {} }),
    });
    await flushMicrotasks();
    env.byId.get("username")!.value = "fixture-account";
    env.byId.get("password")!.value = "secret";
    env.byId.get("signin-form")?.submit();
    await flushMicrotasks();
    return env.byId.get("message")!.textContent;
  }

  it("says that there were too many attempts and how long to wait (bug #6520)", async () => {
    expect(await refusedSignIn(400, "invalid_grant", "900")).toBe("Too many attempts. Wait 15 min and try again.");
    expect(await refusedSignIn(400, "invalid_grant", "90")).toBe("Too many attempts. Wait 2 min and try again.");
    expect(await refusedSignIn(400, "invalid_grant", "1")).toBe("Too many attempts. Wait 1 s and try again.");
    expect(await refusedSignIn(429, "rate_limited", "59")).toBe("Too many attempts. Wait 59 s and try again.");
  });

  it("says only that the sign-in failed when no wait is named, or another refusal carries one", async () => {
    expect(await refusedSignIn(400, "invalid_grant")).toBe("Sign in failed.");
    expect(await refusedSignIn(400, "invalid_grant", "soon")).toBe("Sign in failed.");
    expect(await refusedSignIn(503, "accounts_unavailable", "5")).toBe("Sign in failed.");
  });
});
