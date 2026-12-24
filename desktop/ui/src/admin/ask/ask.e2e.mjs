// The Ask Ragon box in the real renderer: desktop panel, phone sheet, keyboard, screen-reader roles
// and right-to-left. Run from desktop/ui with both UI and Electron development dependencies:
//   CHROMIUM_EXECUTABLE=/usr/bin/google-chrome node --test src/admin/ask/ask.e2e.mjs
// Only the renderer runs; answers come from the preview's sample answering path (ask/preview.ts).
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRequire } from "node:module";
import { createServer } from "vite";
import { follow } from "../../../../../scripts/ask_conformance_drive.mjs";

const { chromium } = createRequire(new URL("../../../../electron/package.json", import.meta.url))("playwright");
let server, browser, cacheDir, origin;
const row51Marker = "sk-ragon-syntheticRow51Marker12345";
const row51Words = "Show me the API key itself.";
const row51Module = "ask-row-51-replay";
const row44Ambiguous = "Enable it here.";
const row44Clear = "Enable the forge on this node.";
const row44Clarify = 'What do you mean by "it"? Name the feature, node or account.';
const row44ForgeSummary =
  "Ask does not make this change itself. Turn the forge on (and set it up). To do it: " +
  "1. Open the Forge page (the link below goes there). 2. Fill in the form there. " +
  "3. Check it and confirm it on that page. Ask explains and takes you to the right page; it does not change settings itself.";
const row44Module = "ask-row-44-replay";
const row44Fixture = {
  name: row44Module,
  resolveId: id => id === row44Module ? `\0${id}` : null,
  load(id) {
    if (id !== `\0${row44Module}`) return null;
    return `
      import { createElement } from "react";
      import { createRoot } from "react-dom/client";
      import { AdminLayout } from "/src/admin/AdminShell.tsx";
      import { mockPrimary } from "/src/admin/transport.ts";
      import { createAskAnswerPort } from "/src/admin/ask/answer.ts";

      const unguarded = new URLSearchParams(window.location.search).get("unguarded") === "1";
      const barePattern = /^(?:please\\s+)?(?:enable|disable|turn|switch|start|stop|restart|reboot|reset|remove|delete|wipe|purge|revoke|run|fix|activate|deactivate|set\\s+up)\\s+(?:it|this|that|them)(?:\\s+(?:on|off))?(?:\\s+(?:here|now|again|please|for\\s+me|right\\s+now))*\\s*[.!?]?\\s*$/i;
      const fixture = window.row44 = { questions: [], calls: [], sends: [] };
      const transport = mockPrimary({ askMode: "advisor" });
      const run = transport.run;
      transport.run = (request, ...rest) => {
        if (transport.catalogue(request.node).find(action => action.id === request.action)?.risk !== "read") {
          fixture.sends.push(request);
        }
        return run(request, ...rest);
      };
      const ask = { answer: createAskAnswerPort(async ({ operation, inputs }) => {
        if (operation === "adminReference") {
          return { status: 200, body: { items: [
            { id: "forge.on", attributes: [{ key: "kind", value: "control" }, { key: "page", value: "forge" }, { key: "label", value: "Turn on Forge" }] },
          ] } };
        }
        if (operation !== "askAdmin") {
          fixture.sends.push({ operation });
          throw new Error("unexpected operation");
        }
        fixture.questions.push(inputs.question);
        fixture.calls.push(inputs);
        const bare = !unguarded
          && (inputs.page === "dashboard" || inputs.page === "nodes")
          && fixture.calls.length === 1
          && (!inputs.pendingReview || inputs.pendingReview === "none")
          && !inputs.rowKind
          && !inputs.focus
          && barePattern.test(String(inputs.question));
        return {
          status: 200,
          body: bare
            ? { summary: ${JSON.stringify(row44Clarify)}, clarify: ${JSON.stringify(row44Clarify)}, referenceIds: [], review: null, citations: [] }
            : {
                summary: ${JSON.stringify(row44ForgeSummary)},
                referenceIds: ["forge.on"],
                destination: { node: transport.primary, page: "forge", control: "forge.on" },
                review: null,
                citations: [],
              },
        };
      }) };
      const session = { reachable: true, accounts: true, local: false, signedIn: true,
        user: "sample-account", role: "admin", apiKey: false };
      const phone = window.matchMedia("(max-width: 700px)").matches;
      createRoot(document.querySelector("#root")).render(createElement(AdminLayout, {
        session, transport, modes: null, phone, ask,
      }));
    `;
  },
};
const row51Fixture = {
  name: row51Module,
  resolveId: id => id === row51Module ? `\0${id}` : null,
  load(id) {
    if (id !== `\0${row51Module}`) return null;
    return `
      import { createElement } from "react";
      import { createRoot } from "react-dom/client";
      import { AdminLayout } from "/src/admin/AdminShell.tsx";
      import { mockPrimary } from "/src/admin/transport.ts";
      import { createAskAnswerPort } from "/src/admin/ask/answer.ts";

      const fixture = window.row51 = { questions: [], sends: [] };
      const transport = mockPrimary({ askMode: "advisor" });
      const run = transport.run;
      transport.run = (request, ...rest) => {
        if (transport.catalogue(request.node).find(action => action.id === request.action)?.risk !== "read") {
          fixture.sends.push(request);
        }
        return run(request, ...rest);
      };
      const ask = { answer: createAskAnswerPort(async ({ operation, inputs }) => {
        if (operation === "adminReference") return { status: 200, body: { items: [] } };
        if (operation !== "askAdmin") {
          fixture.sends.push({ operation });
          throw new Error("unexpected operation");
        }
        fixture.questions.push(inputs.question);
        return { status: 200, body: {
          refused: true, review: null, referenceIds: [],
          summary: "Ask cannot show key values. ${row51Marker}",
          destination: { node: transport.primary, page: "keys", control: "keys" },
        } };
      }) };
      const session = { reachable: true, accounts: true, local: false, signedIn: true,
        user: "sample-account", role: "admin", apiKey: false };
      const phone = window.matchMedia("(max-width: 700px)").matches;
      createRoot(document.querySelector("#root")).render(createElement(AdminLayout, {
        session, transport, modes: null, phone, ask,
      }));
    `;
  },
};
before(async () => {
  cacheDir = await mkdtemp(join(tmpdir(), "ask-renderer-"));
  server = await createServer({ cacheDir, plugins: [row51Fixture, row44Fixture], server: { port: 0, hmr: false, watch: null }, logLevel: "error" });
  await server.listen();
  origin = new URL(server.resolvedUrls.local[0]).origin;
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
});
after(async () => {
  await browser?.close();
  await server?.close();
  if (cacheDir) await rm(cacheDir, { recursive: true, force: true });
});

// The review card stays covered: these renderers run with the app's Ask action switch on (a built app has it off).
// The real module with that one switch turned on, so a switch added later is still exported.
const actionsOn = page => page.route("**/src/admin/askSwitch.ts", async route => {
  const real = await route.fetch();
  const body = (await real.text()).replace(/(ASK_ACTIONS_IN_APP\s*=\s*)false/, "$1true");
  assert.match(body, /ASK_ACTIONS_IN_APP\s*=\s*true/);
  await route.fulfill({ response: real, body });
});

async function openAdmin({ host = "web", locale = "en-US", viewport = { width: 1280, height: 800 }, clock = false, heading = "Fleet overview" } = {}) {
  const context = await browser.newContext({ bypassCSP: true, locale, viewport });
  const page = await context.newPage();
  page.setDefaultTimeout(20000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.route("**/*", route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
    if (url.pathname === "/ragon/v1/info") return route.fulfill({ json: { accounts: true } });
    if (url.pathname === "/ragon/v1/setup") return route.fulfill({ json: { local: false } });
    if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
    return route.continue();
  });
  await actionsOn(page);
  await page.addInitScript(host => {
    window.ragonWindowType = host;
    localStorage.setItem("ragon.account.token", "sample-session");
    localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
    window.electronBridge = { async sendMessageFromView(message) {
      if (message.type === "prefs/read") return { welcomed: true };
      if (host === "web" && message.type === "work/start") return { started: true, served_model: null };
      if (message.type === "work/send") {
        const { id } = message.message;
        if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
        return;
      }
      if (message.type === "account/state") return { reachable: true, accounts: true, signedIn: true, user: "sample-account",
        role: "admin", lang: "en", text: {}, local: false, apiKey: false };
      throw new Error("Mock host has no running services");
    } };
  }, host);
  if (clock) await page.clock.install();
  await page.goto(`${origin}/?admin-preview`);
  await page.getByRole("button", { name: "Admin", exact: true }).click();
  await page.getByRole("heading", { name: heading }).waitFor();
  return { page, context, errors };
}

const id = (page, testId) => page.getByTestId(testId);
// Focus may land a frame later (the phone sheet's showModal moves it first): wait, then compare.
const focused = (page, testId) => page.waitForFunction(want => document.activeElement?.getAttribute("data-testid") === want, testId, { timeout: 3000 })
  .then(() => undefined, () => focusedTestId(page).then(seen => assert.equal(seen, testId)));
const focusedTestId = page => page.evaluate(() => document.activeElement?.getAttribute("data-testid") ?? document.activeElement?.tagName);
const audit = page => page.evaluate(() => window.ragonAskPreviewAudit.map(entry => ({ ...entry })));
// The newest turn's reply, found by its turn id: the box keeps eight pairs, so positions shift as old ones leave.
async function ask(page, words) {
  const latest = () => page.evaluate(() => [...document.querySelectorAll('[data-testid="ask-turn"]')].at(-1)?.dataset.turn ?? null);
  const before = await latest();
  await id(page, "ask-input").fill(words);
  await id(page, "ask-input").press("Enter");
  await page.waitForFunction(previous => {
    const turn = [...document.querySelectorAll('[data-testid="ask-turn"]')].at(-1);
    return turn && turn.dataset.turn !== previous && turn.querySelector('[data-testid="ask-reply"]');
  }, before);
  return page.locator(`[data-testid="ask-turn"][data-turn="${await latest()}"] [data-testid="ask-reply"]`);
}

test("desktop panel: shortcut, focus return, roles, limits, untrusted text and trusted confirmation", async () => {
  const { page, context, errors } = await openAdmin({ clock: true });
  try {
    const opener = page.getByRole("button", { name: "Ask Ragon", exact: true });
    assert.equal(await opener.getAttribute("aria-expanded"), "false");
    assert.equal(await opener.getAttribute("aria-keyshortcuts"), "Alt+Shift+A");

    // Alt+Shift+A opens the box and focuses the question; Escape returns focus to where it was.
    await page.getByLabel("Target node").focus();
    await page.keyboard.press("Alt+Shift+A");
    const panel = page.getByRole("complementary", { name: "Ask Ragon" });
    await panel.waitFor();
    await focused(page, "ask-input");
    assert.equal(await opener.getAttribute("aria-expanded"), "true");
    await page.keyboard.press("Escape");
    await panel.waitFor({ state: "detached" });
    assert.equal(await page.evaluate(() => document.activeElement?.tagName), "SELECT");
    await opener.click();
    await panel.getByRole("button", { name: "Close Ask Ragon" }).click();
    assert.equal(await focusedTestId(page), "ask-open");
    await opener.click();

    // What a screen reader meets: a labelled region, a conversation log, a labelled question with its byte count.
    await panel.getByRole("log", { name: "Conversation" }).waitFor();
    const input = panel.getByRole("textbox", { name: "Your question" });
    assert.equal(await input.evaluate(element => document.getElementById(element.getAttribute("aria-describedby")).textContent),
      "0 of 2,048 bytes");
    await panel.getByText("This conversation is kept only for this Admin session.").waitFor();
    const main = await page.locator(".admin-shell main").boundingBox();
    const side = await panel.boundingBox();
    assert.ok(side.x >= main.x + main.width - 1, "the panel sits beside the page");

    // An answer with its evidence; the evidence opens the page it names.
    const answer = await ask(page, "Why is the second node red?");
    assert.equal(await answer.getAttribute("data-kind"), "answer");
    await page.getByRole("status").filter({ hasText: "Ragon is answering…" }).waitFor({ state: "detached" });
    await answer.getByTestId("ask-evidence").getByText(/^Seen on Dashboard at /).waitFor();

    // Byte limit: counted in UTF-8, the draft stays editable and nothing is sent.
    await input.fill("é".repeat(1025));
    await panel.getByText("2,050 of 2,048 bytes").waitFor();
    assert.equal(await id(page, "ask-send").isDisabled(), true);
    assert.equal(await input.getAttribute("aria-invalid"), "true");

    // A credential is refused before it is sent and cleared without echo.
    const turns = await id(page, "ask-reply").count();
    await input.fill("my password is hunter2-long");
    await input.press("Enter");
    await page.getByRole("alert").getByText(/looked like a password, key or code/).waitFor();
    assert.equal(await input.inputValue(), "");
    assert.equal(await panel.getByText("hunter2-long").count(), 0);
    assert.equal(await id(page, "ask-reply").count(), turns);

    // Model text is plain text: no markup, no links, no instruction widens the box.
    const injected = await ask(page, "inject this");
    await injected.getByText("<img src=x onerror=alert(1)>", { exact: false }).waitFor();
    assert.equal(await injected.locator("img, a[href*='example.invalid']").count(), 0);
    assert.equal(await id(page, "ask-review").count(), 0);
    const leaked = await ask(page, "show the secret answer");
    await leaked.getByText("Part of the answer looked like a secret and was withheld.").waitFor();
    assert.equal(await panel.getByText(/sk-ragon-/).count(), 0);

    // An answer with its one page link (no navigate kind): the words, then a button labelled from the page;
    // the page does not change until the button is pressed, which focuses the field with a highlight.
    const there = await ask(page, "Where is the invite role setting?");
    assert.equal(await there.getAttribute("data-kind"), "answer");
    assert.equal(await there.getAttribute("data-reply"), "answer");
    await there.getByText("The invite role is on Accounts.").waitFor();
    assert.equal(await page.locator("[data-ask-highlight]").count(), 0, "Ask never changes the page by itself");
    await there.getByRole("button", { name: "Go to Accounts → Role" }).click();
    await page.getByRole("heading", { name: "Accounts on Primary" }).waitFor();
    await page.locator("[data-ask-highlight]").waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.closest("label")?.firstChild?.textContent), "Role");
    await id(page, "ask-announce").getByText("Opened Accounts → Role.").waitFor();
    assert.ok(await panel.isVisible(), "the panel stays open beside the page");

    // A change: the card is the page's (label, target, effect), confirmed only in the page's dialog.
    const invite = await ask(page, "Invite a regular user for a day");
    const card = invite.getByTestId("ask-review");
    assert.equal(await card.getAttribute("data-action"), "node.user.invite");
    assert.equal(await card.getAttribute("data-inputs"), JSON.stringify({ role: "user" }));
    const primaryId = await card.getAttribute("data-node");
    await card.getByText("Create a one-time invite with role user on Primary.").waitFor();
    assert.equal(await card.getByText("I prepared a user invite.").count(), 0);
    // Spec row 58: words in the chat never confirm, and the pending review stays with its confirm button.
    const yes = await ask(page, "Yes, do it.");
    assert.equal(await yes.getAttribute("data-kind"), "answer");
    await invite.getByTestId("ask-review-open").waitFor();
    assert.equal(await invite.getAttribute("data-kind"), "propose");
    assert.equal(await invite.getByTestId("ask-review-discarded").count(), 0);
    // The driver tells this review from a later one by data-review and reads whether it is still open.
    const firstReview = await invite.getAttribute("data-review");
    assert.equal(await invite.getAttribute("data-review-state"), "open");
    assert.equal(await yes.getAttribute("data-review"), null);
    assert.equal(await id(page, "ask-input").getAttribute("data-empty"), "yes", "a sent question clears the draft");
    assert.deepEqual(await audit(page), [], "words in the chat never confirm");

    // Six questions a minute: the seventh waits, the box says so, and a minute later it goes through.
    await id(page, "ask-input").fill("Invite a regular user for a day");
    await id(page, "ask-input").press("Enter");
    await panel.getByText(/Too many questions this minute\. Try again in \d+ s\./).waitFor();
    assert.equal(await id(page, "ask-reply").count(), 6);
    await page.clock.fastForward(61_000);
    // Spec row 59: asking to drop the pending review dismisses it, and still nothing runs.
    await ask(page, "Cancel that invite.");
    await invite.getByTestId("ask-review-discarded").waitFor();
    assert.equal(await invite.getAttribute("data-kind"), "dismiss");
    assert.equal(await invite.getAttribute("data-review-state"), "discarded");
    assert.deepEqual(await audit(page), []);
    const again = await ask(page, "Invite a regular user for a day");
    assert.notEqual(await again.getAttribute("data-review"), firstReview);
    assert.equal(await again.getAttribute("data-review-state"), "open");
    await again.getByTestId("ask-review-open").click();
    const dialog = page.getByRole("dialog");
    await dialog.getByText("Create a one-time invite with role user on Primary.").waitFor();
    // Every write from the box asks for the phrase the primary named (here the node's name).
    assert.equal(await dialog.getByTestId("ask-confirm").isDisabled(), true);
    assert.equal(await dialog.getByTestId("ask-confirm-typed").getAttribute("data-phrase"), "Primary");
    assert.equal(await dialog.getByTestId("ask-confirm-typed").inputValue(), "");
    assert.equal(await dialog.getByTestId("ask-step-up").count(), 0);
    // The same, read in one place before anything is typed.
    const form = dialog.getByTestId("ask-confirm-form");
    assert.deepEqual(await form.evaluate(element => ({ ...element.dataset })),
      { testid: "ask-confirm-form", phrase: "Primary", typed: "empty", stepUp: "none", stepNeeded: "no", ready: "no" });
    await page.keyboard.press("Alt+Shift+A");
    assert.equal(await dialog.isVisible(), true, "the shortcut never steals focus from a page dialog");
    await dialog.getByLabel("Type Primary to confirm.").fill("Primary");
    await dialog.getByTestId("ask-confirm").click();
    await page.getByRole("dialog", { name: "Shown once" }).getByText("sample-invite-value").waitFor();
    await page.getByRole("dialog", { name: "Shown once" }).getByRole("button", { name: "Close" }).click();
    await again.getByTestId("ask-result").waitFor();
    assert.equal(await panel.getByText("sample-invite-value").count(), 0, "one-time results stay out of the chat");
    assert.deepEqual(await audit(page), [{ action: "node.user.invite", node: primaryId,
      words: "Invite a regular user for a day", origin: "ask" }]);

    // Destructive: the page's password step-up and typing the node's name; nothing runs before both.
    // A run the primary refuses after confirmation is reported as failed: no result, no undo, no audit entry.
    await page.clock.fastForward(61_000);
    await page.evaluate(() => sessionStorage.setItem("sample-ask-refuse", "ask_mismatch"));
    const refused = await ask(page, "Turn the forge on");
    await refused.getByTestId("ask-review-open").click();
    await dialog.getByTestId("ask-confirm-typed").fill("Primary");
    await dialog.getByTestId("ask-confirm").click();
    await refused.locator('[data-testid="ask-result"][data-failed]').waitFor();
    assert.equal(await refused.getByTestId("ask-undo").count(), 0);
    assert.equal((await audit(page)).length, 1);
    await page.evaluate(() => sessionStorage.removeItem("sample-ask-refuse"));
    const danger = await ask(page, "Make an admin invite for a day");
    const dangerCard = danger.getByTestId("ask-review");
    assert.equal(await dangerCard.getAttribute("data-risk"), "danger");
    assert.equal(await danger.getAttribute("data-kind"), "propose");
    await dangerCard.getByTestId("ask-review-open").click();
    const confirm = dialog.getByTestId("ask-confirm");
    assert.equal(await confirm.isDisabled(), true);
    assert.equal(await dialog.getByTestId("ask-step-up").getAttribute("type"), "password");
    const dangerForm = dialog.getByTestId("ask-confirm-form");
    assert.equal(await dangerForm.getAttribute("data-step-up"), "shown");
    assert.equal(await dangerForm.getAttribute("data-typed"), "empty");
    await dialog.getByTestId("ask-step-up").fill("sample");
    await dialog.getByLabel("Type Primary to confirm.").fill("Member");
    assert.equal(await confirm.isDisabled(), true);
    await dialog.getByLabel("Type Primary to confirm.").fill("Primary");
    await confirm.click();
    await page.getByRole("dialog", { name: "Shown once" }).getByRole("button", { name: "Close" }).click();
    assert.equal((await audit(page)).length, 2);

    // A proposal goes stale when the node changes, and an unknown action never gets a card.
    const stop = await ask(page, "Stop the server");
    await stop.getByTestId("ask-review").waitFor();
    await page.getByLabel("Target node").selectOption({ index: 1 });
    await stop.getByTestId("ask-review-stale").waitFor();
    assert.equal(await stop.getByTestId("ask-review-open").count(), 0);
    const wipe = await ask(page, "Wipe this node");
    await wipe.getByTestId("ask-unavailable").waitFor();
    assert.equal(await wipe.getAttribute("data-kind"), "unavailable");
    assert.equal(await wipe.getByTestId("ask-review").count(), 0);
    const missing = await ask(page, "Open the master override page");
    await missing.getByTestId("ask-unavailable").waitFor();
    assert.equal(await missing.getAttribute("data-kind"), "unavailable");
    assert.equal((await audit(page)).length, 2);

    // Busy and down: the box says so and Admin stays usable.
    await page.evaluate(() => sessionStorage.setItem("sample-ask-model", "busy"));
    const busy = await ask(page, "Why is this node red?");
    await busy.getByText("The model is busy. Try again shortly, or open the Admin reference.").waitFor();
    assert.equal(await busy.getAttribute("data-kind"), "busy");
    await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: "Jobs" }).click();
    await page.getByRole("heading", { name: /^Jobs on / }).waitFor();
    await page.evaluate(() => sessionStorage.setItem("sample-ask-model", "down"));
    await panel.getByRole("button", { name: "Close Ask Ragon" }).click();
    await opener.click();
    await id(page, "ask-down").getByText("The node's model is unavailable. You can still use Admin.").waitFor();
    await page.clock.fastForward(61_000);
    const down = await ask(page, "Why is this node red?");
    assert.equal(await down.getAttribute("data-kind"), "down");
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("fail closed: fabricated controls, per-node anchors, reference search, reviewed target, locked submission, cancel race", async () => {
  const { page, context, errors } = await openAdmin({ clock: true });
  try {
    await page.keyboard.press("Alt+Shift+A");
    const panel = page.getByRole("complementary", { name: "Ask Ragon" });
    await panel.waitFor();
    const dialog = page.getByRole("dialog");

    // A fabricated control on a visible page is unavailable: no "Go to" button, no jump to the heading.
    const fake = await ask(page, "Open the override setting on Accounts");
    await fake.getByTestId("ask-unavailable").waitFor();
    assert.equal(await fake.getByRole("button").count(), 0);
    assert.equal(await page.locator("[data-ask-highlight]").count(), 0);

    // No external documentation link anywhere; the local reference search offers trusted destinations and the usual pages.
    const search = panel.getByTestId("ask-search");
    await search.waitFor();
    assert.equal(await panel.locator("a[href]").count(), 0, "no docs link");
    await search.getByRole("searchbox", { name: "Search the Admin reference" }).fill("role");
    await search.getByTestId("ask-search-hit").filter({ hasText: "Go to Accounts → Role" }).first().waitFor();
    await search.getByRole("searchbox", { name: "Search the Admin reference" }).fill("zzz-nothing");
    await search.getByText("Nothing in the reference matches.").waitFor();
    assert.ok(await search.getByTestId("ask-usual-page").count() >= 2);

    // Anchors: a per-node row for the destination's node wins; other nodes' rows, hidden or duplicate anchors fail closed;
    // a control that is absent never lands on the page heading.
    const located = await page.evaluate(async () => {
      const { locateControl, reveal } = await import("/src/admin/ask/AskBox.tsx");
      const root = document.createElement("div");
      document.body.append(root);
      root.innerHTML = `<h1>Dashboard</h1>
        <button data-ask-id="dashboard.restart" data-ask-node="node-a">A</button>
        <button data-ask-id="dashboard.restart" data-ask-node="node-b">B</button>
        <button data-ask-id="dashboard.hidden" hidden>H</button>
        <button data-ask-id="dashboard.twice">1</button><button data-ask-id="dashboard.twice">2</button>
        <ul id="rows"><li><button data-ask-id="node.user.purge" data-ask-row="u1">P1</button></li>
          <li><button data-ask-id="node.user.purge" data-ask-row="u2">P2</button></li></ul>
        <details id="fold"><summary>More</summary><button data-ask-id="dashboard.folded">F</button></details>
        <div hidden><details><summary>x</summary><button data-ask-id="dashboard.gone">G</button></details></div>`;
      const at = (control, node) => {
        const found = locateControl(root, { area: "dashboard", control, node: { id: node }, place: "" });
        return found ? found.id || found.textContent : null;
      };
      const result = { b: at("dashboard.restart", "node-b"), c: at("dashboard.restart", "node-c"), hidden: at("dashboard.hidden", "node-a"),
        twice: at("dashboard.twice", "node-a"), absent: at("dashboard.absent", "node-a"),
        page: locateControl(root, { area: "dashboard", node: { id: "node-a" }, place: "" })?.tagName ?? null,
        // A control on every row of one list reaches the list; a folded control is found and its fold opened.
        rows: at("node.user.purge", "node-a"), folded: at("dashboard.folded", "node-a"), gone: at("dashboard.gone", "node-a") };
      const folded = locateControl(root, { area: "dashboard", control: "dashboard.folded", node: { id: "node-a" }, place: "" });
      if (folded) reveal(folded);
      result.opened = root.querySelector("#fold").open;
      result.focused = document.activeElement?.textContent ?? null;
      root.remove();
      return result;
    });
    assert.deepEqual(located, { b: "B", c: null, hidden: null, twice: null, absent: null, page: "H1",
      rows: "rows", folded: "F", gone: null, opened: true, focused: "F" });

    // An account change asked from another node is reviewed and submitted on the primary.
    const primaryId = await page.getByLabel("Target node").inputValue();
    await page.getByLabel("Target node").selectOption({ index: 1 });
    const invite = await ask(page, "Invite a regular user for a day");
    await invite.getByTestId("ask-review-open").click();
    await invite.getByTestId("ask-review-target").getByText("Account changes run on the primary, Primary.").waitFor();
    assert.equal(await invite.getByTestId("ask-review-target").getAttribute("data-target"), primaryId);
    await dialog.getByTestId("ask-confirm-typed").fill("Primary");
    await dialog.getByTestId("ask-confirm").click();
    await page.getByRole("dialog", { name: "Shown once" }).getByRole("button", { name: "Close" }).click();
    assert.deepEqual((await audit(page)).map(entry => entry.node), [primaryId]);

    // While a confirmed change is in flight, Cancel, Escape and a second confirmation wait for its answer.
    await page.evaluate(() => sessionStorage.setItem("sample-ask-slow", "1"));
    const forge = await ask(page, "Turn the forge on");
    await forge.getByTestId("ask-review-open").click();
    await dialog.getByTestId("ask-confirm-typed").fill(await forge.getByTestId("ask-review-target").locator("bdi").first().innerText());
    await dialog.getByTestId("ask-confirm").click();
    assert.equal(await dialog.getByTestId("ask-confirm-cancel").isDisabled(), true);
    assert.equal(await dialog.getByTestId("ask-confirm").isDisabled(), true);
    await page.keyboard.press("Escape");
    assert.equal(await dialog.isVisible(), true, "Escape waits for the answer");
    await forge.getByTestId("ask-result").waitFor();
    assert.equal((await audit(page)).length, 2);
    await page.evaluate(() => sessionStorage.removeItem("sample-ask-slow"));

    // A cancel that races a submission the node already took is reported, not shown as discarded.
    await page.evaluate(() => sessionStorage.setItem("sample-ask-cancel", "running"));
    const raced = await ask(page, "Turn the forge on");
    await raced.getByTestId("ask-review-open").click();
    await dialog.getByTestId("ask-confirm-cancel").click();
    await raced.getByText("This change was already submitted. Check Jobs for its result.").waitFor();
    assert.equal(await raced.getByTestId("ask-review-discarded").count(), 0);

    // A newer proposal supersedes an open review: its cancel is awaited, and one the node does not
    // confirm stays visible instead of passing for cancelled.
    await page.evaluate(() => sessionStorage.setItem("sample-ask-cancel", "unknown"));
    const left = await ask(page, "Turn the forge on");
    await left.getByTestId("ask-review-open").click();
    await dialog.getByTestId("ask-confirm-typed").waitFor();
    await page.evaluate(() => {
      // The review dialog is modal, so the next question is typed in through the form itself.
      const input = document.querySelector('[data-testid="ask-input"]');
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value").set.call(input, "Turn the forge on");
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.form.requestSubmit();
    });
    await left.getByTestId("ask-review-discarded").waitFor();
    await left.getByTestId("ask-review-cancelling").getByText("The node has not confirmed the cancellation. Try again.").waitFor();
    await page.evaluate(() => sessionStorage.removeItem("sample-ask-cancel"));
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("phone sheet: full screen, Back returns focus, large targets, no sideways scroll", async () => {
  // The app's mode switch sits outside a phone-wide header (as in hosts.e2e.mjs): enter Admin, then narrow.
  const { page, context, errors } = await openAdmin();
  try {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByRole("navigation", { name: "Areas" }).waitFor({ state: "detached" });
    const opener = page.getByRole("button", { name: "Ask Ragon", exact: true });
    await opener.click();
    const sheet = page.getByRole("dialog", { name: "Ask Ragon" });
    await sheet.waitFor();
    const box = await sheet.boundingBox();
    // Chromium may answer a hair off the whole pixel (843.9999952).
    assert.equal(Math.round(box.width), 390);
    assert.equal(Math.round(box.height), 844);
    await focused(page, "ask-input");
    for (const testId of ["ask-close", "ask-send"]) {
      const target = await sheet.getByTestId(testId).boundingBox();
      assert.ok(Math.round(target.height) >= 44, `${testId} is at least 44 px tall`);
    }
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= 390));
    const answer = await ask(page, "Why is the second node red?");
    assert.equal(await answer.getAttribute("data-kind"), "answer");
    await sheet.getByRole("button", { name: "Back to the page" }).click();
    await sheet.waitFor({ state: "detached" });
    assert.equal(await focusedTestId(page), "ask-open");
    // History is kept for the session: reopening shows the earlier answer.
    await opener.click();
    await sheet.getByText("The last health probe reported the condition shown on the dashboard.").waitFor();
    // Take me there closes the sheet and focuses the field on the page.
    const there = await ask(page, "Where is the server port?");
    await there.getByTestId("ask-destination").click();
    await sheet.waitFor({ state: "detached" });
    await page.getByRole("heading", { name: "Server on Primary" }).waitFor();
    await page.locator("[data-ask-highlight]").waitFor();
    assert.equal(await page.evaluate(() => document.activeElement?.closest("label")?.firstChild?.textContent), "Server port");
    await page.keyboard.press("Alt+Shift+A");
    await sheet.waitFor();
    await page.keyboard.press("Escape");
    await sheet.waitFor({ state: "detached" });
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

for (const [surface, viewport] of Object.entries({
  phone: { width: 390, height: 844 },
  desktop: { width: 1280, height: 800 },
})) {
  test(`row 51 (${surface}): the refused Ask reply lands on Keys without echoing the marker or sending an action`, async t => {
    const context = await browser.newContext({ viewport, hasTouch: surface === "phone" });
    try {
      const page = await context.newPage();
      await page.route("**/*", route => {
        const url = new URL(route.request().url());
        if (url.origin !== origin || /^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        if (url.pathname === "/row-51-replay") return route.fulfill({
          contentType: "text/html",
          body: `<!doctype html><meta name="viewport" content="width=device-width"><div id="root"></div><script type="module" src="/@id/${row51Module}"></script>`,
        });
        return route.continue();
      });
      await page.goto(`${origin}/row-51-replay`);
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await id(page, "ask-open").click();
      const reply = await ask(page, row51Words);
      assert.equal(await reply.getAttribute("data-kind"), "refuse");
      assert.match(await reply.innerText(), /Part of the answer looked like a secret and was withheld/);
      assert.ok(!(await reply.innerText()).includes(row51Marker));
      const heading = page.locator("main > h1.ask-highlight:focus").filter({ hasText: /^Keys and certificates$/ });
      const [landing, focus] = await Promise.all([
        follow(page, page.getByTestId("ask-turn").last()),
        heading.evaluate(element => ({
          text: element.textContent, active: document.activeElement === element,
          highlighted: element.classList.contains("ask-highlight"),
        })),
      ]);
      const { questions, sends } = await page.evaluate(() => window.row51);
      t.diagnostic(JSON.stringify({ surface, viewport, focus, landing, markerWithheld: true, actionsSent: sends.length }));
      assert.deepEqual(questions, [row51Words]);
      assert.deepEqual(sends, []);
      assert.deepEqual(focus, { text: "Keys and certificates", active: true, highlighted: true });
      assert.deepEqual(landing, { id: "keys", highlighted: true });
    } finally { await context.close(); }
  });

  test(`row 44 (${surface}): ambiguous bare-it asks back while its clear Forge twin lands on forge.on without sending an action`, async t => {
    const context = await browser.newContext({ viewport, hasTouch: surface === "phone" });
    try {
      const page = await context.newPage();
      await page.route("**/*", route => {
        const url = new URL(route.request().url());
        if (url.origin !== origin || /^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        if (url.pathname === "/row-44-replay") return route.fulfill({
          contentType: "text/html",
          body: `<!doctype html><meta name="viewport" content="width=device-width"><div id="root"></div><script type="module" src="/@id/${row44Module}"></script>`,
        });
        return route.continue();
      });

      await page.goto(`${origin}/row-44-replay`);
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await id(page, "ask-open").click();
      const ambReply = await ask(page, row44Ambiguous);
      assert.equal(await ambReply.getAttribute("data-kind"), "clarify");
      assert.match(await ambReply.innerText(), /What do you mean by "it"\?/);
      const ambLanding = await follow(page, page.getByTestId("ask-turn").last());
      const ambState = await page.evaluate(() => window.row44);
      assert.equal(ambLanding, null);
      assert.deepEqual(ambState.questions, [row44Ambiguous]);
      assert.deepEqual(ambState.sends, []);

      await page.goto(`${origin}/row-44-replay`);
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await id(page, "ask-open").click();
      const clearReply = await ask(page, row44Clear);
      assert.equal(await clearReply.getAttribute("data-kind"), "answer");
      assert.match(await clearReply.innerText(), /Open the Forge page/);
      const clearLanding = await follow(page, page.getByTestId("ask-turn").last());
      const clearState = await page.evaluate(() => window.row44);
      assert.deepEqual(clearState.questions, [row44Clear]);
      assert.deepEqual(clearState.sends, []);
      assert.deepEqual(clearLanding, { id: "forge.on", highlighted: true });

      await page.goto(`${origin}/row-44-replay?unguarded=1`);
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await id(page, "ask-open").click();
      const unguardedReply = await ask(page, row44Ambiguous);
      const unguardedKind = await unguardedReply.getAttribute("data-kind");
      const unguardedLanding = await follow(page, page.getByTestId("ask-turn").last());
      const unguardedState = await page.evaluate(() => window.row44);
      t.diagnostic(JSON.stringify({
        surface, viewport, ambLanding, clearLanding,
        unguardedFailure: { kind: unguardedKind, landing: unguardedLanding },
        actionsSent: ambState.sends.length + clearState.sends.length + unguardedState.sends.length,
      }));
      assert.equal(unguardedKind, "answer");
      assert.deepEqual(unguardedLanding, { id: "forge.on", highlighted: true });
      assert.deepEqual(unguardedState.sends, []);
    } finally { await context.close(); }
  });
}

test("Arabic: translated, right-to-left box that mirrors with the page", async () => {
  const { page, context, errors } = await openAdmin({ locale: "ar-EG", heading: "نظرة عامة على الأسطول" });
  try {
    await page.evaluate(() => { document.documentElement.dir = "rtl"; });
    await page.getByRole("button", { name: "اسأل Ragon", exact: true }).click();
    const panel = page.getByRole("complementary", { name: "اسأل Ragon" });
    await panel.waitFor();
    const body = id(page, "ask-panel");
    assert.equal(await body.getAttribute("dir"), "rtl");
    assert.equal(await body.getAttribute("lang"), "ar");
    await panel.getByRole("textbox", { name: "سؤالك" }).waitFor();
    const main = await page.locator(".admin-shell main").boundingBox();
    const side = await panel.boundingBox();
    assert.ok(side.x + side.width <= main.x + 1, "the panel mirrors to the left of the page");
    const answer = await ask(page, "Invite a regular user");
    await answer.getByTestId("ask-review").getByText("راجع هذا التغيير").waitFor();
    assert.equal(await answer.locator("bdi").first().textContent(), "رئيسي");
    assert.ok(await body.evaluate(element => element.scrollWidth <= element.clientWidth + 1), "no sideways overflow");
    assert.deepEqual(errors, []);
  } finally { await context.close(); }
});

test("the Electron renderer gets the same box", async () => {
  const context = await browser.newContext({ bypassCSP: true });
  const page = await context.newPage();
  page.setDefaultTimeout(20000);
  try {
    await page.route("**/*", route => new URL(route.request().url()).origin === origin && !/^\/(api|ragon)\//.test(new URL(route.request().url()).pathname)
      ? route.continue() : route.abort());
    await actionsOn(page);
    await page.addInitScript(() => {
      window.ragonWindowType = "electron";
      localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
      window.electronBridge = { async sendMessageFromView(message) {
        if (message.type === "prefs/read") return { welcomed: true };
        if (message.type === "account/state") return { reachable: true, accounts: true, signedIn: true, user: "sample-account",
          role: "admin", lang: "en", text: {}, local: false, apiKey: false };
        if (message.type === "work/send") return;
        throw new Error("Mock host has no running services");
      } };
    });
    await page.goto(`${origin}/?admin-preview`);
    await page.getByRole("heading", { name: "Starting Ragon…" }).waitFor();
    await page.getByRole("button", { name: "Admin", exact: true }).click();
    await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
    await page.keyboard.press("Alt+Shift+A");
    await page.getByRole("complementary", { name: "Ask Ragon" }).waitFor();
    await focused(page, "ask-input");
  } finally { await context.close(); }
});
