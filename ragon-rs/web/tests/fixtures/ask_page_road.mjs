#!/usr/bin/env node
// Admin's page asks, reviews, confirms and runs on a live `ragon web` (../browser_e2e.rs, tracker #3759).
//
// The page is the production build of desktop/ui from this checkout with one switch turned on in the build,
// `ASK_ACTIONS_IN_APP` (it ships off). The live server serves the document, with its own headers and bridge;
// only the page's bundle is replaced. Every request of the page goes to that server: nothing under /api or
// /ragon is answered here. What ran is judged by the accounts service and the audit, through the probes.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { extname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const T = 30_000;
const reader = createInterface({ input: process.stdin });
const lines = reader[Symbol.asyncIterator]();
const next = async () => JSON.parse((await lines.next()).value);
const emit = value => process.stdout.write(JSON.stringify(value) + "\n");
const probe = async (name, fields = {}) => {
  emit({ probe: name, ...fields });
  return (await next()).value;
};

const cfg = await next();
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");

/** The page's bundle with acting on, in the run's own folder; returns that folder. */
async function buildActingPage() {
  const root = join(cfg.root, "desktop/ui");
  const { build } = await import(pathToFileURL(join(root, "node_modules/vite/dist/node/index.js")).href);
  const outDir = join(cfg.scratch, "dist");
  let switched = 0;
  await build({
    root,
    cacheDir: join(cfg.scratch, "cache"),
    logLevel: "error",
    build: { outDir, emptyOutDir: true },
    plugins: [{
      name: "ask-actions-on",
      enforce: "pre",
      transform(code, id) {
        if (!id.endsWith("/src/admin/askSwitch.ts")) return null;
        const on = code.replace(/(ASK_ACTIONS_IN_APP: boolean = )false;/, "$1true;");
        assert.notEqual(on, code, "the shipped switch is off, and the build turns it on");
        switched += 1;
        return on;
      },
    }],
  });
  assert.equal(switched, 1);
  return outDir;
}

const dist = await buildActingPage();
const BRIDGE = '<script src="/bridge.js"></script>';
const TYPES = { ".js": "text/javascript", ".css": "text/css", ".png": "image/png", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".wasm": "application/wasm" };
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE || undefined });

try {
  const context = await browser.newContext({ baseURL: cfg.url, viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  page.setDefaultTimeout(T);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));

  await page.goto("/");
  await page.fill("#username", cfg.admin.name);
  await page.fill("#password", cfg.admin.password);
  await Promise.all([
    page.waitForResponse(reply => reply.url().endsWith("/api/admin/v1/access/session") && reply.status() === 200),
    page.click("#do-signin"),
  ]);
  await page.waitForFunction(() => !document.getElementById("signin-form"));

  await page.route(url => url.pathname === "/", async route => {
    const response = await route.fetch();
    assert.ok((await response.text()).includes(BRIDGE), "the server serves the page to this browser");
    const body = readFileSync(join(dist, "index.html"), "utf8").replace("<head>", `<head>\n    ${BRIDGE}`);
    await route.fulfill({ response, body });
  });
  await page.route(url => url.pathname.startsWith("/assets/"), route => {
    const file = join(dist, new URL(route.request().url()).pathname);
    return route.fulfill({ contentType: TYPES[extname(file)] ?? "application/octet-stream", body: readFileSync(file) });
  });
  // The page's Ask messages and every change it sends, in order.
  const sends = [];
  page.on("request", request => {
    const { pathname } = new URL(request.url());
    if (request.method() !== "POST" || !pathname.startsWith("/api/admin/v1/")) return;
    const path = pathname.slice("/api/admin/v1/".length);
    if (/^assistant\/|^session\/step-ups$|\/accounts:/.test(path)) sends.push(path);
  });

  const refusals = [];
  page.on("response", async reply => {
    if (reply.request().method() === "POST" && reply.status() >= 400) refusals.push(`${reply.status()} ${await reply.text().catch(() => "")}`);
  });

  await page.goto("/?admin=accounts");
  await page.getByTestId("ask-open").click();

  // One question to its open confirmation: nothing has run when it returns.
  const reviewed = async question => {
    const ran = await probe("ran");
    const turns = await page.getByTestId("ask-turn").count();
    await page.getByTestId("ask-input").fill(question.question);
    await page.getByTestId("ask-send").click();
    const turn = page.getByTestId("ask-turn").nth(turns);
    const card = turn.getByTestId("ask-review");
    await card.waitFor().catch(async () => assert.fail(`no review for "${question.question}": ${await page.getByTestId("ask-panel").innerText()}`));
    assert.equal(await card.getAttribute("data-action"), question.action);
    assert.deepEqual(JSON.parse(await card.getAttribute("data-inputs")), question.inputs);
    await card.getByTestId("ask-review-open").click();
    const typed = page.getByTestId("ask-confirm-typed");
    await typed.waitFor();
    assert.equal(await page.getByTestId("ask-confirm").isDisabled(), true, "nothing typed, nothing to confirm");
    assert.equal(await probe("ran"), ran, "a question and its review run nothing");
    return { turn, typed };
  };
  const result = async turn => {
    const shown = turn.getByTestId("ask-result");
    await shown.waitFor();
    assert.equal(await shown.getAttribute("data-failed"), null, `the change failed: ${await shown.innerText()} ${refusals.join(" ")}`);
  };

  const [invite, remove] = cfg.cases;
  {
    const { turn, typed } = await reviewed(invite);
    assert.equal(await typed.getAttribute("data-phrase"), "box");
    assert.equal(await page.getByTestId("ask-step-up").count(), 0);
    await typed.fill("box");
    await page.getByTestId("ask-confirm").click();
    await result(turn);
    const once = page.locator("dialog.admin-dialog output");
    await once.first().waitFor();
    const code = (await once.allInnerTexts()).map(text => text.trim()).find(text => text && !/[/\s]/.test(text));
    assert.ok(code, "the page shows the invitation once");
    assert.equal(await probe("redeem", { code }), true, "the invitation makes an account");
    await page.locator("dialog.admin-dialog button").last().click();
    await once.first().waitFor({ state: "detached" });
    assert.ok(!(await page.getByTestId("ask-panel").innerText()).includes(code), "and keeps none of it in the conversation");
  }
  {
    const { turn, typed } = await reviewed(remove);
    assert.equal(await typed.getAttribute("data-phrase"), remove.inputs.name);
    await typed.fill(remove.inputs.name);
    assert.equal(await page.getByTestId("ask-confirm").isDisabled(), true, "the password is asked again");
    await page.getByTestId("ask-step-up").fill(cfg.admin.password);
    assert.equal(await probe("member"), true, "nothing is removed before the confirmation");
    await page.getByTestId("ask-confirm").click();
    await result(turn);
    assert.equal(await probe("member"), false, "the account is removed");
  }
  assert.deepEqual(errors, []);
  emit({ sends });
} finally {
  await browser.close();
  reader.close();
  process.stdin.pause();
}
