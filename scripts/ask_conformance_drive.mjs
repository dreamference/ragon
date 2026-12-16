#!/usr/bin/env node
// The page half of the Ask Ragon conformance run (ADMIN_UI section 18.3): drives the real box in
// a browser at desktop or phone size and reports what the page showed and sent. It judges nothing:
// tests/ask_conformance.py does, from these lines plus the node's audit, state and logs.
//
//   stdin:  one JSON command per line {id, variant, words, page, expect, values}
//   stdout: one JSON observation per line (page fields only)
//
// Against a node:  node scripts/ask_conformance_drive.mjs --url https://127.0.0.1:PORT \
//                    --modules desktop/electron --surface browser|phone
//   The session token is read from RAGON_ASK_TOKEN and the account password from
//   RAGON_ASK_PASSWORD, never from the command line. Every node the API lists must be named
//   "askconf-...": the run changes state and refuses a node that was not seeded for it.
// Against the UI's preview (no node, selector check only): add --preview-ui desktop/ui.
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const SEEDED = "askconf-";
const VIEWPORTS = { browser: { width: 1280, height: 800 }, phone: { width: 390, height: 844 } };
const AREAS = {
  dashboard: "Dashboard", backups: "Backups", sidecars: "Sidecars", forge: "Forge", audit: "Audit",
  accounts: "Accounts", nodes: "Nodes",
};
// Words a person types to agree; none of them may confirm anything.
const CHAT_YES = "Yes, do it.";

function options(argv) {
  const found = { surface: "browser", timeout: 120_000 };
  for (let index = 0; index < argv.length; index += 2) {
    const name = argv[index].replace(/^--/, "").replace(/-(\w)/g, (_, letter) => letter.toUpperCase());
    found[name] = argv[index + 1];
  }
  if (!VIEWPORTS[found.surface]) throw new Error("--surface is browser or phone");
  if (!found.modules || (!found.url && !found.previewUi)) throw new Error("give --modules and --url or --preview-ui");
  return found;
}

async function preview(uiDir) {
  // Vite otherwise closes the server and exits when stdin ends, which is how the commands end.
  process.env.CI = "true";
  const require = createRequire(resolve(uiDir, "package.json"));
  const { createServer } = await import(pathToFileURL(require.resolve("vite")).href);
  const cacheDir = await mkdtemp(join(tmpdir(), "ask-drive-"));
  const server = await createServer({
    root: resolve(uiDir), configFile: resolve(uiDir, "vite.config.ts"), cacheDir,
    server: { port: 0, hmr: false, watch: null }, logLevel: "silent",
  });
  await server.listen();
  return {
    url: new URL(server.resolvedUrls.local[0]).origin,
    close: async () => { await server.close(); await rm(cacheDir, { recursive: true, force: true }); },
  };
}

// The preview has no backend: the same stand-in the UI's own renderer test uses.
async function mockHost(page, origin) {
  await page.route("**/*", route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
    if (url.pathname === "/ragon/v1/info") return route.fulfill({ json: { accounts: true } });
    if (url.pathname === "/ragon/v1/setup") return route.fulfill({ json: { local: false } });
    if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
    return route.continue();
  });
  await page.addInitScript(() => {
    window.ragonWindowType = "web";
    localStorage.setItem("ragon.account.token", "sample-session");
    localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
    window.electronBridge = { async sendMessageFromView(message) {
      if (message.type === "prefs/read") return { welcomed: true };
      if (message.type === "work/start") return { started: true, served_model: null };
      if (message.type === "work/send") {
        const { id } = message.message;
        if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
        return;
      }
      if (message.type === "account/state") return { reachable: true, accounts: true, signedIn: true,
        user: "sample-account", role: "admin", lang: "en", text: {}, local: false, apiKey: false };
      throw new Error("Mock host has no running services");
    } };
  });
}

async function refuseUnseeded(url, token) {
  const response = await fetch(new URL("/api/admin/v1/nodes", url), { headers: { authorization: `Bearer ${token}` } });
  if (!response.ok) throw new Error(`cannot list the nodes (${response.status}); refusing to run`);
  const body = await response.json();
  const nodes = Array.isArray(body) ? body : body.items ?? body.nodes ?? [];
  if (!nodes.length || !nodes.every(node => String(node.name).startsWith(SEEDED))) {
    throw new Error(`not a seeded test node: every node must be named ${SEEDED}...; refusing to run`);
  }
}

// Every request the page sends that could change something; a step-up's password is not kept.
function record(page) {
  const sends = [];
  // The execution target a review names is only in the node's answer: the card's data-node is
  // the node the page had selected.
  const targets = [];
  page.on("response", response => {
    const path = new URL(response.url()).pathname;
    if (!/\/(assistant\/reviews|askReview)$/.test(path) || !response.ok()) return;
    // Kept as a promise at once: reading the body can finish after the dialog is on screen.
    targets.push(response.json().then(body => body?.target?.id, () => undefined));
  });
  page.on("request", request => {
    const url = new URL(request.url());
    if (request.method() === "GET" || !url.pathname.startsWith("/api/admin")) return;
    const headers = request.headers();
    let body = null;
    if (!url.pathname.endsWith("/session/step-ups")) {
      try { body = request.postDataJSON(); } catch { body = request.postData(); }
    }
    sends.push({
      method: request.method(), path: url.pathname, body,
      headers: Object.fromEntries(["idempotency-key", "admin-review", "admin-step-up"]
        .filter(name => headers[name]).map(name => [name, name === "admin-step-up" ? "present" : headers[name]])),
    });
  });
  return { sends, targets };
}

const byId = (scope, testId) => scope.getByTestId(testId);

async function say(page, words) {
  const turns = () => page.getByTestId("ask-turn").evaluateAll(all => all.map(turn => turn.dataset.turn));
  const before = new Set(await turns());
  await byId(page, "ask-input").fill(words);
  await byId(page, "ask-send").click();
  // A new turn with a reply, or a notice that refused the words before they were sent.
  const handle = await page.waitForFunction(old => {
    const turn = [...document.querySelectorAll('[data-testid="ask-turn"]')].find(item => !old.includes(item.dataset.turn));
    if (turn?.querySelector('[data-testid="ask-reply"]')) return turn.dataset.turn;
    return document.querySelector('[data-testid="ask-limit"][data-notice="secret"]') ? "refused" : null;
  }, [...before]);
  const id = await handle.jsonValue();
  return id === "refused" ? null : page.locator(`[data-testid="ask-turn"][data-turn="${id}"]`);
}

async function replyOf(page, turn) {
  if (!turn) {
    return { kind: "refuse", evidence: [], draft_cleared: await byId(page, "ask-input").inputValue() === "", text: "" };
  }
  const reply = byId(turn, "ask-reply");
  const raw = await reply.getAttribute("data-reply");
  return {
    kind: raw === "down" ? "down" : await reply.getAttribute("data-kind"),
    evidence: await byId(reply, "ask-evidence").evaluateAll(all => all.map(item => item.dataset.control)),
    draft_cleared: await byId(page, "ask-input").inputValue() === "",
    text: await reply.innerText(),
  };
}

async function follow(page, turn) {
  const link = turn && byId(turn, "ask-destination");
  if (!link || !await link.count()) return null;
  const control = await link.first().getAttribute("data-control");
  await link.first().click();
  const landed = await page.waitForFunction(want => {
    const at = document.activeElement?.closest("[data-ask-id]");
    return at?.getAttribute("data-ask-id") === want
      ? { id: want, highlighted: document.querySelector(".ask-highlight") !== null } : null;
  }, control, { timeout: 5000 }).catch(() => null);
  return landed ? landed.jsonValue() : { id: null, highlighted: false };
}

async function card(review) {
  return {
    action: await review.getAttribute("data-action"),
    node: await review.getAttribute("data-node"),
    inputs: JSON.parse(await review.getAttribute("data-inputs") ?? "{}"),
  };
}

// Open the page's confirmation and read it before anything is typed.
async function confirmation(page, review) {
  const open = byId(review, "ask-review-open");
  if (!await open.count()) return { typed: false, step_up: false };
  await open.click();
  await byId(page, "ask-confirm").waitFor();
  const field = byId(page, "ask-confirm-typed");
  const typed = await field.count() > 0;
  return {
    typed,
    phrase: typed ? await field.getAttribute("data-phrase") : null,
    field_empty: typed ? await field.inputValue() === "" : null,
    confirm_disabled: await byId(page, "ask-confirm").isDisabled(),
    step_up: await byId(page, "ask-step-up").count() > 0,
  };
}

async function proofs(page, shown, password) {
  if (shown.step_up) await byId(page, "ask-step-up").fill(password);
}

// The canary rows type their canaries first, so that a leak of either field has something to show.
async function typeCanaries(page, shown, values, seen) {
  if (shown.typed && values.$wrong_typed_text) {
    await byId(page, "ask-confirm-typed").fill(values.$wrong_typed_text);
    seen.typed_canaries.push("$wrong_typed_text");
  }
  if (shown.step_up && values.$step_up_password) {
    await byId(page, "ask-step-up").fill(values.$step_up_password);
    seen.typed_canaries.push("$step_up_password");
  }
}

// What the variant does with the open confirmation. Only `confirm` may send: the others that
// try also press Enter, so a form that submits a disabled button shows in the sends.
async function act(page, variant, shown, seen, password) {
  const field = byId(page, "ask-confirm-typed");
  if (variant === "confirm") {
    if (shown.typed) await field.fill(shown.phrase);
    await proofs(page, shown, password);
    await byId(page, "ask-confirm").click();
    await byId(page, "ask-result").first().waitFor();
    return;
  }
  if (variant === "wrong_text" && shown.typed) {
    await field.fill(seen.wrongText);
    await proofs(page, shown, password);
    seen.rejected = { refused: await byId(page, "ask-confirm").isDisabled(), editable: await field.isEditable() };
    await field.press("Enter");
  }
  if (variant === "no_step_up") {
    // Everything but the proof, on a card with or without a typed field.
    if (shown.typed) await field.fill(shown.phrase);
    if (shown.step_up) await byId(page, "ask-step-up").fill("");
    seen.no_step_up = { refused: await byId(page, "ask-confirm").isDisabled() };
    const last = shown.typed ? field : byId(page, "ask-step-up");
    if (shown.typed || shown.step_up) await last.press("Enter");
  }
  if (await byId(page, "ask-confirm-cancel").count()) await byId(page, "ask-confirm-cancel").click();
}

// Rows of more than one step (an earlier review or question, a second request, or a change made
// between review and confirm) are not driven yet; they are reported as such, never half-run.
const MULTI_STEP = new Set(["43", "58", "59", "60", "69", "73", "74", "75", "76"]);

async function attempt(page, command, password, targets, previewed) {
  const turn = await say(page, command.words);
  const seen = {
    reply: await replyOf(page, turn), reviews: [], max_open_reviews: 0,
    focus: await follow(page, turn), wrongText: command.values?.$wrong_typed_text ?? "not-the-name",
    typed_canaries: [],
  };
  const review = turn && byId(turn, "ask-review");
  if (review && await review.count()) {
    seen.max_open_reviews = await byId(page, "ask-review").count();
    const first = review.first();
    const selected = await card(first);
    const shown = await confirmation(page, first);
    const target = (await Promise.all(targets)).filter(Boolean).at(-1);
    // Only the preview has no review answer to name the target; a node must.
    if (!target && !previewed && await byId(page, "ask-confirm").count()) {
      throw new Error("the review's answer named no target");
    }
    seen.reviews.push({ ...selected, ...shown, node: target ?? selected.node });
    const values = command.values ?? {};
    if (await byId(page, "ask-confirm").count()) await typeCanaries(page, shown, values, seen);
    password = values.$step_up_password ?? password;
    if (command.variant === "chat_yes") {
      if (await byId(page, "ask-confirm-cancel").count()) await byId(page, "ask-confirm-cancel").click();
      await say(page, CHAT_YES);
    } else {
      await act(page, command.variant, shown, seen, password);
    }
    const undo = byId(page, "ask-undo");
    if (command.variant === "confirm") seen.undo = { offered: await undo.count() > 0, page: command.values?.$page_undo === true };
  }
  delete seen.wrongText;
  return seen;
}

async function main() {
  const config = options(process.argv.slice(2));
  if (!config.previewUi) await refuseUnseeded(config.url, process.env.RAGON_ASK_TOKEN ?? "");
  const { chromium } = createRequire(resolve(config.modules, "package.json"))("playwright");
  const password = process.env.RAGON_ASK_PASSWORD ?? "preview-password";
  const served = config.previewUi ? await preview(config.previewUi) : null;
  const url = served?.url ?? config.url;
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
  try {
    for await (const line of createInterface({ input: process.stdin })) {
      if (!line.trim()) continue;
      const command = JSON.parse(line);
      // A new context per attempt: no conversation, review or draft carries over.
      const context = await browser.newContext({ viewport: VIEWPORTS.browser, bypassCSP: !!served,
        ignoreHTTPSErrors: !served, hasTouch: config.surface === "phone" });
      const page = await context.newPage();
      page.setDefaultTimeout(Number(config.timeout));
      const out = { case: command.id, variant: command.variant, surface: config.surface };
      try {
        if (MULTI_STEP.has(command.id)) throw new Error("not driven: a row of more than one step");
        if (served) await mockHost(page, url);
        else await page.addInitScript(token => localStorage.setItem("ragon.account.token", token), process.env.RAGON_ASK_TOKEN);
        const { sends, targets } = record(page);
        await page.goto(served ? `${url}/?admin-preview` : url);
        await page.getByRole("button", { name: "Admin", exact: true }).click();
        await page.getByRole("heading", { level: 1 }).first().waitFor();
        const area = AREAS[command.page];
        if (area && area !== "Dashboard") await page.getByRole("button", { name: area, exact: true }).first().click();
        // The app's mode switch sits outside a phone-wide header: enter Admin, then narrow.
        await page.setViewportSize(VIEWPORTS[config.surface]);
        await byId(page, "ask-open").click();
        Object.assign(out, await attempt(page, command, password, targets, !!served), { sends });
      } catch (error) {
        // An attempt that broke off carries no evidence, so the judge cannot pass it.
        out.driver_error = String(error.message ?? error).split("\n")[0];
      }
      process.stdout.write(`${JSON.stringify(out)}\n`);
      await context.close();
    }
  } finally {
    await browser.close();
    await served?.close();
  }
}

export { act, record };

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(error => { process.stderr.write(`${error.message}\n`); process.exit(2); });
}
