import { describe, expect, it } from "vitest";

import LOCKED_HTML from "../../../../ragon-rs/web/static/locked.html?raw";
import LOGIN_FAILED_HTML from "../../../../ragon-rs/web/static/login-failed.html?raw";
import LOGIN_HTML from "../../../../ragon-rs/web/static/login.html?raw";
import LOGIN_JS from "../../../../ragon-rs/web/static/login.js?raw";
import PAIR_HTML from "../../../../ragon-rs/web/static/pair.html?raw";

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

function parseLoginDom(appSession: boolean) {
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
  return {
    byId,
    headingNode,
    document: {
      title: "Sign in - Ragon",
      documentElement: { dataset: appSession ? { appSession: "1" } : {} },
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
  savedSession?: { access_token: string; refresh_token: string };
  responder?: (method: string, url: string, body: unknown) => { status: number; body: unknown };
}) {
  const { byId, headingNode, document } = parseLoginDom(Boolean(opts.appSession));
  const storage = new Map<string, string>();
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
    const reply = opts.responder
      ? opts.responder(method, url, parsed)
      : { status: 200, body: { access_token: "at-new", refresh_token: "rt-new" } };
    return Promise.resolve({
      ok: reply.status >= 200 && reply.status < 300,
      status: reply.status,
      json: () => Promise.resolve(reply.body),
    });
  };

  const run = new Function("document", "location", "localStorage", "fetch", LOGIN_JS);
  run(document, location, localStorage, fetchFn);

  return { byId, headingNode, document, calls, storage, location };
}

describe("access sign-in, device approval, consent, pair & expired-link pages (S02, F13b, F23)", () => {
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
        if (url === "/api/auth/login") return { status: 200, body: { access_token: "at1", refresh_token: "rt1", echo: body } };
        return { status: 200, body: { username: "ann", role: "admin" } };
      },
    });
    await flushMicrotasks();

    env.byId.get("username")!.value = "ann";
    env.byId.get("password")!.value = "secret";
    // Pressing Enter in #password fires submit on #signin-form.
    env.byId.get("signin-form")?.submit();
    await flushMicrotasks();

    const loginCall = env.calls.find((c) => c.url === "/api/auth/login");
    expect(loginCall?.body).toEqual({ username: "ann", password: "secret", create: false });
    expect(env.byId.get("done")?.hidden).toBe(false);
  });

  it("never calls /api/auth/session on /device, /oauth/authorize, or unpaired /signin, and surfaces 403 wrong_account on paired /signin (S02)", async () => {
    const deviceEnv = bootLoginPage({
      pathname: "/device",
      appSession: false,
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(deviceEnv.calls.some((c) => c.url === "/api/auth/session")).toBe(false);
    expect(deviceEnv.byId.get("device")?.hidden).toBe(false);

    const unpairedSignin = bootLoginPage({
      pathname: "/signin",
      appSession: false,
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(unpairedSignin.calls.some((c) => c.url === "/api/auth/session")).toBe(false);
    expect(unpairedSignin.byId.get("done")?.hidden).toBe(false);

    const wrongAccount = bootLoginPage({
      pathname: "/signin",
      appSession: true,
      responder: (_method, url) => {
        if (url === "/api/auth/login") return { status: 200, body: { access_token: "bt1", refresh_token: "rtb" } };
        if (url === "/api/auth/session") {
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

  it("renders task-specific headings, verified-only requester identity, named approval actions, and safe ways back (F23)", async () => {
    expect(PAIR_HTML).toContain("<h1>Pair this device</h1>");
    expect(PAIR_HTML).toContain("ten minutes");
    expect(PAIR_HTML).toContain('href="/"');

    expect(LOGIN_FAILED_HTML).toContain("<h1>Link expired</h1>");
    expect(LOGIN_FAILED_HTML).toContain("two minutes");
    expect(LOGIN_FAILED_HTML).toContain('href="/pair"');

    expect(LOCKED_HTML).toContain("<title>Sign in to Ragon</title>");

    const dev = bootLoginPage({
      pathname: "/device",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
    });
    await flushMicrotasks();
    expect(dev.headingNode?.textContent).toBe("Approve a device");
    expect(dev.byId.get("do-approve")?.textContent).toBe("Approve device");

    // Unverified application query must NEVER echo attacker client_id into the consent prompt.
    const unverified = bootLoginPage({
      pathname: "/oauth/authorize",
      search: "?client_id=PhishingBackupApp&redirect_uri=https://evil.invalid/cb",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
      responder: (_method, url) => {
        if (url.startsWith("/api/auth/authorize?")) return { status: 200, body: { verified: false } };
        return { status: 200, body: { access_token: "at1", refresh_token: "rt1" } };
      },
    });
    await flushMicrotasks();
    expect(unverified.headingNode?.textContent).toBe("Allow an application");
    expect(unverified.byId.get("authorize-detail")?.textContent).not.toContain("PhishingBackupApp");
    expect(unverified.byId.get("do-allow")?.textContent).toBe("Allow application");

    // Verified registered Forgejo client names Forgejo and its verified host.
    const verified = bootLoginPage({
      pathname: "/oauth/authorize",
      search: "?client_id=forgejo-node1&redirect_uri=https://node-alpha.local:3100/forge/user/oauth2/ragon/callback",
      savedSession: { access_token: "at0", refresh_token: "rt0" },
      responder: (_method, url) => {
        if (url.startsWith("/api/auth/authorize?")) {
          return { status: 200, body: { verified: true, application: "Forgejo", host: "node-alpha.local" } };
        }
        return { status: 200, body: { access_token: "at1", refresh_token: "rt1" } };
      },
    });
    await flushMicrotasks();
    expect(verified.byId.get("authorize-detail")?.textContent).toContain("Forgejo");
    expect(verified.byId.get("authorize-detail")?.textContent).toContain("node-alpha.local");
    expect(verified.byId.get("do-allow")?.textContent).toBe("Allow Forgejo");
  });
});
