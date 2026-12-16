import { describe, expect, it } from "vitest";

import DEVICES_JS from "../../../../ragon-rs/web/static/devices.js?raw";

interface FakeInput {
  name: string;
  value: string;
  disabled?: boolean;
}

interface FakeButton {
  disabled: boolean;
}

interface FakeForm {
  action: string;
  method: string;
  dataset: Record<string, string>;
  inputs: FakeInput[];
  button: FakeButton;
  getAttribute: (attr: string) => string | null;
  querySelector: (sel: string) => FakeButton | null;
  querySelectorAll: (sel: string) => FakeInput[];
}

interface FakeMain {
  html: string;
  parentNode: { replaceChild: (next: FakeMain, prev: FakeMain) => void } | null;
  querySelectorAll: (sel: string) => Array<{ parentNode: { removeChild: (el: unknown) => void } | null }>;
  cloneNode: (deep?: boolean) => FakeMain;
}

function makeForm(action: string, inputs: FakeInput[] = [], method = "post"): FakeForm {
  const button: FakeButton = { disabled: false };
  return {
    action,
    method,
    dataset: {},
    inputs,
    button,
    getAttribute(attr) {
      if (attr === "action") return action;
      if (attr === "method") return method;
      return null;
    },
    querySelector(sel) {
      return sel === 'button[type="submit"]' ? button : null;
    },
    querySelectorAll(sel) {
      return sel === "input[name]" ? inputs : [];
    },
  };
}

async function flushMicrotasks(rounds = 8) {
  for (let i = 0; i < rounds; i++) {
    await new Promise<void>((r) => setTimeout(r, 0));
  }
}

function bootDevicesPage(
  responder: (
    url: string,
    init: { method?: string; headers?: Record<string, string>; body?: string; credentials?: string },
  ) => {
    status: number;
    contentType: string;
    body: string;
    redirected?: boolean;
    url?: string;
    rejectNetwork?: boolean;
  },
  runScript = true,
) {
  const messageBox = { textContent: "", hidden: true };
  let currentMain: FakeMain;
  const bodyParent = {
    replaceChild(next: FakeMain, prev: FakeMain) {
      if (currentMain === prev) {
        next.parentNode = bodyParent;
        currentMain = next;
      }
    },
  };
  currentMain = {
    html: "<h1>Devices</h1>",
    parentNode: bodyParent,
    querySelectorAll: () => [],
    cloneNode() {
      return { ...this };
    },
  };

  const listeners = new Map<string, Array<(ev: { target: FakeForm; preventDefault: () => void }) => void>>();
  const calls: Array<{
    url: string;
    init: { method?: string; headers?: Record<string, string>; body?: string; credentials?: string };
  }> = [];
  let assignedTo = "";

  const document = {
    title: "Devices",
    getElementById(id: string) {
      return id === "devices-message" ? messageBox : null;
    },
    querySelector(sel: string) {
      return sel === "main" ? currentMain : null;
    },
    importNode(node: FakeMain) {
      return { ...node };
    },
    addEventListener(type: string, fn: (ev: { target: FakeForm; preventDefault: () => void }) => void) {
      const list = listeners.get(type) ?? [];
      list.push(fn);
      listeners.set(type, list);
    },
  };

  class FakeDOMParser {
    parseFromString(htmlText: string) {
      const titleMatch = /<title>([\s\S]*?)<\/title>/i.exec(htmlText);
      const mainMatch = /<main\b[^>]*>([\s\S]*?)<\/main>/i.exec(htmlText);
      let cleanedMain = mainMatch ? mainMatch[1] : "";
      const scriptNodes = (cleanedMain.match(/<script\b[\s\S]*?<\/script>/gi) ?? []).map((snippet) => ({
        parentNode: {
          removeChild() {
            cleanedMain = cleanedMain.replace(snippet, "");
          },
        },
      }));
      const parsedMain: FakeMain | null = mainMatch
        ? {
            get html() {
              return cleanedMain;
            },
            parentNode: null,
            querySelectorAll(sel: string) {
              return sel === "script" ? scriptNodes : [];
            },
            cloneNode() {
              return {
                html: cleanedMain,
                parentNode: null,
                querySelectorAll: () => [],
                cloneNode() {
                  return this;
                },
              };
            },
          }
        : null;
      return {
        title: titleMatch ? titleMatch[1] : "",
        querySelector(sel: string) {
          return sel === "main" ? parsedMain : null;
        },
      };
    }
  }

  const location = {
    origin: "http://127.0.0.1:3100",
    assign(target: string) {
      assignedTo = target;
    },
  };

  const fetchFn = (
    url: string,
    init: { method?: string; headers?: Record<string, string>; body?: string; credentials?: string },
  ) => {
    calls.push({ url, init });
    const reply = responder(url, init);
    if (reply.rejectNetwork) {
      return Promise.reject(new Error("network down"));
    }
    return Promise.resolve({
      ok: reply.status >= 200 && reply.status < 300,
      status: reply.status,
      redirected: Boolean(reply.redirected),
      url: reply.url ?? "",
      headers: {
        get: (name: string) => (name.toLowerCase() === "content-type" ? reply.contentType : null),
      },
      text: () => Promise.resolve(reply.body),
    });
  };

  if (runScript) {
    const runner = new Function("document", "location", "fetch", "DOMParser", "FormData", DEVICES_JS);
    runner(document, location, fetchFn, FakeDOMParser, undefined);
  }

  return {
    calls,
    document,
    messageBox,
    getMainHtml: () => currentMain.html,
    getAssignedTo: () => assignedTo,
    submitForm(form: FakeForm) {
      let prevented = false;
      for (const fn of listeners.get("submit") ?? []) {
        fn({
          target: form,
          preventDefault() {
            prevented = true;
          },
        });
      }
      return prevented;
    },
  };
}

describe("Devices page external script (X9)", () => {
  it("keeps DOM replacement free of innerHTML/outerHTML/document.write and requires /devices.js to intercept forms", () => {
    expect(DEVICES_JS).not.toContain("innerHTML");
    expect(DEVICES_JS).not.toContain("outerHTML");
    expect(DEVICES_JS).not.toContain("document.write");

    // Without /devices.js loaded, native form submit is not intercepted for same-origin fetch.
    const unscripted = bootDevicesPage(() => ({ status: 200, contentType: "text/html", body: "" }), false);
    const prevented = unscripted.submitForm(makeForm("/devices/pair"));
    expect(prevented).toBe(false);
    expect(unscripted.calls).toHaveLength(0);
  });

  it("submits all 4 /devices forms via same-origin POST fetch, preserving inline QR codes and following PRG redirects", async () => {
    const env = bootDevicesPage((url) => {
      if (url === "/devices/pair") {
        return {
          status: 200,
          contentType: "text/html; charset=utf-8",
          body: '<!doctype html><html><head><title>Devices</title></head><body><main class="node-page"><h1>Devices</h1><p class="code">1234 5678</p><div class="qr"><svg></svg></div><script>evil()</script></main></body></html>',
        };
      }
      if (url === "/devices/phone") {
        return {
          status: 200,
          contentType: "text/html; charset=utf-8",
          body: '<!doctype html><html><head><title>Devices</title></head><body><main class="node-page"><h1>Devices</h1><p class="link">Setup key: <code>KEY-1234</code></p><div class="qr"><svg></svg></div></main></body></html>',
        };
      }
      return {
        status: 200,
        contentType: "text/html; charset=utf-8",
        body: "",
        redirected: true,
        url: "http://127.0.0.1:3100/devices",
      };
    });

    // 1. Show a pairing code (/devices/pair): replaces <main> in place without reloading away the one-time code.
    const pairForm = makeForm("/devices/pair");
    expect(env.submitForm(pairForm)).toBe(true);
    await flushMicrotasks();
    expect(env.calls[0]).toMatchObject({
      url: "/devices/pair",
      init: {
        method: "POST",
        credentials: "same-origin",
        body: "",
        headers: {
          "Content-Type": "application/x-www-form-urlencoded",
          Accept: "text/html",
        },
      },
    });
    expect(env.getAssignedTo()).toBe("");
    expect(env.getMainHtml()).toContain("1234 5678");
    expect(env.getMainHtml()).not.toContain("evil()");

    // 2. Show the phone's QR code (/devices/phone): delegated listener still works after <main> replacement.
    const phoneForm = makeForm("/devices/phone");
    expect(env.submitForm(phoneForm)).toBe(true);
    await flushMicrotasks();
    expect(env.calls[1].url).toBe("/devices/phone");
    expect(env.getAssignedTo()).toBe("");
    expect(env.getMainHtml()).toContain("KEY-1234");

    // 3. Scope change (/devices/scope): serializes hidden device + scope fields and follows 303 redirect.
    const scopeForm = makeForm("/devices/scope", [
      { name: "device", value: "ab12cd34" },
      { name: "scope", value: "watch" },
    ]);
    expect(env.submitForm(scopeForm)).toBe(true);
    await flushMicrotasks();
    expect(env.calls[2].url).toBe("/devices/scope");
    expect(env.calls[2].init.body).toBe("device=ab12cd34&scope=watch");
    expect(env.getAssignedTo()).toBe("/devices");

    // 4. Revoke (/devices/revoke): serializes hidden device field and follows 303 redirect.
    const revokeForm = makeForm("/devices/revoke", [{ name: "device", value: "ab12cd34" }]);
    expect(env.submitForm(revokeForm)).toBe(true);
    await flushMicrotasks();
    expect(env.calls[3].url).toBe("/devices/revoke");
    expect(env.calls[3].init.body).toBe("device=ab12cd34");
    expect(env.getAssignedTo()).toBe("/devices");
  });

  it("surfaces plain-text refusals and network errors in #devices-message and re-enables the button", async () => {
    const refusalEnv = bootDevicesPage(() => ({
      status: 403,
      contentType: "text/plain; charset=utf-8",
      body: "Requests from other sites are refused.\n",
    }));
    const form = makeForm("/devices/revoke", [{ name: "device", value: "ab12cd34" }]);
    expect(refusalEnv.submitForm(form)).toBe(true);
    expect(form.button.disabled).toBe(true);
    await flushMicrotasks();
    expect(refusalEnv.messageBox.hidden).toBe(false);
    expect(refusalEnv.messageBox.textContent).toBe("Requests from other sites are refused.");
    expect(form.button.disabled).toBe(false);

    const offlineEnv = bootDevicesPage(() => ({
      status: 0,
      contentType: "",
      body: "",
      rejectNetwork: true,
    }));
    const pairForm = makeForm("/devices/pair");
    expect(offlineEnv.submitForm(pairForm)).toBe(true);
    await flushMicrotasks();
    expect(offlineEnv.messageBox.hidden).toBe(false);
    expect(offlineEnv.messageBox.textContent).toContain("Could not reach Ragon");
    expect(pairForm.button.disabled).toBe(false);
  });
});
