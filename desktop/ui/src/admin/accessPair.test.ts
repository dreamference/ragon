import { describe, expect, it } from "vitest";

import PAIR_HTML from "../../../../ragon-rs/web/static/pair.html?raw";
import PAIR_JS from "../../../../ragon-rs/web/static/pair.js?raw";

interface FakeEl {
  id: string;
  value: string;
  textContent: string;
  hidden: boolean;
  disabled: boolean;
  listeners: Map<string, Array<(ev: { preventDefault: () => void }) => void>>;
  addEventListener: (type: string, fn: (ev: { preventDefault: () => void }) => void) => void;
  querySelector: (sel: string) => FakeEl | null;
  submit: () => void;
}

function makeEl(id = "", textContent = "", hidden = false): FakeEl {
  const listeners = new Map<string, Array<(ev: { preventDefault: () => void }) => void>>();
  return {
    id,
    value: "",
    textContent,
    hidden,
    disabled: false,
    listeners,
    addEventListener(type, fn) {
      const list = listeners.get(type) ?? [];
      list.push(fn);
      listeners.set(type, list);
    },
    querySelector: () => null,
    submit() {
      for (const fn of listeners.get("submit") ?? []) fn({ preventDefault: () => {} });
    },
  };
}

async function flushMicrotasks(rounds = 8) {
  for (let i = 0; i < rounds; i++) {
    await new Promise<void>((r) => setTimeout(r, 0));
  }
}

function bootPairPage(responder: (url: string, init: { method?: string; headers?: Record<string, string>; body?: string; credentials?: string }) => {
  status: number;
  contentType: string;
  body: string;
  redirected?: boolean;
  url?: string;
}) {
  const h1 = makeEl("h1", "Pair this device");
  const message = makeEl("message", "", true);
  const code = makeEl("code");
  const name = makeEl("name");
  const button = makeEl("submit-btn", "Pair device");
  const form = makeEl("pair-form");
  form.querySelector = (sel: string) => (sel === 'button[type="submit"]' ? button : null);

  const byId = new Map<string, FakeEl>([
    ["message", message],
    ["code", code],
    ["name", name],
  ]);

  const calls: Array<{ url: string; init: { method?: string; headers?: Record<string, string>; body?: string; credentials?: string } }> = [];
  let assignedTo = "";

  const document = {
    title: "Pair this device - Ragon",
    getElementById: (id: string) => byId.get(id) ?? null,
    querySelector: (sel: string) => {
      if (sel === 'form[action="/pair"]') return form;
      if (sel === "h1") return h1;
      return null;
    },
  };

  const location = {
    origin: "http://127.0.0.1:3100",
    assign: (target: string) => {
      assignedTo = target;
    },
  };

  const fetchFn = (url: string, init: { method?: string; headers?: Record<string, string>; body?: string; credentials?: string }) => {
    calls.push({ url, init });
    const reply = responder(url, init);
    return Promise.resolve({
      ok: reply.status >= 200 && reply.status < 300,
      status: reply.status,
      redirected: Boolean(reply.redirected),
      url: reply.url ?? "http://127.0.0.1:3100/pair",
      headers: {
        get: (k: string) => (k.toLowerCase() === "content-type" ? reply.contentType : null),
      },
      text: () => Promise.resolve(reply.body),
    });
  };

  const run = new Function("document", "location", "fetch", "DOMParser", PAIR_JS);
  run(document, location, fetchFn, undefined);

  return { document, h1, message, code, name, button, form, calls, getAssignedTo: () => assignedTo };
}

describe("Pair page optional device name and reachable titled invalid/expired-code outcomes (X3)", () => {
  it("labels device name optional and links external /pair.js under strict CSP", () => {
    expect(PAIR_HTML).toMatch(/<label\b[^>]*for="name"[^>]*>[\s\S]*?\(optional\)/i);
    expect(PAIR_HTML).toContain('<script src="/pair.js"></script>');
    expect(PAIR_HTML).not.toMatch(/<script>(?!<\/script>)/i);
  });

  it("submits POST /pair via same-origin fetch and updates title, h1, and alert message on invalid or expired code", async () => {
    const invalidEnv = bootPairPage(() => ({
      status: 401,
      contentType: "text/html; charset=utf-8",
      body: '<!doctype html><html><head><title>Pairing code not accepted - Ragon</title></head><body><main><h1>Pairing code not accepted</h1><p id="message" class="error" role="status">That pairing code was not accepted. Check the eight digits, or run `ragon web pair` for a new one.</p></main></body></html>',
    }));

    invalidEnv.code.value = "12345678";
    invalidEnv.name.value = "";
    invalidEnv.form.submit();
    await flushMicrotasks();

    expect(invalidEnv.calls).toHaveLength(1);
    expect(invalidEnv.calls[0].url).toBe("/pair");
    expect(invalidEnv.calls[0].init.method).toBe("POST");
    expect(invalidEnv.calls[0].init.credentials).toBe("same-origin");
    expect(invalidEnv.calls[0].init.headers?.Accept).toBe("text/html");
    expect(invalidEnv.calls[0].init.body).toBe("code=12345678&name=");
    expect(invalidEnv.document.title).toBe("Pairing code not accepted - Ragon");
    expect(invalidEnv.h1.textContent).toBe("Pairing code not accepted");
    expect(invalidEnv.message.hidden).toBe(false);
    expect(invalidEnv.message.textContent).toContain("was not accepted");
    expect(invalidEnv.button.disabled).toBe(false);

    const expiredEnv = bootPairPage(() => ({
      status: 401,
      contentType: "text/html; charset=utf-8",
      body: '<!doctype html><html><head><title>Pairing code expired - Ragon</title></head><body><main><h1>Pairing code expired</h1><p id="message" class="error" role="status">That pairing code has expired. Run `ragon web pair` for a new one.</p></main></body></html>',
    }));

    expiredEnv.code.value = "87654321";
    expiredEnv.form.submit();
    await flushMicrotasks();

    expect(expiredEnv.document.title).toBe("Pairing code expired - Ragon");
    expect(expiredEnv.h1.textContent).toBe("Pairing code expired");
    expect(expiredEnv.message.hidden).toBe(false);
    expect(expiredEnv.message.textContent).toContain("has expired");

    const okEnv = bootPairPage(() => ({
      status: 200,
      contentType: "text/html; charset=utf-8",
      body: "",
      redirected: true,
      url: "http://127.0.0.1:3100/",
    }));
    okEnv.code.value = "11223344";
    okEnv.form.submit();
    await flushMicrotasks();
    expect(okEnv.getAssignedTo()).toBe("/");
  });
});
