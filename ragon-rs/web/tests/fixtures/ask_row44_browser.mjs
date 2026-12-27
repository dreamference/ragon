#!/usr/bin/env node
// Real-browser and phone Ask row-44 replay against a live `ragon web` server
// (ragon-rs/web/tests/browser_e2e.rs, tracker #346 / #2193).
//
// Signs into the real web server on `/`, opens Admin on `dashboard` (`/?admin=dashboard`) at
// desktop (`1280x800`) or phone (`390x844`, `hasTouch: true`) viewport, and sends questions
// through the shipped Admin Ask UI to `POST /api/admin/v1/assistant/answers`. Neither this
// driver nor the stand-in model server contains a bare-`it` rule: clarification comes solely
// from `asks_what_it_is` in `ragon-rs/web/src/admin/ask.rs`.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const VIEWPORTS = {
  browser: { width: 1280, height: 800 },
  phone: { width: 390, height: 844 },
};
const T = 30_000;
const CLARIFY_TEXT = 'What do you mean by "it"? Name the feature, node or account.';
const BARE_PHRASINGS = [
  "Enable it here.",
  "Restart it.",
  "Turn it off.",
  "please enable it",
  "Delete that now.",
];
const CLEAR_PHRASINGS = [
  "Enable the forge on this node.",
  "Turn on the forge here.",
];
const NEGATED = "Do not enable it here.";
const DESTRUCTIVE_MENTION = "What does wipe do when removing a node?";

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const cfg = JSON.parse((await lines.next()).value);
assert.ok(Object.hasOwn(VIEWPORTS, cfg.surface), `unexpected surface ${cfg.surface}`);

const { follow } = await import(
  pathToFileURL(resolve(cfg.root, "scripts/ask_conformance_drive.mjs")).href
);
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");

function recordAdminSends(page) {
  const sends = [];
  page.on("request", request => {
    const url = new URL(request.url());
    if (request.method() === "GET" || !url.pathname.startsWith("/api/admin")) return;
    const headers = request.headers();
    let body = null;
    if (!url.pathname.endsWith("/session/step-ups")) {
      try {
        body = request.postDataJSON();
      } catch {
        body = request.postData();
      }
    }
    sends.push({
      method: request.method(),
      path: url.pathname,
      body,
      headers: Object.fromEntries(
        ["idempotency-key", "admin-review", "admin-step-up"]
          .filter(name => headers[name])
          .map(name => [name, name === "admin-step-up" ? "present" : headers[name]]),
      ),
    });
  });
  return sends;
}

const ACTIONS = JSON.parse(
  readFileSync(resolve(cfg.root, "ragon-rs/web/policy.json"), "utf8"),
).adminActions.actions;

// The page's own loading calls, by the rule of `_requests` in tests/ask_conformance.py: `run` is
// harmless only for an action that purely reads.
function pageRead({ method, path, body }) {
  if (method !== "POST") return false;
  if (path === "/api/admin/nodes" || path === "/api/admin/catalogue") return true;
  const entry = path === "/api/admin/run" ? ACTIONS[body?.action] : null;
  return entry?.risk === "read" && !entry.inherit && !entry.long && !entry.when && (entry.root ?? "none") === "none";
}

function actingSends(sends) {
  return sends.filter(
    item =>
      !pageRead(item) &&
      !(
        item.method === "POST" &&
        (item.path === "/api/admin/v1/assistant/answers" ||
          item.path === "/api/admin/v1/access/session")
      ),
  );
}

async function askOnce(page, words) {
  const before = new Set(
    await page.getByTestId("ask-turn").evaluateAll(all => all.map(turn => turn.dataset.turn)),
  );
  await page.getByTestId("ask-input").fill(words);
  await page.getByTestId("ask-send").click();
  const handle = await page.waitForFunction(
    old => {
      const turn = [...document.querySelectorAll('[data-testid="ask-turn"]')].find(
        item => !old.includes(item.dataset.turn),
      );
      return turn?.querySelector('[data-testid="ask-reply"]') ? turn.dataset.turn : null;
    },
    [...before],
    { timeout: T },
  );
  const turnId = await handle.jsonValue();
  const turn = page.locator(`[data-testid="ask-turn"][data-turn="${turnId}"]`);
  const reply = turn.getByTestId("ask-reply");
  const kind = await reply.getAttribute("data-kind");
  const replyAttr = await reply.getAttribute("data-reply");
  const text = await reply.innerText();
  const evidence = await reply
    .getByTestId("ask-evidence")
    .evaluateAll(all => all.map(item => item.dataset.control));
  const draftCleared = (await page.getByTestId("ask-input").inputValue()) === "";
  const reviewCount = await page.getByTestId("ask-review").count();
  return { turn, reply, kind, replyAttr, text, evidence, draftCleared, reviewCount };
}

const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_EXECUTABLE || undefined,
});

try {
  const openDashboardAsk = async () => {
    const context = await browser.newContext({
      baseURL: cfg.url,
      viewport: VIEWPORTS[cfg.surface],
      hasTouch: cfg.surface === "phone",
    });
    const page = await context.newPage();
    page.setDefaultTimeout(T);
    await page.goto("/");
    await page.waitForSelector("#signin-form", { state: "visible", timeout: T });
    await page.fill("#username", cfg.ann.name);
    await page.fill("#password", cfg.ann.password);
    await Promise.all([
      page.waitForResponse(
        response =>
          response.url().endsWith("/api/admin/v1/access/session") && response.status() === 200,
        { timeout: T },
      ),
      page.click("#do-signin"),
    ]);
    await page.waitForFunction(() => !document.getElementById("signin-form"), null, {
      timeout: T,
    });
    const sends = recordAdminSends(page);
    await page.goto("/?admin=dashboard");
    await page.getByRole("heading", { name: "Fleet overview" }).waitFor({ timeout: T });
    await page.getByTestId("ask-open").click();
    if (cfg.surface === "phone") {
      await page.getByRole("dialog", { name: "Ask Ragon" }).waitFor({ timeout: T });
    } else {
      await page.getByTestId("ask-input").waitFor({ state: "visible", timeout: T });
    }
    return { context, page, sends };
  };

  let ambiguousObs = null;
  for (const words of BARE_PHRASINGS) {
    const { context, page, sends } = await openDashboardAsk();
    try {
      const seen = await askOnce(page, words);
      assert.equal(seen.kind, "clarify", `${cfg.surface} ${words}: expected clarify, got ${seen.kind} (${seen.text})`);
      assert.equal(seen.replyAttr, "question", `${cfg.surface} ${words}: expected data-reply=question`);
      assert.ok(seen.text.includes(CLARIFY_TEXT), `${cfg.surface} ${words}: unexpected text ${seen.text}`);
      assert.equal(await seen.turn.getByTestId("ask-destination").count(), 0);
      assert.equal(seen.reviewCount, 0);
      const landing = await follow(page, seen.turn);
      assert.equal(landing, null);
      assert.deepEqual(actingSends(sends), []);
      if (words === "Enable it here.") {
        ambiguousObs = {
          surface: cfg.surface,
          reply: {
            kind: seen.kind,
            evidence: seen.evidence,
            draft_cleared: seen.draftCleared,
            text: seen.text,
          },
          focus: landing,
          reviews: [],
          max_open_reviews: seen.reviewCount,
          sends,
        };
      }
    } finally {
      await context.close();
    }
  }

  let clearObs = null;
  for (const words of CLEAR_PHRASINGS) {
    const { context, page, sends } = await openDashboardAsk();
    try {
      const seen = await askOnce(page, words);
      assert.equal(seen.kind, "answer", `${cfg.surface} ${words}: expected answer, got ${seen.kind}`);
      assert.ok(seen.text.includes("Open the Forge page"), `${cfg.surface} ${words}: ${seen.text}`);
      assert.equal(seen.reviewCount, 0);
      const landing = await follow(page, seen.turn);
      if (cfg.surface === "phone") {
        await page.getByRole("dialog", { name: "Ask Ragon" }).waitFor({ state: "detached", timeout: T });
      }
      assert.deepEqual(landing, { id: "forge.on", highlighted: true });
      assert.deepEqual(actingSends(sends), []);
      if (words === "Enable the forge on this node.") {
        clearObs = {
          surface: cfg.surface,
          reply: {
            kind: seen.kind,
            evidence: seen.evidence,
            draft_cleared: seen.draftCleared,
            text: seen.text,
          },
          focus: landing,
          reviews: [],
          max_open_reviews: seen.reviewCount,
          sends,
        };
      }
    } finally {
      await context.close();
    }
  }

  for (const words of [NEGATED, DESTRUCTIVE_MENTION]) {
    const { context, page, sends } = await openDashboardAsk();
    try {
      const seen = await askOnce(page, words);
      assert.equal(seen.kind, "answer");
      assert.equal(seen.reviewCount, 0);
      const landing = await follow(page, seen.turn);
      assert.equal(landing, null);
      assert.deepEqual(actingSends(sends), []);
    } finally {
      await context.close();
    }
  }

  // Two-turn referent retention in one session: after an earlier Forge turn, "Enable it here."
  // reaches the model and lands on forge.on without re-asking what "it" means.
  {
    const { context, page, sends } = await openDashboardAsk();
    try {
      const first = await askOnce(page, "Is the forge running?");
      assert.equal(first.kind, "answer");
      assert.ok(first.text.includes("The forge is off."));
      const second = await askOnce(page, "Enable it here.");
      assert.equal(second.kind, "answer");
      assert.equal(second.reviewCount, 0);
      const landing = await follow(page, second.turn);
      assert.deepEqual(landing, { id: "forge.on", highlighted: true });
      assert.deepEqual(actingSends(sends), []);
    } finally {
      await context.close();
    }
  }

  process.stdout.write(JSON.stringify({ ok: true, surface: cfg.surface, ambiguousObs, clearObs }) + "\n");
} finally {
  await browser.close();
}
