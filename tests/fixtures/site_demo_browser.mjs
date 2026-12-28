/* Drive a disposable Chrome over its debugging pipe. No listening port, driver or browser library. */
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { pathToFileURL } from "node:url";

const [executable, profile, documentFile] = process.argv.slice(2);
const browser = spawn(executable, ["--headless", "--no-sandbox", "--disable-gpu",
  "--disable-background-networking", "--no-first-run", "--disable-component-update",
  "--remote-debugging-pipe", `--user-data-dir=${profile}`, "about:blank"],
{ stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
let sequence = 0, pendingBytes = "", sessionId;
const pending = new Map(), events = new Map(), requests = [], requestEvents = [], errors = [];
browser.stdio[4].setEncoding("utf8");
browser.stdio[4].on("data", chunk => {
  pendingBytes += chunk;
  for (let end; (end = pendingBytes.indexOf("\0")) >= 0;) {
    const message = JSON.parse(pendingBytes.slice(0, end));
    pendingBytes = pendingBytes.slice(end + 1);
    if (message.id) {
      const { resolve, reject } = pending.get(message.id);
      if (message.error) reject(Error(message.error.message)); else resolve(message.result);
      pending.delete(message.id);
    } else {
      if (message.method === "Network.requestWillBeSent") {
        requests.push(message.params.request.url);
        requestEvents.push(message.params);
      }
      if (message.method === "Runtime.exceptionThrown") errors.push(message.params.exceptionDetails.text);
      events.get(message.method)?.();
      events.delete(message.method);
    }
  }
});
function send(method, params = {}) {
  const id = ++sequence;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    browser.stdio[3].write(JSON.stringify({ id, method, params, sessionId }) + "\0");
  });
}
async function evaluate(expression) {
  const result = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
  assert.equal(result.exceptionDetails, undefined, result.exceptionDetails?.exception?.description);
  return result.result.value;
}
async function navigate() {
  const loaded = new Promise(resolve => events.set("Page.loadEventFired", resolve));
  await send("Page.navigate", { url: pathToFileURL(documentFile).href });
  await loaded;
}
const el = selector => `document.querySelector(${JSON.stringify(selector)})`;
const text = selector => evaluate(`${el(selector)}.innerText`);
const visible = selector => evaluate(`Boolean(${el(selector)}.getClientRects().length)`);
const touched = new Set();
async function point(selector, touch = false) {
  const target = await evaluate(`(() => {
    const el = ${el(selector)};
    el.scrollIntoView({block:"center",inline:"center",behavior:"instant"});
    const box = el.getBoundingClientRect();
    return {x: box.x + box.width / 2, y: box.y + box.height / 2,
      width: box.width, height: box.height, enabled: !el.disabled,
      hit: el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))};
  })()`);
  assert.ok(target.enabled && target.hit, selector + " is operable");
  assert.ok(target.width >= 44 && target.height >= 44, selector + " has a touch target");
  const { x, y } = target;
  if (touch) {
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{x, y}] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  } else {
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
  }
  touched.add(selector);
}
async function key(key, code, windowsVirtualKeyCode) {
  for (const type of ["keyDown", "keyUp"]) {
    await send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode,
      text: type === "keyDown" && key === "Enter" ? "\r" : type === "keyDown" && key === " " ? " " : undefined });
  }
}
async function click(attribute, value, expected, target, touch = false) {
  const selector = value === null ? `[data-${attribute}]` : `[data-${attribute}="${value}"]`;
  const prior = await text(".demo-main");
  await point(selector, touch);
  assert.notEqual(await text(".demo-main"), prior, selector + " changes visible content");
  assert.ok((await text(target)).includes(expected), selector + " shows " + expected);
}

try {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  ({sessionId} = await send("Target.attachToTarget", {targetId, flatten: true}));
  await send("Page.enable");
  await send("Runtime.enable");
  await send("Network.enable");
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  if (process.argv[5]) {
    const { checkLivePage } = await import("./site_live_browser.mjs");
    await checkLivePage(
      {send, evaluate, navigate, point, text, visible, requests, requestEvents, errors},
      process.argv[5], documentFile);
  } else {
    await checkWorkspace();
  }
} finally {
  browser.kill();
}

async function checkWorkspace() {
  await send("Emulation.setScriptExecutionDisabled", {value: true});
  await navigate();
  assert.ok((await text("[data-static]")).includes("Both parser tests pass."));
  assert.ok((await text("[data-static]")).includes("2 passed"));
  assert.equal(await visible("[data-mode]"), false);
  assert.equal(await evaluate('[...document.querySelectorAll("button,input")].some(b=>b.getClientRects().length)'), false);

  await send("Emulation.setScriptExecutionDisabled", {value: false});
  await navigate();
  assert.equal(await text('[data-player="play"]'), "Pause");
  const initialRequests = requests.length;
  await click("player", "play", "Play", '[data-player="play"]');
  await click("player", "play", "Pause", '[data-player="play"]');
  await click("info", "model", "Qwen3.8-27B", "#demo-info");
  assert.equal(await text('[data-player="play"]'), "Play");
  await click("info", "airgap", "Network access is off", "#demo-info");
  await point('[data-info="airgap"]');
  assert.equal(await visible("#demo-info"), false);
  await click("pane", "terminal", "FAILED test_blank_line", "[data-shell]");
  await click("pane", "diff", "-     rows.append", "[data-diff-code]");
  await click("file", "1", "def test_blank_line", "[data-diff-code]");
  await click("file", "0", "rows.append", "[data-diff-code]");
  await click("pane", "approvals", "No approval requests", "[data-verdict]");
  await click("player", "next", "Apply the proposed", "[data-verdict]");
  await click("choice", "approve", "Both parser tests pass", "[data-reply]");
  await click("player", "back", "regression test", "[data-reply]");
  await click("choice", "reject", "Patch declined", "[data-reply]");
  await click("player", "replay", "1 / 3", "[data-count]");
  await click("step", "2", "Both parser tests pass", "[data-reply]");
  await click("step", "0", "I reproduced", "[data-reply]");
  await click("step", "1", "Review the two files", "[data-reply]");
  await click("thread", "night", "Night Shift finished", "[data-reply]");
  await click("pane", "terminal", "test_trailing_newline", "[data-shell]");
  await click("pane", "conversation", "Night Shift finished", "[data-reply]");
  await click("thread", "code", "Ask about the code", '[data-view="ask"]');
  await click("question", "0", "strips whitespace", "[data-answer]");
  assert.ok((await text("[data-source]")).includes("src/parser.py"));
  await click("question", "1", "regression passes", "[data-answer]");
  assert.ok((await text("[data-source]")).includes("test_blank_line"));
  await click("question", "2", "removes empty records", "[data-answer]");
  assert.ok((await text("[data-source]")).includes("src/export.py"));
  await point(".demo-form input");
  await send("Input.insertText", {text: "A new question"});
  await point('.demo-form button');
  assert.equal(await visible("[data-sample]"), true);
  assert.equal(await visible(".demo-answer"), false);
  await click("mode", "work", "Night Shift handoff", "[data-heading]");
  await click("mode", "ask", "How does the parser", "[data-heading]");
  await click("thread", "test", "Fix a failing test", "[data-heading]");
  await click("reset", null, "1 / 3", "[data-count]");
  await evaluate(`${el('[data-step="0"]')}.focus()`);
  await key("ArrowRight", "ArrowRight", 39);
  assert.equal(await text("[data-count]"), "2 / 3");
  await key("ArrowLeft", "ArrowLeft", 37);
  assert.equal(await text("[data-count]"), "1 / 3");
  await key("Tab", "Tab", 9);
  assert.equal(await evaluate("document.activeElement.dataset.step"), "1");
  await key("Enter", "Enter", 13);
  assert.equal(await text("[data-count]"), "2 / 3");
  await key("Tab", "Tab", 9);
  await key(" ", "Space", 32);
  assert.equal(await text("[data-count]"), "3 / 3");

  // Newly added controls must join the walk and have a checked result.
  const selectors = await evaluate(`[...document.querySelectorAll("#hero-demo button")].map(b=>{
    const action = Object.keys(b.dataset)[0];
    if (!action) return ".demo-form button";
    return b.dataset[action] ? '[data-'+action+'="'+b.dataset[action]+'"]' : '[data-'+action+']';
  })`);
  assert.deepEqual(selectors.filter(s => !touched.has(s)), []);
  assert.equal(requests.length, initialRequests, "desktop interactions made no requests");
  // Keep the remaining timer checks deterministic without sleeping through a session.
  // This fresh document contains only the workspace script.
  await send("Page.addScriptToEvaluateOnNewDocument", {source: `
    const scheduled = new Map();
    let serial = 0;
    window.setTimeout = (fn, delay) => { scheduled.set(++serial, {fn, delay}); return serial; };
    window.clearTimeout = id => scheduled.delete(id);
    window.nextTick = () => {
      const current = [...scheduled.entries()];
      for (const [id, timer] of current) { scheduled.delete(id); timer.fn(); }
      return current.map(([, timer]) => timer.delay);
    };
  `});
  await send("Emulation.setEmulatedMedia", {features:[{name:"prefers-reduced-motion",value:"reduce"}]});
  await send("Emulation.setDeviceMetricsOverride", { width:390, height:844, deviceScaleFactor:1, mobile:true });
  await send("Emulation.setTouchEmulationEnabled", {enabled:true});
  await navigate();
  assert.equal(await text('[data-player="play"]'), "Play");
  assert.equal(await evaluate("document.documentElement.scrollWidth <= innerWidth"), true);
  const phoneRequests = requests.length;
  assert.deepEqual(await evaluate("nextTick()"), []);
  assert.equal(await text("[data-count]"), "1 / 3", "reduced motion stays still");
  await click("thread", "night", "Night Shift handoff", "[data-heading]", true);
  await click("pane", "diff", "return lines.split", "[data-diff-code]", true);
  assert.equal(requests.length, phoneRequests, "touch interactions made no requests");
  await send("Emulation.setEmulatedMedia", {features:[{name:"prefers-reduced-motion",value:"no-preference"}]});
  await navigate();
  const [interval] = await evaluate("nextTick()");
  assert.ok(interval >= 3000 && interval <= 15000, "autoplay gives the visitor time to read");
  assert.equal(await text("[data-count]"), "2 / 3", "the sample plays by itself");
  await point('[data-info="airgap"]', true);
  assert.deepEqual(await evaluate("nextTick()"), []);
  assert.equal(await text("[data-count]"), "2 / 3", "first interaction stopped playback");
  assert.deepEqual(requests.filter(url => !url.startsWith("file:")), []);
  assert.deepEqual(errors, []);
  console.log(`Checked ${selectors.length} controls, static HTML, keyboard and touch.`);
}
