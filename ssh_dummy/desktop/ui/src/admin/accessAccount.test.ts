import { describe, expect, it } from "vitest";

import ACCOUNT_HTML from "../../../../ragon-rs/web/static/account.html?raw";
import ACCOUNT_JS from "../../../../ragon-rs/web/static/account.js?raw";
import DEVICE_SESSION_JS from "../../../../ragon-rs/web/static/device-session.js?raw";

interface FakeNode {
  tagName: string;
  id: string;
  className: string;
  textContent: string;
  value: string;
  type: string;
  hidden: boolean;
  open: boolean;
  children: FakeNode[];
  firstChild: FakeNode | null;
  attributes: Map<string, string>;
  listeners: Map<string, Array<(ev: { preventDefault: () => void }) => void>>;
  appendChild: (child: FakeNode) => FakeNode;
  removeChild: (child: FakeNode) => FakeNode;
  setAttribute: (name: string, val: string) => void;
  removeAttribute: (name: string) => void;
  addEventListener: (type: string, fn: (ev: { preventDefault: () => void }) => void) => void;
  click: () => void;
  submit: () => void;
  showModal: () => void;
  close: () => void;
  focus: () => void;
}

function makeElement(tagName: string, id = "", hidden = false): FakeNode {
  const children: FakeNode[] = [];
  const attributes = new Map<string, string>();
  const listeners = new Map<string, Array<(ev: { preventDefault: () => void }) => void>>();
  let rawText = "";
  const node: FakeNode = {
    tagName: tagName.toUpperCase(),
    id,
    className: "",
    get textContent(): string {
      if (children.length === 0) return rawText;
      return rawText + children.map((c) => c.textContent).join(" ");
    },
    set textContent(val: string) {
      children.length = 0;
      rawText = val ?? "";
    },
    value: "",
    type: "",
    hidden,
    open: false,
    children,
    get firstChild() {
      return children[0] ?? null;
    },
    attributes,
    listeners,
    appendChild(child: FakeNode) {
      children.push(child);
      return child;
    },
    removeChild(child: FakeNode) {
      const idx = children.indexOf(child);
      if (idx >= 0) children.splice(idx, 1);
      return child;
    },
    setAttribute(name: string, val: string) {
      attributes.set(name, val);
      if (name === "open") node.open = true;
    },
    removeAttribute(name: string) {
      attributes.delete(name);
      if (name === "open") node.open = false;
    },
    addEventListener(type: string, fn: (ev: { preventDefault: () => void }) => void) {
      const list = listeners.get(type) ?? [];
      list.push(fn);
      listeners.set(type, list);
    },
    click() {
      for (const fn of listeners.get("click") ?? []) fn({ preventDefault: () => {} });
    },
    submit() {
      for (const fn of listeners.get("submit") ?? []) fn({ preventDefault: () => {} });
    },
    showModal() {
      node.open = true;
    },
    close() {
      node.open = false;
    },
    focus() {},
  };
  return node;
}

function buildAccountDom() {
  const byId = new Map<string, FakeNode>();
  const tagRegex = /<([a-z0-9]+)\b([^>]*)>/gi;
  let match: RegExpExecArray | null;
  while ((match = tagRegex.exec(ACCOUNT_HTML)) !== null) {
    const tag = match[1];
    const attrs = match[2];
    const idMatch = /\bid="([^"]+)"/.exec(attrs);
    if (idMatch) {
      const hidden = /\bhidden\b/.test(attrs);
      byId.set(idMatch[1], makeElement(tag, idMatch[1], hidden));
    }
  }
  return {
    byId,
    document: {
      getElementById: (id: string) => byId.get(id) ?? null,
      createElement: (tag: string) => makeElement(tag),
    },
  };
}

interface CallRecord {
  method: string;
  path: string;
  headers: Record<string, string>;
  body?: string;
}

async function flushMicrotasks(rounds = 8) {
  for (let i = 0; i < rounds; i++) {
    await new Promise<void>((r) => setTimeout(r, 0));
  }
}

function bootAccountPage(
  responder: (method: string, path: string) => { status: number; body: unknown },
  initialToken?: string,
) {
  const { byId, document } = buildAccountDom();
  const storage = new Map<string, string>();
  if (initialToken) storage.set("ragon.account.token", initialToken);
  const calls: CallRecord[] = [];
  const constructedErrors: string[] = [];

  class TrackedError extends Error {
    status?: number;
    constructor(message?: string) {
      super(message);
      constructedErrors.push(message ?? "");
    }
  }

  const localStorage = {
    getItem: (k: string) => storage.get(k) ?? null,
    setItem: (k: string, v: string) => storage.set(k, v),
    removeItem: (k: string) => storage.delete(k),
  };

  const fetchFn = (path: string, init?: { method?: string; headers?: Record<string, string>; body?: string }) => {
    const method = init?.method ?? "GET";
    calls.push({ method, path, headers: init?.headers ?? {}, body: init?.body });
    const reply = responder(method, path);
    const text = reply.body === null || reply.body === undefined ? "" : JSON.stringify(reply.body);
    return Promise.resolve({
      ok: reply.status >= 200 && reply.status < 300,
      status: reply.status,
      text: () => Promise.resolve(text),
      json: () => Promise.resolve(reply.body),
    });
  };

  const windowObj = {
    confirm: () => true,
    // The browser's lock with one tab open: every request gets its turn at once.
    navigator: { locks: { request: async (_name: string, turn: () => unknown) => turn() } },
    location: { reload: () => {} },
  };

  const run = new Function("document", "localStorage", "fetch", "window", "location", "Error", DEVICE_SESSION_JS + "\n" + ACCOUNT_JS);
  run(document, localStorage, fetchFn, windowObj, windowObj.location, TrackedError);

  return { byId, calls, constructedErrors, storage };
}

describe("web Account static page (S03, S04, F1b, heading hierarchy)", () => {
  it("keeps h1 as the sole page title at the top with h2 sections and optional h3 dialog headings below", () => {
    const headings: Array<{ level: number; text: string }> = [];
    for (const m of ACCOUNT_HTML.matchAll(/<(h[1-6])\b[^>]*>([\s\S]*?)<\/\1>/gi)) {
      headings.push({
        level: Number(m[1].slice(1)),
        text: m[2].replace(/<[^>]+>/g, "").trim(),
      });
    }
    expect(headings.length).toBeGreaterThan(5);
    expect(headings[0]).toEqual({ level: 1, text: "Account" });
    expect(headings.filter((h) => h.level === 1)).toHaveLength(1);
    for (let i = 1; i < headings.length; i++) {
      expect(headings[i].level).toBeGreaterThanOrEqual(2);
      expect(headings[i].level).toBeLessThanOrEqual(headings[i - 1].level + 1);
    }
  });

  it("keeps a stale-token 401 on GET /api/admin/v1/account an expected probe (S03)", async () => {
    const { byId, calls, constructedErrors } = bootAccountPage(() => ({ status: 401, body: { error: { message: "Incorrect API key provided." } } }), "stale");
    await flushMicrotasks();
    expect(calls.map((c) => `${c.method} ${c.path}`)).toEqual(["GET /api/admin/v1/account"]);
    expect(constructedErrors).toEqual([]);
    expect(byId.get("signin")?.hidden).toBe(false);
  });

  it("treats GET /api/admin/v1/account 401 when signed out as an expected probe without constructing or throwing an Error (S03)", async () => {
    const { byId, calls, constructedErrors } = bootAccountPage((_method, path) => {
      if (path === "/api/admin/v1/account") {
        return { status: 401, body: { error: { message: "Incorrect API key provided." } } };
      }
      return { status: 404, body: {} };
    });
    await flushMicrotasks();

    expect(calls).toEqual([]);
    expect(constructedErrors).toEqual([]);
    expect(byId.get("signin")?.hidden).toBe(false);
    expect(byId.get("signed-in")?.hidden).toBe(true);
    expect(byId.get("status")?.className).toBe("");
    expect(byId.get("status")?.textContent).toContain("Sign in");
  });

  it("queries /api/admin/v1/nodes/sample-primary/accounts only for admins and degrades cleanly if an older primary answers 405 (S04)", async () => {
    const nonAdmin = bootAccountPage((_method, path) => {
      if (path === "/api/admin/v1/account") {
        return { status: 200, body: { username: "maya", role: "user", email: "maya@node.local", primary_name: "node" } };
      }
      if (path === "/api/admin/v1/account/keys") return { status: 200, body: { keys: [] } };
      return { status: 200, body: {} };
    }, "tok-user");
    await flushMicrotasks();
    expect(nonAdmin.calls.some((c) => c.path === "/api/admin/v1/nodes/sample-primary/accounts")).toBe(false);
    expect(nonAdmin.byId.get("admin")?.hidden).toBe(true);

    const adminOldPrimary = bootAccountPage((_method, path) => {
      if (path === "/api/admin/v1/account") {
        return { status: 200, body: { username: "alex", role: "admin", email: "alex@node.local", primary_name: "node" } };
      }
      if (path === "/api/admin/v1/account/keys") return { status: 200, body: { keys: [] } };
      if (path === "/api/admin/v1/session") return { status: 200, body: { primary: "sample-primary" } };
      if (path === "/api/admin/v1/nodes/sample-primary/accounts") return { status: 405, body: { error: { message: "GET is not allowed here." } } };
      return { status: 200, body: {} };
    }, "tok-admin");
    await flushMicrotasks();
    expect(adminOldPrimary.calls.some((c) => c.method === "GET" && c.path === "/api/admin/v1/nodes/sample-primary/accounts")).toBe(true);
    expect(adminOldPrimary.byId.get("status")?.className).not.toBe("error");
  });

  it("lists people for admins without name-only destructive buttons and points to Admin > Accounts (F1c)", async () => {
    const page = bootAccountPage((_method, path) => {
      if (path === "/api/admin/v1/account") {
        return { status: 200, body: { username: "alex", role: "admin", email: "alex@node.local", primary_name: "node" } };
      }
      if (path === "/api/admin/v1/account/keys") return { status: 200, body: { keys: [] } };
      if (path === "/api/admin/v1/session") return { status: 200, body: { primary: "sample-primary" } };
      if (path === "/api/admin/v1/nodes/sample-primary/accounts") {
        return { status: 200, body: { items: [{ id: "ana", attributes: [{ key: "username", value: "ana" }, { key: "role", value: "user" }] }] } };
      }
      return { status: 200, body: {} };
    }, "tok-admin");
    await flushMicrotasks();
    const rows = page.byId.get("users")?.children ?? [];
    expect(rows).toHaveLength(1);
    expect(rows[0].textContent).toContain("ana");
    const buttons = (node: { tagName: string; children: Array<{ tagName: string; children: unknown[] }> }): number =>
      (node.tagName === "BUTTON" ? 1 : 0) + node.children.reduce((sum, child) => sum + buttons(child as typeof node), 0);
    expect(buttons(rows[0])).toBe(0);
    expect(page.calls.some((c) => c.path.startsWith("/api/admin/v1/nodes/sample-primary/accounts/ana"))).toBe(false);
    expect(ACCOUNT_JS).not.toContain("window.confirm(");
    // The home page opens in chat, not Admin: the link names where it goes and the steps from there.
    expect(ACCOUNT_HTML).toMatch(/open <a href="\/" data-admin-control="account-open-admin">Ragon home<\/a> and choose Admin, then Accounts\./);
  });

  it("confirms Revoke all sessions first, listing affected sessions and whether this browser is included (F1b)", async () => {
    const { byId, calls } = bootAccountPage((method, path) => {
      if (path === "/api/admin/v1/account") {
        return { status: 200, body: { username: "alex", role: "user", email: "alex@node.local", primary_name: "node" } };
      }
      if (path === "/api/admin/v1/account/sessions" && method === "GET") {
        return {
          status: 200,
          body: {
            sessions: [
              { id: 11, machine: "Studio Laptop", client_id: "ragon-web", last_use: 1700000000, current: true },
              { id: 12, machine: "Office Box", client_id: "ragon", last_use: 1700000600, current: false },
            ],
          },
        };
      }
      if (path === "/api/admin/v1/account/sessions" && method === "DELETE") {
        return { status: 200, body: { revoked: 2 } };
      }
      if (path === "/api/admin/v1/account/keys") return { status: 200, body: { keys: [] } };
      return { status: 200, body: {} };
    }, "tok-session");
    await flushMicrotasks();

    const dialog = byId.get("revoke-all-dialog");
    expect(dialog).toBeDefined();
    expect(dialog?.hidden).toBe(true);

    // Clicking Revoke all sessions opens confirmation without firing DELETE yet.
    byId.get("revoke-all")?.click();
    await flushMicrotasks();
    expect(calls.some((c) => c.method === "DELETE" && c.path === "/api/admin/v1/account/sessions")).toBe(false);
    expect(dialog?.hidden).toBe(false);
    expect(byId.get("revoke-all-summary")?.textContent).toContain("this browser");
    const listText = byId.get("revoke-all-list")?.textContent ?? "";
    expect(listText).toContain("Studio Laptop");
    expect(listText).toContain("Office Box");
    expect(listText).toContain("this browser");

    // Cancelling closes the dialog and still sends no DELETE.
    byId.get("revoke-all-cancel")?.click();
    await flushMicrotasks();
    expect(dialog?.hidden).toBe(true);
    expect(calls.some((c) => c.method === "DELETE" && c.path === "/api/admin/v1/account/sessions")).toBe(false);

    // Confirming sends DELETE /api/admin/v1/account/sessions.
    byId.get("revoke-all")?.click();
    byId.get("revoke-all-confirm")?.click();
    await flushMicrotasks();
    expect(dialog?.hidden).toBe(true);
    expect(calls.some((c) => c.method === "DELETE" && c.path === "/api/admin/v1/account/sessions")).toBe(true);
  });

  it("labels the administration boundary and separates personal from whole-account actions (X4)", () => {
    const personalPos = ACCOUNT_HTML.indexOf('id="personal-account"');
    const wholePos = ACCOUNT_HTML.indexOf('id="whole-account"');
    const adminPos = ACCOUNT_HTML.indexOf('id="admin"');
    expect(personalPos).toBeGreaterThan(-1);
    expect(wholePos).toBeGreaterThan(personalPos);
    expect(adminPos).toBeGreaterThan(wholePos);

    const personalSlice = ACCOUNT_HTML.slice(personalPos, wholePos);
    const wholeSlice = ACCOUNT_HTML.slice(wholePos, adminPos);
    const adminSlice = ACCOUNT_HTML.slice(adminPos);

    expect(personalSlice).toContain(">Your account</h2>");
    expect(personalSlice).toContain('id="signout"');
    expect(personalSlice).toContain('id="sessions"');
    expect(personalSlice).toContain('id="keys"');
    expect(personalSlice).toContain('id="bindings"');
    expect(personalSlice).toContain('id="password-form"');
    expect(personalSlice).toContain('id="usage"');
    expect(personalSlice).not.toContain('id="delete-form"');
    expect(personalSlice).not.toContain('id="users"');

    expect(wholeSlice).toContain(">Whole-account actions</h2>");
    expect(wholeSlice).toContain('id="delete-form"');
    expect(wholeSlice).toContain("Sign out");
    expect(wholeSlice).not.toContain('id="users"');

    expect(adminSlice).toContain(">Administration</h2>");
    expect(adminSlice).toContain("Administrator boundary");
    expect(adminSlice).toContain('data-admin-control="account-open-admin">Ragon home</a>');
    expect(adminSlice).toContain("choose Admin, then Accounts");
    expect(adminSlice).toContain('id="users"');
  });
});
