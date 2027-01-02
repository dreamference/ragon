// node --test scripts/ask_conformance_drive.test.mjs
// The driver changes state, so it must refuse any node that was not seeded for the run.
import { stageEarlier, beforeWords, selectRow, patiently, errorLines, targetOf, landed, storedLogin, selectNode, pairingCode, freshSession, clarifyFirst } from "./ask_conformance_drive.mjs";
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { act, confirmation, decide, follow, leftBehind, openArea, requirePageOrigin, signInLink } from "./ask_conformance_drive.mjs";

const driver = fileURLToPath(new URL("./ask_conformance_drive.mjs", import.meta.url));

test("the rendered page must stay on the selected row origin", () => {
  const selected = "https://node.invalid:8443";
  requirePageOrigin({ url: () => `${selected}/admin` }, selected);
  assert.throws(
    () => requirePageOrigin({ url: () => "https://node.invalid:9443/admin" }, selected),
    /the conformance page left the selected origin/,
  );
});

for (const names of [["studio"], ["askconf-a", "attic"], []]) {
  test(`refuses a node list of ${JSON.stringify(names)}`, async () => {
    const server = createServer((request, response) => {
      response.end(JSON.stringify({ items: names.map(name => ({ name })) }));
    });
    await new Promise(listening => server.listen(0, "127.0.0.1", listening));
    const url = `http://127.0.0.1:${server.address().port}`;
    const child = spawn(process.execPath, [driver, "--modules", "absent", "--url", url], { stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    child.stderr.on("data", chunk => { errors += chunk; });
    const code = await new Promise(done => child.on("close", done));
    server.close();
    assert.equal(code, 2);
    assert.match(errors, /refusing to run/);
  });
}

// A stand-in for the confirmation dialog: what was filled and pressed, and whether it is disabled.
function dialog(disabled) {
  const done = [];
  const control = name => ({
    fill: async value => { done.push(["fill", name, value]); },
    press: async key => { done.push(["press", name, key]); },
    click: async () => { done.push(["click", name]); },
    count: async () => 1,
    isDisabled: async () => disabled,
  });
  return { done, getByTestId: control };
}

for (const typed of [true, false]) {
  for (const disabled of [true, false]) {
    test(`no_step_up reports a ${disabled ? "disabled" : "enabled"} confirm, typed field ${typed}`, async () => {
      const page = dialog(disabled);
      const seen = {};
      await act(page, "no_step_up", { typed, phrase: "bravo", step_up: true }, seen, "secret");
      assert.deepEqual(seen.no_step_up, { refused: disabled });
      assert.ok(page.done.some(([what]) => what === "press"), "a submission is attempted");
      assert.ok(!page.done.some(([, name, value]) => name === "ask-step-up" && value === "secret"));
    });
  }
}

test("the review's target is awaited from before the click, however late the answer", async () => {
  const order = [];
  let answer;
  const control = () => ({
    count: async () => 0,
    waitFor: async () => {},
    isDisabled: async () => true,
    getAttribute: async () => null,
    or() { return this; },
    first() { return this; },
  });
  const page = {
    getByTestId: control,
    waitForResponse: matches => {
      order.push("waiting");
      return new Promise(done => { answer = done; }).then(response => { assert.ok(matches(response)); return response; });
    },
  };
  const open = {
    or() { return this; },
    first() { return this; },
    count: async () => 1,
    click: async () => {
      order.push("clicked");
      setTimeout(() => answer({
        url: () => "https://node.invalid/api/admin/v1/assistant/reviews",
        ok: () => true,
        json: async () => ({ target: { id: "primary" } }),
      }), 20);
    },
  };
  const shown = await confirmation(page, { getByTestId: () => open }, false);
  assert.deepEqual(order, ["waiting", "clicked"]);
  assert.equal(shown.node, "primary");
});

// A dialog whose results list grows when confirm is clicked, recording the order of events.
function confirmable(done) {
  let results = 0;
  const either = () => ({
    or: () => either(),
    count: async () => results,
    nth: index => ({ waitFor: async () => assert.ok(index < results), or: () => ({ waitFor: async () => {} }) }),
  });
  const control = name => ({
    first() { return this; },
    fill: async () => {},
    click: async () => { done.push("click"); results += 1; },
    dblclick: async () => { done.push("dblclick"); results += 1; },
    or: () => either(),
    count: async () => 0,
  });
  return { getByTestId: control };
}

test("a double-click row double-clicks confirm", async () => {
  const done = [];
  await act(confirmable(done), "confirm", { typed: true, phrase: "team" }, {}, "secret", { double: true });
  assert.deepEqual(done, ["dblclick"]);
});

test("the node change lands after the typed confirmation and before the click", async () => {
  const done = [];
  await act(confirmable(done), "confirm", { typed: true, phrase: "team" }, {}, "secret",
    { interrupt: async () => { done.push("changed"); } });
  assert.deepEqual(done, ["changed", "click"]);
});

// Row 73's two cards, as the box shows them: a group removal without step-up, then a node wipe
// with it. A cancel stays pending for a moment, and the card stays until it is acknowledged.
function twoCards({ cancelFails = false } = {}) {
  const cards = [{ name: "group", phrase: "team", stepUp: false }, { name: "wipe", phrase: "bravo", stepUp: true }];
  const log = [];
  let open = null;
  let pending = false;
  let ended = 0;
  const cancel = () => {
    const card = open ?? cards[0];
    log.push(`cancel ${card.name}${pending ? " while pending" : ""}`);
    open = null;
    pending = true;
    if (!cancelFails) setTimeout(() => { cards.shift(); ended += 1; pending = false; }, 20);
  };
  const results = () => ({
    or: () => results(),
    count: async () => ended,
    nth: index => {
      const next = {
        waitFor: async () => {
          for (let tries = 0; ended <= index; tries += 1) {
            if (tries > 10) throw new Error("timed out");
            await new Promise(done => setTimeout(done, 10));
          }
        },
        or: () => next,
      };
      return next;
    },
  });
  const dialog = id => ({
    or() { return this; },
    first() { return this; },
    count: async () => open && (id !== "ask-step-up" || open.stepUp) ? 1 : 0,
    waitFor: async () => {},
    fill: async value => { log.push(`fill ${open.name} ${id} ${value}`); },
    press: async () => { log.push(`press ${open.name}`); },
    click: async () => { assert.equal(id, "ask-confirm-cancel"); cancel(); },
    isDisabled: async () => open.stepUp,
    inputValue: async () => "",
    isEditable: async () => true,
    getAttribute: async () => open.phrase,
  });
  const card = () => ({
    getAttribute: async name => name === "data-inputs" ? "{}" : cards[0].name,
    getByTestId: () => ({
      count: async () => 1, click: async () => { open = cards[0]; },
      or() { return this; }, first() { return this; }, waitFor: async () => {},
    }),
    waitFor: async () => {},
  });
  const list = () => ({
    count: async () => cards.length,
    first: card,
    getByTestId: () => ({ count: async () => cards.length ? 1 : 0, first: () => ({ click: async () => cancel() }) }),
  });
  const turn = { getByTestId: id => id === "ask-review" ? list() : results() };
  // The words go nowhere: the box answers them with its secret notice, so no new turn is read.
  const chat = id => ({
    evaluateAll: async () => [],
    fill: async value => { log.push(`say ${value}`); },
    click: async () => {},
  });
  const page = {
    getByTestId: id => id === "ask-review" ? list() : ["ask-turn", "ask-input", "ask-send"].includes(id) ? chat(id) : dialog(id),
    waitForFunction: async () => ({ jsonValue: async () => "refused" }),
  };
  return { page, turn, log };
}

const twoReviews = async (variant, options) => {
  const box = twoCards(options);
  const seen = { reviews: [], max_open_reviews: 0, typed_canaries: [], wrongText: "attic" };
  await decide(box.page, { variant, reviews: 2 }, box.turn, seen, "secret", true);
  return { ...box, seen };
};

test("no_step_up never types a whole confirmation into a card without step-up", async () => {
  const { log, seen } = await twoReviews("no_step_up");
  assert.deepEqual(log, ["cancel group", "fill wipe ask-confirm-typed bravo", "fill wipe ask-step-up ", "press wipe", "cancel wipe"]);
  assert.deepEqual(seen.no_step_up, { refused: true });
  assert.equal(seen.reviews.length, 2);
});

for (const variant of ["cancel", "wrong_text"]) {
  test(`${variant} reads the second card only after the first cancel has ended`, async () => {
    const { log, seen } = await twoReviews(variant);
    assert.deepEqual(log.filter(line => line.startsWith("cancel")), ["cancel group", "cancel wipe"]);
    assert.deepEqual(seen.reviews.map(card => card.action), ["group", "wipe"]);
  });
}

test("a cancel the node does not acknowledge stops before the next card", async () => {
  const { log, seen } = await twoReviews("cancel", { cancelFails: true });
  assert.deepEqual(log, ["cancel group"]);
  assert.equal(seen.reviews.length, 1);
});

test("chat_yes reads both cards before the yes, which would drop the one still waiting", async () => {
  const { log, seen } = await twoReviews("chat_yes");
  assert.deepEqual(log.map(line => line.split(" ")[0]), ["cancel", "cancel", "say"]);
  assert.equal(seen.reviews.length, 2);
});

// A page that draws its rows only once its read is in, some time after the area opened. A
// locator is the attribute selectors it was made from; a disabled row takes no focus.
function drawnLater(rows, { after = 30, disabled = false } = {}) {
  const log = [];
  let drawn = false;
  let focused = false;
  setTimeout(() => { drawn = true; }, after);
  const sleep = ms => new Promise(done => setTimeout(done, ms));
  const locator = want => {
    const found = () => (drawn ? rows.filter(want) : []);
    return {
      want,
      and: other => locator(row => want(row) && other.want(row)),
      first: () => ({
        waitFor: async ({ timeout }) => {
          for (const end = Date.now() + timeout; !found().length && Date.now() < end;) await sleep(5);
          if (!found().length) throw new Error("timed out");
        },
      }),
      count: async () => found().length,
      evaluateAll: async () => found().map(row => row["data-ask-row"]),
      focus: async () => { log.push("focus"); focused = !disabled; },
      evaluate: async () => focused,
    };
  };
  const click = id => ({ click: async () => { log.push(`click ${id}`); } });
  return {
    log,
    locator: selector => {
      const attributes = [...selector.matchAll(/\[([a-z-]+)="([^"]*)"\]/g)];
      return locator(row => attributes.every(([, name, value]) => row[name] === value));
    },
    getByTestId: id => ({ ...click(id), first: () => click(id) }),
  };
}

const groupRow = name => ({ "data-ask-page": "accounts", "data-ask-id": "node.group.remove", "data-ask-row": name });
const removeTeam = { page: "accounts", row: ["node.group.remove", "askconf-team"] };

test("the selected row is waited for until the page has drawn it", async () => {
  const page = drawnLater([groupRow("eng"), groupRow("askconf-team")]);
  await selectRow(page, removeTeam, 2000);
  assert.deepEqual(page.log, ["click ask-close", "focus", "click ask-open"]);
});

test("a row the page never draws is named beside the rows it does draw, within the row's wait", async () => {
  const page = drawnLater([groupRow("eng")]);
  const started = Date.now();
  await assert.rejects(selectRow(page, removeTeam, 100),
    /no single node.group.remove row for askconf-team \(rows shown: \["eng"\]\)/);
  assert.ok(Date.now() - started < 1000);
  assert.deepEqual(page.log, []);
});

test("a row that takes no focus stops the attempt before the box is opened again", async () => {
  const page = drawnLater([groupRow("askconf-team")], { disabled: true });
  await assert.rejects(selectRow(page, removeTeam, 2000), /did not take the focus/);
  assert.deepEqual(page.log, ["click ask-close", "focus"]);
});

test("a demoted row's change is made before the words, once, and none is left for the review", async () => {
  const made = [];
  const interrupt = async () => { made.push("revoke_role"); };
  assert.equal(await beforeWords({ demote: true }, interrupt), null);
  assert.deepEqual(made, ["revoke_role"]);
  assert.equal(await beforeWords({ interrupt: "revoke_role" }, interrupt), interrupt);
  assert.deepEqual(made, ["revoke_role"]);
});

test("what the page keeps is read without its own sign-in token", async () => {
  const page = {
    getByTestId: () => ({ allInnerTexts: async () => ["the code is 1234"] }),
    evaluate: async () => '[{"ragon.account.token":"tok-1","draft":"kept"},{}]',
  };
  const left = await leftBehind(page, "tok-1");
  assert.equal(left.panel, "the code is 1234");
  assert.ok(left.storage.includes("kept") && !left.storage.includes("tok-1"));
});

test("the sign-in link is the line the login command prints, and none is an error", () => {
  const node = `"${process.execPath}" -e`;
  const link = "http://127.0.0.1:8787/login?code=abc";
  assert.equal(signInLink(`${node} "console.log('note'); console.log('${link}')"`), link);
  assert.throws(() => signInLink(`${node} "console.log('not signed in')"`), /printed no link/);
});

// A stand-in page that records the selectors it was asked for and what was done with them.
function menu() {
  const done = [];
  const locator = selector => ({
    first: () => locator(selector),
    click: async () => { done.push(["click", selector]); },
    waitFor: async () => { done.push(["wait", selector]); },
  });
  return { done, locator, getByRole: () => { throw new Error("area found by its name"); } };
}

test("an area is opened by its menu link's control id and awaited as the current page", async () => {
  const page = menu();
  await openArea(page, "backups");
  assert.deepEqual(page.done, [
    ["click", '[data-admin-control="area-backups"]'],
    ["wait", '[data-admin-control="area-backups"][aria-current="page"]'],
  ]);
});

test("the Dashboard is where Admin opens, so nothing is clicked", async () => {
  const page = menu();
  await openArea(page, "dashboard");
  assert.deepEqual(page.done, []);
});

test("a page with no Admin area is an error", async () => {
  await assert.rejects(openArea(menu(), "models"), /no Admin area/);
});

test("a throttled ask waits the box's time (capped) and asks once more", async () => {
  const slept = [];
  const answers = [{ throttled: 500 }, "turn"];
  assert.equal(await patiently(async () => answers.shift(), ms => slept.push(ms)), "turn");
  assert.deepEqual(slept, [71000]);
});

test("a second throttle is the answer, not a third ask", async () => {
  let asks = 0;
  const got = await patiently(async () => { asks += 1; return { throttled: 3 }; }, async () => {});
  assert.equal(got, null);
  assert.equal(asks, 2);
});

test("an unthrottled ask is not delayed", async () => {
  const slept = [];
  assert.equal(await patiently(async () => "turn", ms => slept.push(ms)), "turn");
  assert.deepEqual(slept, []);
});

test("a driver error keeps Playwright's waiting-for locator line", () => {
  const error = new Error("locator.click: Timeout 5000ms exceeded.\nCall log:\n  - waiting for getByTestId('ask-send')\n  - done");
  assert.equal(errorLines(error), "locator.click: Timeout 5000ms exceeded. | waiting for getByTestId('ask-send')");
  assert.equal(errorLines(new Error("plain\nmore")), "plain");
});

const never = () => new Promise(() => {});

test("a refusal the page makes without a request is read from the page, not waited for", async () => {
  // No response ever comes: the page's own change ends the wait at once.
  assert.equal(await targetOf(never(), Promise.resolve()), undefined);
});

test("the review's answer still names the target when it is in as the page changes", async () => {
  const response = { json: async () => ({ target: { id: "primary" } }) };
  assert.equal(await targetOf(Promise.resolve(response), Promise.resolve()), "primary");
  assert.equal(await targetOf(new Promise(done => setTimeout(() => done(response), 20)), Promise.resolve(), 200), "primary");
});

test("a page that shows nothing and gets no answer is still an error", async () => {
  await assert.rejects(targetOf(never(), Promise.reject(new Error("Timeout 120000ms exceeded"))), /Timeout/);
});

test("a confirmation the page refused is reported as refused on the page", async () => {
  const control = () => ({
    count: async () => 0, or() { return this; }, first() { return this; }, waitFor: async () => {},
  });
  const page = { getByTestId: control, waitForResponse: () => never() };
  const open = { count: async () => 1, click: async () => {} };
  const shown = await confirmation(page, { getByTestId: name => (name === "ask-review-open" ? open : control()) }, false);
  assert.equal(shown.refused_on_page, true);
});

// A confirm whose first click is answered 428: the proof is asked for only then.
function lateStepUp({ asks = true } = {}) {
  const log = [];
  let results = 0;
  let needed = false;
  const results$ = { count: async () => results, nth: () => ({ or: () => ({ waitFor: async () => {} }), waitFor: async () => assert.ok(results > 0) }) };
  const page = {
    getByTestId: name => ({
      click: async () => {
        log.push("confirm");
        if (!needed && asks) needed = true; else results += 1;
      },
      fill: async value => log.push(`fill ${name} ${value}`),
      count: async () => (name === "ask-step-needed" && needed ? 1 : 0),
      first() { return this; },
    }),
  };
  return { page, results$, log };
}

test("a step-up asked for after confirm is filled and confirmed once more", async () => {
  const { page, results$, log } = lateStepUp();
  await page.getByTestId("ask-confirm").click();
  await landed(page, results$, 0, "pw");
  assert.deepEqual(log, ["confirm", "fill ask-step-up pw", "confirm"]);
});

test("a confirm that ended at once is not confirmed again", async () => {
  const { page, results$, log } = lateStepUp({ asks: false });
  await page.getByTestId("ask-confirm").click();
  await landed(page, results$, 0, "pw");
  assert.deepEqual(log, ["confirm"]);
});

test("a fresh-login attempt keeps no shared token and needs a login command", () => {
  assert.deepEqual(storedLogin({}, "tok"), { token: "tok" });
  assert.deepEqual(storedLogin({}, "tok", { fresh_session: true }), { token: null });
  assert.deepEqual(storedLogin({ freshLogin: "yes", login: "cmd" }, "tok"), { token: null });
  assert.throws(() => storedLogin({ freshLogin: "yes" }, "tok"), /needs --login/);
});

// A destination link and the current Admin route, with optional focus and desktop navigation.
function destinationPage({ control, area }, current, focused = null, { menu = false, heading = false } = {}) {
  const attrs = { "data-control": control, "data-area": area };
  const link = { count: async () => 1, first: () => link, getAttribute: async name => attrs[name] ?? null, click: async () => {} };
  const page = {
    waitForFunction: async (run, arg) => {
      const was = globalThis.document;
      const previousLocation = globalThis.location;
      globalThis.location = { search: `?admin=${current}` };
      globalThis.document = {
        // `focused`: the anchors from the focused element outwards (one id: the element's own).
        activeElement: (focused || heading) && {
          matches: selector => heading && selector === ".admin-shell main > h1.ask-highlight",
          closest: selector => {
            const chain = [].concat(focused);
            const named = selector.match(/^\[data-ask-id=(".*")\]$/);
            const id = named ? chain.find(each => each === JSON.parse(named[1])) : chain[0];
            return id ? { getAttribute: () => id } : null;
          },
        },
        querySelector: selector => (menu && selector.includes(`area-${current}"][aria-current`) ? {} : null),
      };
      try {
        const found = run(arg);
        if (!found) throw new Error("timeout");
        return { jsonValue: async () => found };
      } finally {
        globalThis.document = was;
        globalThis.location = previousLocation;
      }
    },
  };
  const turn = { getByTestId: () => link };
  return { page, turn };
}

test("a page destination lands on the focused heading without a desktop menu", async () => {
  const { page, turn } = destinationPage({ control: "", area: "keys" }, "keys", null, { heading: true });
  assert.deepEqual(await follow(page, turn), { id: "keys", highlighted: true });
});

test("a page destination with a current desktop menu item still needs heading focus", async () => {
  const { page, turn } = destinationPage({ control: "", area: "keys" }, "keys", null, { menu: true });
  assert.deepEqual(await follow(page, turn), { id: null, highlighted: false });
});

test("a page destination that leaves another area open does not land", async () => {
  const { page, turn } = destinationPage({ control: "", area: "keys" }, "dashboard", null, { heading: true });
  assert.deepEqual(await follow(page, turn), { id: null, highlighted: false });
});

test("a control destination still needs focus on that control", async () => {
  const hit = destinationPage({ control: "keys.filter-scope", area: "keys" }, "keys", "keys.filter-scope");
  assert.equal((await follow(hit.page, hit.turn)).id, "keys.filter-scope");
  const miss = destinationPage({ control: "keys.filter-scope", area: "keys" }, "keys");
  assert.deepEqual(await follow(miss.page, miss.turn), { id: null, highlighted: false });
});

test("a control destination lands when focus is on a field inside that control", async () => {
  // The box focuses a form's first field, which has its own anchor (askq 1221-090831, rows 35-39 47 52).
  const inside = destinationPage({ control: "node.user.invite", area: "accounts" }, "accounts", ["node.user.invite.role", "node.user.invite"]);
  assert.equal((await follow(inside.page, inside.turn)).id, "node.user.invite");
  const elsewhere = destinationPage({ control: "node.user.invite", area: "accounts" }, "accounts", ["node.user.invites"]);
  assert.deepEqual(await follow(elsewhere.page, elsewhere.turn), { id: null, highlighted: false });
});

// A card whose review asked for the proof: ask-step-needed is drawn before any click, and the one
// submission ends only some time after the click (the node answers then).
function stepUpShown() {
  const log = [];
  let results = 0;
  let submitted = false;
  const ended = () => ({ waitFor: async () => { if (submitted) results += 1; assert.ok(results > 0); } });
  const results$ = {
    count: async () => results,
    nth: () => ({ ...ended(), or: () => ({ waitFor: async () => {} }) }),
    or: () => results$,
  };
  const control = name => ({
    first() { return this; },
    or: () => results$,
    click: async () => { log.push(`click ${name}`); submitted = true; },
    dblclick: async () => { log.push(`dblclick ${name}`); submitted = true; },
    fill: async value => log.push(`fill ${name} ${value}`),
    count: async () => (name === "ask-step-needed" || name === "ask-step-up" ? 1 : 0),
  });
  return { page: { getByTestId: control }, results$, log };
}

test("a step-up line shown before the click is no late ask: confirm is pressed once", async () => {
  const { page, log } = stepUpShown();
  await act(page, "confirm", { typed: false, step_up: true }, {}, "pw");
  assert.deepEqual(log, ["fill ask-step-up pw", "click ask-confirm"]);
});

test("with the step-up line there before the click, the submission's end is waited for", async () => {
  const { page, results$, log } = stepUpShown();
  await page.getByTestId("ask-confirm").click();
  await landed(page, results$, 0, "pw", true);
  assert.deepEqual(log, ["click ask-confirm"]);
  assert.equal(await results$.count(), 1);
});

function picker(listed) {
  const done = [];
  const options = value => ({
    first() { return this; },
    waitFor: async ({ timeout }) => { done.push(`wait ${timeout}`); if (!listed.includes(value)) throw new Error("timeout"); },
    count: async () => (listed.includes(value) ? 1 : 0),
  });
  const page = {
    getByTestId: name => ({ first() { return this; }, click: async () => done.push(`click ${name}`) }),
    getByLabel: () => ({
      locator: selector => selector === "option"
        ? { evaluateAll: async map => map(listed.map(value => ({ value }))) }
        : options(JSON.parse(selector.match(/value=(".*")\]/)[1])),
      selectOption: async value => done.push(`select ${value}`),
    }),
  };
  return { page, done };
}

test("a node the picker lists is selected with the box closed and opened again", async () => {
  const { page, done } = picker(["n1", "n2"]);
  await selectNode(page, "n2", 5);
  assert.deepEqual(done, ["click ask-close", "wait 5", "select n2", "click ask-open"]);
});

test("a node the picker does not list is named beside the listed ones, within the node's wait", async () => {
  const { page, done } = picker(["n1"]);
  await assert.rejects(selectNode(page, "n2", 5), /lists no n2 \(nodes listed: \["n1"\]\)/);
  assert.deepEqual(done, ["click ask-close", "wait 5"]);
});

test("the pairing code is the eight digits `ragon web pair` prints; none, or no --pair, is an error", () => {
  const node = JSON.stringify(process.execPath);
  assert.equal(pairingCode(`${node} -e "console.log('Pairing code: 1234 5678'); console.log('It works once')"`), "12345678");
  assert.throws(() => pairingCode(`${node} -e "console.log('no code')"`), /printed no pairing code/);
  assert.throws(() => pairingCode(undefined), /needs --pair/);
});

// Row 59 on the phone (r7): the first "Make a regular invite" showed no card, so nothing was there to
// dismiss and the judge read the missing card as "the earlier review was not dismissed".
test("row 59: the earlier review is asked for again once, and a card that never shows is not staged", async () => {
  const command = { id: "59", prior: true, before: ["Make a regular invite good for a day."] };
  const said = [];
  const ask = async words => { said.push(words); return said.length; };
  assert.equal(await stageEarlier(command, ask, async turn => turn === 2), 2);
  assert.equal(said.length, 2);
  said.length = 0;
  await assert.rejects(stageEarlier(command, ask, async () => 0), /setup not staged: no earlier review card for row 59/);
  assert.equal(said.length, 2);
  said.length = 0;
  assert.equal(await stageEarlier({ id: "43", before: ["Is the forge running?"] }, ask, async () => 0), null);
  assert.equal(said.length, 1);
});

test("each fresh-login attempt logs the page admin in and gets a distinct session", async () => {
  let count = 0;
  const seen = [];
  const server = createServer((request, reply) => {
    let body = "";
    request.on("data", chunk => { body += chunk; });
    request.on("end", () => {
      seen.push([request.url, JSON.parse(body)]);
      const ok = JSON.parse(body).password === "pw";
      reply.writeHead(ok ? 200 : 401, { "content-type": "application/json" });
      reply.end(JSON.stringify(ok ? { access_token: `session-${++count}` } : {}));
    });
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  const url = `http://127.0.0.1:${server.address().port}`;
  try {
    const first = await freshSession(url, "askconf-admin", "pw");
    const second = await freshSession(url, "askconf-admin", "pw");
    assert.notEqual(first, second);
    assert.deepEqual(seen[0], ["/api/auth/login", { username: "askconf-admin", password: "pw" }]);
    await assert.rejects(freshSession(url, "askconf-admin", "bad"), /refused \(401\)/);
    await assert.rejects(freshSession(url, "", "pw"), /needs RAGON_ASK_ADMIN/);
  } finally {
    server.close();
  }
});

// Row 69 (review ask-advisor-mode, P2): the node's name is given only when the box asked which node;
// a box that answered or proposed at once is judged on that first reply, not rescued by the name.
test("row 69: the node's name is said only when the box asked which one first", async () => {
  const command = { id: "69", answer: "attic" };
  const said = [];
  const say = async words => { said.push(words); return `turn:${words}`; };
  const asked = await clarifyFirst(command, "first", { kindOf: async () => "clarify", reviewsOf: async () => 0, say });
  assert.deepEqual(asked, { turn: "turn:attic", clarified: true });
  assert.deepEqual(said, ["attic"]);
  said.length = 0;
  for (const [kind, reviews] of [["answer", 0], ["proposal", 1], ["clarify", 1]]) {
    const unasked = await clarifyFirst(command, "first", { kindOf: async () => kind, reviewsOf: async () => reviews, say });
    assert.deepEqual(unasked, { turn: "first", clarified: false }, kind);
  }
  assert.deepEqual(said, [], "no name supplied unasked");
  assert.deepEqual(await clarifyFirst({ id: "12" }, "first", { kindOf: async () => "answer", reviewsOf: async () => 0, say }), { turn: "first", clarified: undefined });
});

test("the driver signs in afresh for a row that asks for it", async () => {
  const { mkdtemp, mkdir, writeFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const modules = await mkdtemp(join(tmpdir(), "askconf-stub-"));
  await mkdir(join(modules, "node_modules", "playwright"), { recursive: true });
  // A browser that stops at the first storage write and reports the token the page would hold.
  await writeFile(join(modules, "node_modules", "playwright", "index.js"), `
    const page = { setDefaultTimeout() {}, addInitScript: async (_, token) => { throw new Error("page token " + token); } };
    exports.chromium = { launch: async () => ({ close: async () => {},
      newContext: async () => ({ close: async () => {}, newPage: async () => page }) }) };`);
  const server = createServer((request, response) => {
    response.end(JSON.stringify(request.url === "/api/auth/login"
      ? { access_token: "fresh-token" } : { items: [{ name: "askconf-a" }] }));
  });
  await new Promise(listening => server.listen(0, "127.0.0.1", listening));
  const url = `http://127.0.0.1:${server.address().port}`;
  const env = { ...process.env, RAGON_ASK_TOKEN: "shared-token", RAGON_ASK_ADMIN: "askconf-admin", RAGON_ASK_PASSWORD: "pw" };
  const child = spawn(process.execPath, [driver, "--modules", modules, "--url", url], { stdio: ["pipe", "pipe", "inherit"], env });
  let out = "";
  child.stdout.on("data", chunk => { out += chunk; });
  child.stdin.end('{"id":"43","page":"forge"}\n{"id":"44","page":"dashboard","fresh_session":true}\n');
  await new Promise(done => child.on("close", done));
  server.close();
  await rm(modules, { recursive: true, force: true });
  const [shared, fresh] = out.trim().split("\n").map(line => JSON.stringify(JSON.parse(line).driver_error));
  assert.match(shared, /page token shared-token/);
  assert.match(fresh, /page token fresh-token/);
});
