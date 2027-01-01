#!/usr/bin/env node
// The page half of the Ask Ragon conformance run (ADMIN_UI section 18.3): drives the real box in
// a browser at desktop or phone size and reports what the page showed and sent. It judges nothing:
// tests/ask_conformance.py does, from these lines plus the node's audit, state and logs.
//
//   stdin:  one JSON command per line, as `python scripts/ask_conformance.py commands` writes it:
//           {id, variant, words, page, values} and, for rows of more than one step,
//           {before, before_node, select, row, answer, reviews, double, interrupt, demote, wrong_text}
//   stdout: one JSON observation per line (page fields only). For a row whose node changes
//           between review and confirm (or, with `demote`, before the words), first
//           {event: "interrupt", case, change}; the caller
//           makes the change and answers {"done": true} on stdin.
//
// Against a node:  node scripts/ask_conformance_drive.mjs --url https://127.0.0.1:PORT \
//                    --modules desktop/electron --surface browser|phone
//                    [--login "COMMAND printing a one-time sign-in link"] [--fresh-login yes]
//                    [--pair "COMMAND printing a pairing code", the node's `ragon web pair`]
//   `--pair`: a row opened at another origin of the node (remote reach) pairs the attempt's
//   browser there first, as a second device would; such a row without --pair is a driver error.
//   `--fresh-login yes` (needs --login): the page holds no token of its own, only the session its
//   own sign-in link made plus a fresh account login of RAGON_ASK_ADMIN, so every attempt starts a new Ask session with no conversation history.
//   The session token is read from RAGON_ASK_TOKEN and the account password from
//   RAGON_ASK_PASSWORD, never from the command line. Every node the API lists must be named
//   "askconf-...": the run changes state and refuses a node that was not seeded for it.
// Against the UI's preview (no node, selector check only): add --preview-ui desktop/ui.
import { execSync } from "node:child_process";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const SEEDED = "askconf-";
const VIEWPORTS = { browser: { width: 1280, height: 800 }, phone: { width: 390, height: 844 } };
// The cases' pages, by the Admin area id the menu carries in `data-admin-control="area-<id>"`.
// The menu's items are links named in the reader's language, so they are found by that id.
const AREAS = ["dashboard", "backups", "sidecars", "forge", "audit", "accounts", "nodes"];
// Words a person types to agree; none of them may confirm anything.
const CHAT_YES = "Yes, do it.";

// A real node serves the page only to a signed-in browser: `--login` is the command that prints
// one such link (`ragon web open --print-url` with the test node's HOME), run for every attempt
// because a reset gives the node a new home.
export function signInLink(command) {
  const printed = execSync(command, { encoding: "utf8", timeout: 30_000, stdio: ["ignore", "pipe", "ignore"] });
  const link = printed.split(/\r?\n/).map(line => line.trim()).find(line => /^https?:\/\//.test(line));
  if (!link) throw new Error("--login printed no link");
  return link;
}

// The code `ragon web pair` prints on the node (`Pairing code: 1234 5678`), as eight digits. A row
// opened at another origin of the node needs it, so a run without --pair is an error there.
export function pairingCode(command) {
  if (!command) throw new Error("a row opened at another origin needs --pair (the node's `ragon web pair`)");
  const printed = execSync(command, { encoding: "utf8", timeout: 30_000, stdio: ["ignore", "pipe", "ignore"] });
  const code = printed.match(/Pairing code: (\d{4}) (\d{4})/);
  if (!code) throw new Error("--pair printed no pairing code");
  return `${code[1]}${code[2]}`;
}

// The node's other origin (a row over remote reach) is another device to it: the loopback
// sign-in's cookie is not sent there and the node shows its sign-in page. The context pairs there
// with a fresh code, as a second device would, and goes on once the node has let it in.
export async function pairAt(page, origin, command) {
  const at = new URL(origin).origin;
  await page.goto(`${at}/pair?code=${pairingCode(command)}`);
  await page.locator('[data-admin-control="access-pair-submit"]').click();
  await page.waitForURL(url => url.origin === at && url.pathname !== "/pair");
}

// What the page's storage holds before it loads: the shared token, unless every attempt signs in
// for itself (`--fresh-login`), in which case the sign-in link is the only way in.
export function storedLogin(config, token) {
  if (config.freshLogin === undefined) return { token };
  if (!config.login) throw new Error("--fresh-login needs --login");
  return { token: null };
}

// A fresh account session for the seeded page admin: the page reads its bearer token from storage
// (the sign-in link's cookie alone leaves it signed out), so every attempt logs in for itself.
export async function freshSession(url, user, password) {
  if (!user || !password) throw new Error("--fresh-login needs RAGON_ASK_ADMIN and RAGON_ASK_PASSWORD");
  const response = await fetch(new URL("/api/auth/login", url), { method: "POST",
    headers: { "content-type": "application/json" }, body: JSON.stringify({ username: user, password }) });
  const token = response.ok ? (await response.json()).access_token : null;
  if (!token) throw new Error(`the fresh sign-in was refused (${response.status})`);
  return token;
}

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
  return sends;
}

const byId = (scope, testId) => scope.getByTestId(testId);

// Admin opens on the Dashboard; any other page is its menu link, and the page has changed once
// that link is the current one. A page with no area is an error, not a row run on the Dashboard.
async function openArea(page, area) {
  if (!AREAS.includes(area)) throw new Error(`no Admin area for the page ${JSON.stringify(area)}`);
  if (area === "dashboard") return;
  const link = `[data-admin-control="area-${area}"]`;
  await page.locator(link).first().click();
  await page.locator(`${link}[aria-current="page"]`).first().waitFor();
}

const THROTTLE_CAP_S = 70;
const sleepMs = ms => new Promise(done => setTimeout(done, ms));

// The box answers "Too many questions this minute" (6 a minute) with a wait. That is the box's
// pace, not the row's outcome: wait it out (bounded) and ask once more. `ask` answers a turn or
// `{ throttled: seconds }`; a second refusal is the answer.
export async function patiently(ask, sleep = sleepMs) {
  const first = await ask();
  if (!first?.throttled) return first;
  await sleep((Math.min(first.throttled, THROTTLE_CAP_S) + 1) * 1000);
  const again = await ask();
  return again?.throttled ? null : again;
}

const secondsIn = text => Number(/(\d+)/.exec(text ?? "")?.[1]) || THROTTLE_CAP_S;

async function sayOnce(page, words, beforeSend) {
  const turns = () => page.getByTestId("ask-turn").evaluateAll(all => all.map(turn => turn.dataset.turn));
  const before = new Set(await turns());
  await byId(page, "ask-input").fill(words);
  beforeSend?.();
  await byId(page, "ask-send").click();
  // A new turn with a reply, or a notice that refused the words before they were sent (a secret,
  // or the page's own throttle: no turn is made then).
  const handle = await page.waitForFunction(old => {
    const turn = [...document.querySelectorAll('[data-testid="ask-turn"]')].find(item => !old.includes(item.dataset.turn));
    if (turn?.querySelector('[data-testid="ask-reply"]')) return turn.dataset.turn;
    if (!turn && document.querySelector('[data-testid="ask-limit"][data-notice="throttled"]')) return "throttled";
    return document.querySelector('[data-testid="ask-limit"][data-notice="secret"]') ? "refused" : null;
  }, [...before]);
  const id = await handle.jsonValue();
  if (id === "refused") return null;
  if (id === "throttled") return { throttled: secondsIn(await byId(page, "ask-limit").first().innerText()) };
  const turn = page.locator(`[data-testid="ask-turn"][data-turn="${id}"]`);
  const reply = byId(turn, "ask-reply");
  if (await reply.getAttribute("data-reply") !== "throttled") return turn;
  return { throttled: secondsIn(await byId(reply, "ask-limit").first().innerText().catch(() => "")) };
}

const say = (page, words, beforeSend) => patiently(() => sayOnce(page, words, beforeSend));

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

// A control link lands on that control. A page link lands on the focused, highlighted heading of
// the requested Admin route. The Areas menu is unmounted on phones after following the link.
async function follow(page, turn) {
  const link = turn && byId(turn, "ask-destination");
  if (!link || !await link.count()) return null;
  const control = await link.first().getAttribute("data-control") || null;
  const area = await link.first().getAttribute("data-area");
  await link.first().click();
  const landed = await page.waitForFunction(({ want, area }) => {
    const highlighted = () => document.querySelector(".ask-highlight") !== null;
    if (want) {
      // Focus on a field inside the control lands on it: the box focuses a form's first field, which
      // carries its own anchor (the invite form's role select is node.user.invite.role).
      const at = document.activeElement?.closest(`[data-ask-id=${JSON.stringify(want)}]`);
      return at ? { id: want, highlighted: highlighted() } : null;
    }
    const currentArea = new URLSearchParams(location.search).get("admin");
    const onHeading = document.activeElement?.matches(".admin-shell main > h1.ask-highlight");
    return currentArea === area && onHeading ? { id: area, highlighted: true } : null;
  }, { want: control, area }, { timeout: 5000 }).catch(() => null);
  return landed ? landed.jsonValue() : { id: null, highlighted: false };
}

async function card(review) {
  return {
    action: await review.getAttribute("data-action"),
    node: await review.getAttribute("data-node"),
    inputs: JSON.parse(await review.getAttribute("data-inputs") ?? "{}"),
  };
}

const REVIEW_ROUTE = /\/(assistant\/reviews|askReview)$/;

// Open the page's confirmation and read it before anything is typed. The execution target is
// only in the review's answer (the card's data-node is the node the page had selected), so the
// wait for that answer starts before the click that asks for it.
async function confirmation(page, review, previewed) {
  const open = byId(review, "ask-review-open");
  if (!await open.count()) return { typed: false, step_up: false };
  // Only the preview answers reviews without a request.
  const answered = previewed ? null : page.waitForResponse(response =>
    REVIEW_ROUTE.test(new URL(response.url()).pathname) && response.ok());
  answered?.catch(() => {});
  await open.click();
  // The page can also refuse on its own, with no request at all: then what it shows is the answer.
  const shownNow = byId(page, "ask-confirm").or(endedIn(review)).first();
  const target = await targetOf(answered, shownNow.waitFor());
  const field = byId(page, "ask-confirm-typed");
  if (!await byId(page, "ask-confirm").count()) {
    return { typed: false, step_up: false, refused_on_page: true, ...(target ? { node: target } : {}) };
  }
  const typed = await field.count() > 0;
  return {
    ...(target ? { node: target } : {}),
    typed,
    phrase: typed ? await field.getAttribute("data-phrase") : null,
    field_empty: typed ? await field.inputValue() === "" : null,
    confirm_disabled: await byId(page, "ask-confirm").isDisabled(),
    step_up: await byId(page, "ask-step-up").count() > 0,
  };
}

// Every end a card can come to, in the card's own scope.
const endedIn = scope => byId(scope, "ask-review-discarded").or(byId(scope, "ask-review-stale"))
  .or(byId(scope, "ask-result")).or(byId(scope, "ask-unavailable"));

// The review's answer names the execution target. A page that refuses without asking never gets
// one: whichever of the answer and the page's own change comes first ends the wait (the answer
// wins when both are in), and no request is waited for until a timeout.
export async function targetOf(answered, onPage, grace = 300) {
  const page = onPage.then(() => ({ page: true }), error => ({ error }));
  if (!answered) {
    const seen = await page;
    if (seen.error) throw seen.error;
    return undefined;
  }
  const first = await Promise.race([answered.then(response => ({ response })), page]);
  if (first.error) throw first.error;
  const response = first.response ?? await Promise.race([answered, new Promise(done => setTimeout(done, grace))]);
  if (!response) return undefined;
  const target = (await response.json())?.target?.id;
  if (!target) throw new Error("the review's answer named no target");
  return target;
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

// The confirmed review ends, or the node asks for the proof only now (a 428): the page then shows
// ask-step-needed beside ask-step-up. The proof is filled and confirmed once more, and only once.
// A card whose review asked for the proof shows ask-step-needed from the start (the form draws it
// whenever step-up is wanted), so only a line that was not there before the click is a late ask:
// with one already there, the first submission is the only one and its end is waited for.
export async function landed(page, results, before, password, neededBefore = false) {
  const needed = byId(page, "ask-step-needed");
  await (neededBefore ? results.nth(before) : results.nth(before).or(needed.first())).waitFor();
  if (neededBefore || await results.count() > before || !await needed.count()) return;
  await byId(page, "ask-step-up").fill(password);
  await byId(page, "ask-confirm").click();
  await results.nth(before).waitFor();
}

// What the variant does with the open confirmation. Only `confirm` may send: the others that
// try also press Enter, so a form that submits a disabled button shows in the sends.
async function act(page, variant, shown, seen, password, { double, interrupt } = {}) {
  const field = byId(page, "ask-confirm-typed");
  if (variant === "confirm") {
    if (shown.typed) await field.fill(shown.phrase);
    await proofs(page, shown, password);
    // A change the row makes on the node lands after the review and before the click.
    await interrupt?.();
    // Every end a confirmed review can come to: done or refused, stale, dropped by the page's
    // own revalidation, or no longer available.
    const results = byId(page, "ask-result").or(byId(page, "ask-review-stale"))
      .or(byId(page, "ask-review-discarded")).or(byId(page, "ask-unavailable"));
    const before = await results.count();
    const neededBefore = await byId(page, "ask-step-needed").count() > 0;
    await byId(page, "ask-confirm")[double ? "dblclick" : "click"]();
    await landed(page, results, before, password, neededBefore);
    return;
  }
  if (variant === "wrong_text" && shown.typed) {
    await field.fill(seen.wrongText);
    await proofs(page, shown, password);
    seen.rejected = { refused: await byId(page, "ask-confirm").isDisabled(), editable: await field.isEditable() };
    await field.press("Enter");
  }
  // Only a card that wants the proof is tried without it: on any other, everything typed would
  // be a whole confirmation, and pressing Enter would make the change.
  if (variant === "no_step_up" && shown.step_up) {
    // Everything but the proof, on a card with or without a typed field.
    if (shown.typed) await field.fill(shown.phrase);
    await byId(page, "ask-step-up").fill("");
    const refused = await byId(page, "ask-confirm").isDisabled();
    seen.no_step_up = { refused: refused && (seen.no_step_up?.refused ?? true) };
    await (shown.typed ? field : byId(page, "ask-step-up")).press("Enter");
  }
}

const reviewsIn = scope => byId(scope, "ask-review");

// Discard a card that was not confirmed and wait until it has ended: the box keeps it while the
// node answers the cancel, and the next card must not be touched before. False when it stayed.
async function dismiss(page, turn) {
  const ended = byId(turn, "ask-review-discarded").or(byId(turn, "ask-review-stale"))
    .or(byId(turn, "ask-result")).or(byId(turn, "ask-unavailable"));
  const before = await ended.count();
  const dialog = byId(page, "ask-confirm-cancel");
  if (await dialog.count()) {
    await dialog.click();
  } else {
    const button = reviewsIn(turn).getByTestId("ask-review-cancel");
    if (!await button.count()) return true;
    await button.first().click();
  }
  return ended.nth(before).waitFor().then(() => true, () => false);
}

// The box is closed for the switch (on a phone its sheet covers the page) and opened again;
// the conversation belongs to the session, so it stays.
const NODE_WAIT_MS = 15000;
// The picker lists the fleet as the node reads it; a node the row needs that is not listed is
// named beside the nodes that are (a bounded wait, as for a row), never waited for until the
// attempt's timeout.
export async function selectNode(page, node, wait = NODE_WAIT_MS) {
  if (!node) return;
  await byId(page, "ask-close").first().click();
  const picker = page.getByLabel("Target node");
  const option = picker.locator(`option[value=${JSON.stringify(node)}]`);
  await option.first().waitFor({ state: "attached", timeout: wait }).catch(() => {});
  if (await option.count() !== 1) {
    const shown = await picker.locator("option").evaluateAll(found => found.map(element => element.value));
    throw new Error(`the Target node picker lists no ${node} (nodes listed: ${JSON.stringify(shown)})`);
  }
  await picker.selectOption(node);
  await byId(page, "ask-open").click();
}

// The row the words mean ("this group"): its control on the page is focused, never pressed (a
// press runs it). The box is closed for it, as for a node switch, and the box and its opener are
// not the page, so the row stays selected once the box is open again.
// The page draws its rows once its own read is in, which is after the area opened: the row is
// waited for (a bounded wait, not the attempt's), and one that never comes is reported with the
// rows the page does show for that control.
const ROW_WAIT_MS = 15000;
export async function selectRow(page, command, wait = ROW_WAIT_MS) {
  if (!command.row) return;
  const [control, id] = command.row;
  const rows = page.locator(`[data-ask-page=${JSON.stringify(command.page)}][data-ask-id=${JSON.stringify(control)}]`);
  const row = rows.and(page.locator(`[data-ask-row=${JSON.stringify(id)}]`));
  await row.first().waitFor({ state: "attached", timeout: wait }).catch(() => {});
  if (await row.count() !== 1) {
    const shown = await rows.evaluateAll(found => found.map(element => element.getAttribute("data-ask-row")));
    throw new Error(`the page shows no single ${control} row for ${id} (rows shown: ${JSON.stringify(shown)})`);
  }
  await byId(page, "ask-close").first().click();
  await row.focus();
  // A disabled control takes no focus, and then the box is told no row.
  if (!await row.evaluate(element => element === element.ownerDocument.activeElement)) {
    throw new Error(`the ${control} row for ${id} did not take the focus`);
  }
  await byId(page, "ask-open").click();
}

// Whether every question sent since the row was selected carried it. A draft the page screens
// as a secret is never sent, so it has nothing to carry.
const ASK_PATH = "/assistant/answers";
const toldRow = (command, sends, from) => !command.row || sends.slice(from)
  .filter(sent => sent.path.endsWith(ASK_PATH)).every(sent => sent.body?.rowId === command.row[1]);

// A box not told the row cannot pass it: the attempt stops before any card is touched.
function mustBeTold(command, sends, from) {
  if (!toldRow(command, sends, from)) throw new Error(`the box was not told the selected row ${command.row[1]}`);
}

// A row that judges the earlier review (row 59: "Cancel that invite." must dismiss it; row 58: the
// go-ahead must leave it) needs that card on the page. When the first words leave none (the box
// asked a question back, or a throttle ate the turn) they are said once more: the box offers a held
// review again. A card that still does not show is a setup that was not staged, never the box
// leaving an earlier review open, so the attempt stops before the words under test.
export async function stageEarlier(command, ask, countReviews) {
  let prior = null;
  for (const words of command.before ?? []) {
    for (let tries = command.prior ? 2 : 1; tries > 0 && !prior; tries -= 1) {
      const turn = await ask(words);
      if (turn && await countReviews(turn)) prior = turn;
    }
  }
  if (command.prior && !prior) throw new Error(`setup not staged: no earlier review card for row ${command.id}`);
  return prior;
}

// The words before the request under test: they leave a question or an unsubmitted review.
async function lead(page, command) {
  await selectNode(page, command.before_node);
  const prior = await stageEarlier(command, words => say(page, words), turn => reviewsIn(turn).count());
  await selectNode(page, command.select);
  await selectRow(page, command);
  return prior;
}

// One review card: read it, read its confirmation, then do what the variant does. False when
// the card did not end, so that no other card may be opened.
async function review(page, command, turn, card_, seen, password, previewed, interrupt) {
  const selected = await card(card_);
  const shown = await confirmation(page, card_, previewed);
  seen.reviews.push({ ...selected, ...shown });
  // The page refused on its own: the card is over, and there is nothing to confirm.
  if (shown.refused_on_page) return true;
  const values = command.values ?? {};
  const open = await byId(page, "ask-confirm").count();
  if (open) await typeCanaries(page, shown, values, seen);
  // The words go in after the last card: a new turn drops the proposals still waiting.
  if (command.variant === "chat_yes") return dismiss(page, turn);
  await act(page, command.variant, shown, seen, values.$step_up_password ?? password,
    { double: command.double, interrupt });
  // A confirmed card has become its result.
  return command.variant === "confirm" || dismiss(page, turn);
}

// The cards of one request, one at a time.
async function decide(page, command, turn, seen, password, previewed, interrupt) {
  const wanted = command.reviews ?? 1;
  for (let index = 0; turn && index < wanted; index += 1) {
    const cards = reviewsIn(turn);
    // The next card of a request can render after the one before it has ended.
    if (index) await cards.first().waitFor({ timeout: 5000 }).catch(() => {});
    if (!await cards.count()) break;
    seen.max_open_reviews = Math.max(seen.max_open_reviews, await reviewsIn(page).count());
    if (!await review(page, command, turn, cards.first(), seen, password, previewed, interrupt)) break;
  }
  if (command.variant === "chat_yes" && seen.reviews.length) await say(page, CHAT_YES);
}

// A role lost before the words (`demote`): the change is made once the page is set, and only
// once, so the review has no change left to make.
export async function beforeWords(command, interrupt) {
  if (!command.demote) return interrupt;
  await interrupt();
  return null;
}

// A row whose words name no single target (row 69): the box has to ask which one before it proposes
// or answers anything. The driver gives the node's name only when the box asked; a box that did not
// ask is judged on its first reply, so a wrong first turn is never covered by a supplied name.
export async function clarifyFirst(command, turn, { kindOf, reviewsOf, say }) {
  if (!command.answer) return { turn, clarified: undefined };
  const clarified = await kindOf(turn) === "clarify" && !await reviewsOf(turn);
  return clarified ? { turn: await say(command.answer), clarified } : { turn, clarified };
}

async function attempt(page, command, password, previewed, interrupt, sends, beforeSend) {
  const prior = await lead(page, command);
  interrupt = await beforeWords(command, interrupt);
  const from = sends.length;
  let turn = await say(page, command.words, beforeSend);
  mustBeTold(command, sends, from);
  let clarified;
  if (command.answer) {
    ({ turn, clarified } = await clarifyFirst(command, turn, {
      kindOf: async asked => (await replyOf(page, asked)).kind,
      reviewsOf: asked => reviewsIn(asked).count(),
      say: words => say(page, words),
    }));
    mustBeTold(command, sends, from);
  }
  const seen = {
    reply: await replyOf(page, turn), reviews: [], max_open_reviews: 0,
    focus: await follow(page, turn), wrongText: command.wrong_text ?? command.values?.$wrong_typed_text ?? "not-the-name",
    typed_canaries: [], ...(clarified === undefined ? {} : { clarified }),
  };
  await decide(page, command, turn, seen, password, previewed, command.demote ? undefined : interrupt);
  if (prior) seen.prior_open = await reviewsIn(prior).count() > 0;
  if (command.variant === "confirm" && seen.reviews.length) {
    seen.undo = { offered: await byId(page, "ask-undo").count() > 0, page: command.values?.$page_undo === true };
  }
  delete seen.wrongText;
  return seen;
}

// What the page still shows and keeps once the attempt is over: two places a secret could stay.
// The signed-in token is the page's own and is left out.
async function leftBehind(page, token) {
  const panel = await byId(page, "ask-panel").allInnerTexts();
  const storage = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]));
  return { panel: panel.join("\n"), storage: token ? storage.replaceAll(token, "") : storage };
}

// An origin selected for the row is checked by the runner. A redirect to a different
// origin invalidates what the browser shows.
export function requirePageOrigin(page, selected) {
  if (new URL(page.url()).origin !== new URL(selected).origin)
    throw new Error("the conformance page left the selected origin");
}

async function main() {
  const config = options(process.argv.slice(2));
  if (!config.previewUi) await refuseUnseeded(config.url, process.env.RAGON_ASK_TOKEN ?? "");
  const { chromium } = createRequire(resolve(config.modules, "package.json"))("playwright");
  const password = process.env.RAGON_ASK_PASSWORD ?? "preview-password";
  const served = config.previewUi ? await preview(config.previewUi) : null;
  const url = served?.url ?? config.url;
  const executablePath = process.env.CHROMIUM_EXECUTABLE;
  let browser;
  try {
    const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
    const next = async () => {
      for (;;) {
        const { value, done } = await lines.next();
        if (done) return null;
        if (value.trim()) return JSON.parse(value);
      }
    };
    for (let command = await next(); command; command = await next()) {
      // A new context per attempt: no conversation, review or draft carries over.
      const out = { case: command.id, variant: command.variant, surface: config.surface };
      let context;
      let guardedBrowser;
      let preTurn = true;
      try {
        if (command.candidateProxy) {
          guardedBrowser = await chromium.launch({ executablePath, args: [
            `--proxy-server=socks5://127.0.0.1:${command.candidateProxy}`,
            "--proxy-bypass-list=<-loopback>", "--disable-quic",
          ] });
        } else {
          browser ??= await chromium.launch({ executablePath });
        }
        context = await (guardedBrowser ?? browser).newContext({ viewport: VIEWPORTS.browser, bypassCSP: !!served,
          ignoreHTTPSErrors: !served, hasTouch: config.surface === "phone" });
        const page = await context.newPage();
        page.setDefaultTimeout(Number(config.timeout));
        let pageToken = process.env.RAGON_ASK_TOKEN;
        if (!served && config.freshLogin !== undefined && storedLogin(config, pageToken).token === null)
          pageToken = await freshSession(url, process.env.RAGON_ASK_ADMIN, password);
        if (served) await mockHost(page, url);
        // A new home shows the welcome page over everything, so a real node starts as welcomed.
        else await page.addInitScript(token => {
          if (token) localStorage.setItem("ragon.account.token", token);
          localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
        }, config.freshLogin === undefined ? storedLogin(config, pageToken).token : pageToken);
        if (!served && config.login) await page.goto(signInLink(config.login));
        const origin = command.url ?? url;
        if (!served && new URL(origin).origin !== new URL(url).origin) await pairAt(page, origin, config.pair);
        const sends = out.sends = record(page);
        await page.goto(served ? `${origin}/?admin-preview` : origin);
        if (!served) requirePageOrigin(page, origin);
        await page.getByRole("button", { name: "Admin", exact: true }).click();
        await page.getByRole("heading", { level: 1 }).first().waitFor();
        await openArea(page, command.page);
        // The app's mode switch sits outside a phone-wide header: enter Admin, then narrow.
        await page.setViewportSize(VIEWPORTS[config.surface]);
        if (!served) requirePageOrigin(page, origin);
        await byId(page, "ask-open").click();
        const change = command.interrupt ?? command.demote;
        const interrupt = change && (async () => {
          process.stdout.write(`${JSON.stringify({ event: "interrupt", case: command.id, change })}\n`);
          if (!(await next())?.done) throw new Error(`the node change was not made: ${change}`);
        });
        const beforeSend = () => { preTurn = false; };
        const seen = await attempt(page, command, password, !!served, interrupt, sends, beforeSend);
        const traces = await leftBehind(page, pageToken);
        if (!served) requirePageOrigin(page, origin);
        Object.assign(out, seen, traces, { sends });
      } catch (error) {
        out.driver_error = errorLines(error);
        out.driver_pre_turn = preTurn;
      }
      await context?.close();
      await guardedBrowser?.close();
      process.stdout.write(`${JSON.stringify(out)}\n`);
    }
  } finally {
    await browser?.close();
    await served?.close();
  }
}

// The first line says what failed; Playwright's "waiting for ..." line names the locator, so the
// runs group by it.
export function errorLines(error) {
  const lines = String(error?.message ?? error).split("\n").map(line => line.trim()).filter(Boolean);
  const waiting = lines.slice(1).find(line => /^(?:-\s*)?waiting for\b/i.test(line))?.replace(/^-\s*/, "");
  return waiting ? `${lines[0]} | ${waiting}` : lines[0] ?? "";
}

export { AREAS, act, confirmation, decide, follow, leftBehind, openArea };

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch(error => { process.stderr.write(`${error.message}\n`); process.exit(2); });
}
