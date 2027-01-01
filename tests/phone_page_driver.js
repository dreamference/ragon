// The browser of tests/test_phone_page_browser.py: a real Chromium that does one step per line of stdin
// and answers each with one line of stdout ({"ok": value} or {"error": text, "page": text}).
// Env: BASE, and for the public front FRONT_RULES (Chromium's host map) and FRONT_KEY (the certificate's key).
const fs = require("fs");
const os = require("os");
const path = require("path");
const { chromium } = require("playwright");
const env = process.env;

// Longer than every limit of Playwright's own (30 s): it ends what those do not cover (tracker #2903).
const STEP_MS = Number(env.PHONE_STEP_MS || 90000);

// `work`, or an error when it is not done in time.
async function within(ms, what, work) {
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`not done within ${ms} ms in ${what}`)), ms);
  });
  try {
    return await Promise.race([work, late]);
  } finally {
    clearTimeout(timer);
  }
}

const tabs = new Map();
const sockets = new WeakMap();
let context;

function failedTurn(payload) {
  const frame = JSON.parse(String(payload));
  const message = frame.event?.payload;
  const turn = message?.params?.turn;
  return message?.method === "turn/completed" && turn?.status === "failed" ? turn.error : null;
}

const steps = {
  // `deaf`: this tab never hears that a request was settled, as a phone that lost those messages.
  async open({ tab, deaf, pushFixture }) {
    const page = await context.newPage();
    page.setDefaultTimeout(30000);
    page.on("websocket", (socket) => {
      if (new URL(socket.url()).pathname === "/ws") sockets.set(page, socket);
    });
    if (deaf) {
      await page.routeWebSocket(/\/ws$/, (socket) => {
        const node = socket.connectToServer();
        node.onMessage((text) => {
          if (!String(text).includes("serverRequest/resolved")) socket.send(text);
        });
      });
    }
    if (pushFixture) {
      await context.grantPermissions(["notifications"], { origin: new URL(env.BASE).origin });
      await page.addInitScript(({ fixture, receiverKey }) => {
        // Keep Chromium's worker and permissions. Replace only the delivery provider.
        const entry = "fixture.pushSubscription";
        const subscription = (key) => ({
          options: { applicationServerKey: Uint8Array.from(key).buffer },
          unsubscribe: async () => { sessionStorage.removeItem(entry); return true; },
          toJSON: () => ({
            endpoint: "https://fcm.googleapis.com/fcm/send/phone-page-fixture",
            keys: {
              // Public fixture key from RFC 8291, Appendix A.
              p256dh: receiverKey ?? "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
              auth: "BTBZMqHH6r4Tts7J_aSIgg",
            },
          }),
        });
        PushManager.prototype.getSubscription = async () => {
          const key = sessionStorage.getItem(entry);
          return key && subscription(JSON.parse(key));
        };
        PushManager.prototype.subscribe = async ({ applicationServerKey }) => {
          if (fixture === "offline") {
            throw new DOMException("fixture push provider is unavailable", "AbortError");
          }
          if (sessionStorage.getItem(entry + ".requireExisting")) {
            throw new DOMException("the remembered subscription should be reused", "AbortError");
          }
          const key = Array.from(applicationServerKey);
          sessionStorage.setItem(entry, JSON.stringify(key));
          return subscription(key);
        };
      }, { fixture: pushFixture, receiverKey: env.PHONE_PUSH_RECEIVER_KEY });
    }
    tabs.set(tab, page);
  },
  async go({ page, to }) {
    const answer = await page.goto(new URL(to, env.BASE).href);
    return answer && answer.status();
  },
  async signIn({ page, user, password }) {
    await page.fill("#username", user);
    await page.fill("#password", password);
    const landed = page.waitForNavigation();
    await page.press("#password", "Enter");
    return (await landed).status();
  },
  async replacePassword({ page, user, temporary, password }) {
    await page.fill("#username", user);
    await page.fill("#password", temporary);
    await page.press("#password", "Enter");
    await page.fill("#new-password", password);
    const [opened] = await Promise.all([page.waitForNavigation(), page.press("#new-password", "Enter")]);
    return opened?.status();
  },
  async refuseTurn({ page, text }) {
    const socket = sockets.get(page);
    const [frame] = await Promise.all([
      socket.waitForEvent("framereceived", { predicate: ({ payload }) => Boolean(failedTurn(payload)), timeout: 30000 }),
      page.fill("#say", text).then(() => page.click("#send")),
    ]);
    return failedTurn(frame.payload).message;
  },
  async hasText({ page, at, text }) {
    try {
      await page.locator(at, { hasText: text }).waitFor({ timeout: 2000 });
      return true;
    } catch (error) {
      if (error.name !== "TimeoutError") throw error;
      return false;
    }
  },
  async fill({ page, at, text }) {
    await page.fill(at, text);
  },
  async click({ page, at, text }) {
    await page.locator(at, text ? { hasText: text } : {}).first().click();
  },
  // Waits until `at` holds `text`, and returns all it holds.
  async see({ page, at, text }) {
    const found = page.locator(at, { hasText: text }).first();
    await found.waitFor();
    return found.innerText();
  },
  async gone({ page, at, text }) {
    await page.locator(at, { hasText: text }).first().waitFor({ state: "detached" });
  },
  async count({ page, at }) {
    return page.locator(at).count();
  },
  async text({ page, at }) {
    return page.locator(at).innerText();
  },
  // The status of a request the signed-in page makes itself.
  async ask({ page, method, to }) {
    return page.evaluate(async ([method, to]) => (await fetch(to, { method })).status, [method, to]);
  },
  // Asks for the sessions again and waits for the new list: what the tab sent the node before has been
  // read by then, and what the node sent the tab before has arrived.
  async refreshed({ page }) {
    const old = await page.waitForSelector("#sessions button");
    await page.click("#refresh");
    await page.waitForFunction((button) => !button.isConnected, old);
    await page.waitForSelector("#sessions button");
  },
  // What the page's own answer to `click` was.
  async post({ page, at, to, method = "POST" }) {
    const [answer] = await Promise.all([
      page.waitForResponse((r) => r.url().endsWith(to) && r.request().method() === method),
      page.click(at),
    ]);
    return answer.status();
  },
  async reopenWithSubscription({ page }) {
    await page.evaluate(() => sessionStorage.setItem("fixture.pushSubscription.requireExisting", "1"));
    const [registered, loaded] = await Promise.all([
      page.waitForResponse((response) =>
        response.url().endsWith("/api/phone/push") && response.request().method() === "POST"),
      page.reload(),
    ]);
    if (loaded?.status() !== 200) throw new Error("the phone page did not reload");
    return registered.status();
  },
  async tapNotification({ page }) {
    await page.evaluate(() => {
      navigator.serviceWorker.dispatchEvent(new MessageEvent("message", {
        data: { type: "ragon-open", host: null, thread: "fixture" },
      }));
    });
  },
  async worker({ page }) {
    return page.evaluate(async () => {
      const registration = await navigator.serviceWorker.getRegistration("/phone");
      return registration?.active && {
        scope: new URL(registration.scope).pathname,
        script: new URL(registration.active.scriptURL).pathname,
      };
    });
  },
  async close({ tab, page }) {
    await page.close();
    tabs.delete(tab);
  },
};

(async () => {
  const profile = fs.mkdtempSync(path.join(os.tmpdir(), "phone-page-"));
  const front = env.FRONT_RULES
    ? [`--host-resolver-rules=${env.FRONT_RULES}`, `--ignore-certificate-errors-spki-list=${env.FRONT_KEY}`]
    : [];
  // Notification tests need full Chromium to honor a real permission grant.
  context = await chromium.launchPersistentContext(profile, {
    channel: env.CHROMIUM_CHANNEL || undefined,
    args: front,
    viewport: { width: 390, height: 844 },
  });
  const lines = require("readline").createInterface({ input: process.stdin });
  for await (const line of lines) {
    const step = JSON.parse(line);
    const page = tabs.get(step.tab);
    let answer;
    try {
      answer = { ok: (await within(STEP_MS, `the tab ${step.tab}`, steps[step.do]({ ...step, page }))) ?? null };
    } catch (error) {
      const text = page && !page.isClosed() ? page.evaluate(() => document.body.innerText) : "";
      const shown = await within(Math.min(STEP_MS, 5000), "the page's text", text).catch(() => "");
      answer = { error: `${step.do}: ${String(error.message).slice(0, 500)}`, page: shown.slice(0, 900) };
    }
    console.log(JSON.stringify(answer));
  }
  await context.close();
  fs.rmSync(profile, { recursive: true, force: true });
})();
