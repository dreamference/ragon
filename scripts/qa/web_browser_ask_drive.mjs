#!/usr/bin/env node
// The page half of the Browser Ask chat end-to-end run (ragon-rs/web/tests/browser_e2e.rs,
// tracker #13 / fake-tests audit row 63 / a-web-03 / a-ask-13): a real headless Chromium signs
// into a real installed `ragon web` build backed by the real accounts service, a real
// `ragon app-server` on a disposable CODEX_HOME, and a scripted `/v1` model server. It drives
// Ask exclusively through the shipped composer and sidebar controls:
//   1. signs in on `/` and loads the embedded Ask UI over `/bridge.js` and `/ws`;
//   2. sends a streaming Ask prompt, observes the live partial chunk while the turn is active,
//      and clicks the real Stop button (`turn/interrupt`);
//   3. sends a second Ask question via the real composer, observes multi-chunk `item/agentMessage/delta`
//      streaming to completion, and checks the real `ragon app-server` request and `$CODEX_HOME/ask`
//      per-question scratch folder;
//   4. switches to `New question` (clearing the conversation pane) and reopens the Ask thread from
//      the sidebar;
//   5. reloads the page and restarts `ragon web` + `ragon app-server`, reopening the persisted Ask
//      thread from disk (`thread/read`) and asserting the streamed answer survives.
//
//   stdin  first line: {url, modules, user: {name, password}}
//          then one line per answer to a probe: {value: ...}
//   stdout one JSON line per observation: {check, ok, detail?} or {probe: name}, then {done: true}.
import { completedAskAnswer, exactAskAnswer } from "./completed_ask_turn.mjs";
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const next = async () => JSON.parse((await lines.next()).value);
const emit = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const check = (name, ok, detail = "") =>
  emit({ check: name, ok: Boolean(ok), detail: String(detail).slice(0, 300) });
const probe = async (name) => {
  emit({ probe: name });
  return (await next()).value;
};

const cfg = await next();
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");
const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.CHROMIUM_EXECUTABLE || undefined,
});
const T = 25_000;

const HOLD_PROMPT = "HOLD_STREAM_FOR_STOP: stream one chunk and wait";
const HOLD_CHUNK = "STREAMING-BEFORE-STOP";
const ASK_PROMPT_TEXT = "SYNTHETIC_ASK_CHECK_63: reply with the streamed verification phrase";
const ASK_EXPECTED_REPLY = "ASK-STREAM-ALPHA-BRAVO-SURVIVES-REOPEN-63";

function trackBridgeTraffic(page) {
  const sentMethods = [];
  const receivedEvents = [];
  let deltaCount = 0;
  let initialized = false;
  let completedTurn = null;

  page.on("websocket", (ws) => {
    ws.on("framesent", (frame) => {
      let data;
      try {
        data = JSON.parse(String(frame.payload));
      } catch {
        return;
      }
      const msg = data && data.message;
      if (msg && msg.type === "work/send" && msg.message && msg.message.method) {
        sentMethods.push(String(msg.message.method));
      }
    });

    ws.on("framereceived", (frame) => {
      let data;
      try {
        data = JSON.parse(String(frame.payload));
      } catch {
        return;
      }
      const evt = data && data.event;
      if (!evt || evt.channel !== "work://message" || !evt.payload) return;
      const payload = evt.payload;
      if (payload.method) {
        receivedEvents.push(String(payload.method));
        if (payload.method === "item/agentMessage/delta") {
          deltaCount += 1;
        }
        if (payload.method === "turn/completed") {
          completedTurn = { threadId: payload.params.threadId, turnId: payload.params.turn.id };
        }
      } else if ("id" in payload && payload.result && payload.result.userAgent) {
        initialized = true;
      }
    });
  });

  return {
    sentMethods,
    receivedEvents,
    get deltaCount() {
      return deltaCount;
    },
    get initialized() {
      return initialized;
    },
    get completedTurn() {
      return completedTurn;
    },
    resetDeltas() {
      deltaCount = 0;
    },
  };
}

async function dismissWelcome(page) {
  const skip = page.locator(
    '.welcome-page button.welcome-skip, .welcome-page button:has-text("Not now")',
  );
  if (await skip.first().isVisible().catch(() => false)) {
    await skip.first().click();
    await page.locator(".welcome-page").waitFor({ state: "detached", timeout: 10_000 }).catch(() => {});
  }
  const dialog = page.locator('[role="dialog"][aria-label="Welcome to Ragon"]');
  if (await dialog.isVisible().catch(() => false)) {
    await page.keyboard.press("Escape");
    await dialog.waitFor({ state: "hidden", timeout: 5_000 }).catch(() => {});
  }
}

async function waitDispatchedCount(page, minCount, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    await dismissWelcome(page);
    const count = await page
      .evaluate(() => Number(window.__ragonDispatchedEvents || 0))
      .catch(() => 0);
    if (count >= minCount) return count;
    await page.waitForTimeout(100);
  }
  return page
    .evaluate(() => Number(window.__ragonDispatchedEvents || 0))
    .catch(() => 0);
}

async function waitAgentText(page, substring, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    await dismissWelcome(page);
    const texts = await page.locator(".item.agent").allInnerTexts().catch(() => []);
    const joined = texts.join("\n");
    if (joined.includes(substring)) return joined;
    await page.waitForTimeout(100);
  }
  return null;
}

let exitCode = 0;
const watchdog = setTimeout(() => {
  check("63 driver completed within timeout budget", false, "watchdog=240s");
  emit({ done: true });
  process.exit(1);
}, 240_000);
watchdog.unref();

try {
  const context = await browser.newContext({ baseURL: cfg.url });
  await context.addInitScript(() => {
    window.__ragonDispatchedEvents = 0;
    window.addEventListener("message", (event) => {
      if (event && event.origin === "ragon-web") {
        window.__ragonDispatchedEvents = (window.__ragonDispatchedEvents || 0) + 1;
      }
    });
  });
  const page = await context.newPage();
  page.setDefaultTimeout(T);
  const traffic = trackBridgeTraffic(page);

  // 1. Sign into the shipped `/` locked page with the served account's password.
  await page.goto("/");
  await page.waitForSelector("#signin-form");
  await page.fill("#username", cfg.user.name);
  await page.fill("#password", cfg.user.password);
  await page.click("#do-signin");

  // A running turn shows Stop and Steer in place of this button. Idle and empty it offers dictation
  // ("Start dictation") where the browser has speech, else "Send": either says that the turn is over.
  const IDLE_SEND = ".composer:not(:has(button.stop)) button.send:enabled";
  const composer = page.locator('.composer textarea[aria-label="Message"]');
  await composer.waitFor({ state: "visible", timeout: T });
  const bootDispatched = await waitDispatchedCount(page, 1, 15_000);
  await dismissWelcome(page);
  check(
    "63 signed into installed ragon web and dispatched initial app-server events",
    bootDispatched >= 1,
    `dispatched=${bootDispatched} initialized=${traffic.initialized}`,
  );

  const selectedThread = () => page.locator(".thread-row.selected").getAttribute("data-thread-id");
  const openThread = (id) => page.locator(`.thread-row[data-thread-id="${id}"] button.thread`).click();
  const expectAnswer = async (question, text) => {
    const answer = completedAskAnswer(page, question);
    await answer.filter({ hasText: text }).waitFor({ state: "visible" });
    const all = await answer.allInnerTexts();
    if (all.length !== 1 || all[0].trim() !== text) throw new Error("the completed turn has an unexpected answer");
  };
  const ask = async (question) => {
    await composer.fill(question);
    await page.locator('.composer button.send[aria-label="Send"]').click();
  };
  const send = async (question, text) => {
    await ask(question);
    await expectAnswer(question, text);
  };
  const askReply = async (question, timeoutMs) => {
    await dismissWelcome(page);
    return exactAskAnswer(page, question, ASK_EXPECTED_REPLY, timeoutMs);
  };

  // 2. Send a streaming Ask turn that holds after chunk 1, verify live partial text + Stop button,
  // and click Stop (`a-web-03`, `a-ask-13`).
  await composer.fill(HOLD_PROMPT);
  await page.locator('.composer button.send[aria-label="Send"]').click();
  const partialText = await waitAgentText(page, HOLD_CHUNK, 15_000);
  const stopBtn = page.locator('.composer button.stop[aria-label="Stop"]');
  const stopVisible = await stopBtn.isVisible().catch(() => false);
  let stoppedCleanly = false;
  if (stopVisible) {
    await stopBtn.click();
    await page
      .locator(IDLE_SEND)
      .waitFor({ state: "visible", timeout: 15_000 })
      .then(() => {
        stoppedCleanly = true;
      })
      .catch(() => {});
  }
  const sawInterrupt = traffic.sentMethods.includes("turn/interrupt");
  check(
    "63 live streamed partial chunk renders and Stop button interrupts active Ask turn",
    Boolean(partialText) && stopVisible && stoppedCleanly && sawInterrupt,
    `partial=${Boolean(partialText)} stop_visible=${stopVisible} stopped=${stoppedCleanly} interrupt_rpc=${sawInterrupt}`,
  );
  const stoppedTurn = page.locator(".turn.turn-interrupted", { has: page.getByText(HOLD_PROMPT, { exact: true }) });
  await stoppedTurn.locator(".item.agent", { hasText: HOLD_CHUNK }).waitFor({ state: "visible" });
  check("6895 a stopped turn is not a completed answer", await completedAskAnswer(page, HOLD_PROMPT).count() === 0);

  // 3. Start a fresh Ask question via the real composer and stream a multi-chunk answer to completion.
  const newQuestionBtn = page.locator("button.nav-row.new-question");
  if (await newQuestionBtn.isVisible().catch(() => false)) {
    await newQuestionBtn.click();
  }
  traffic.resetDeltas();
  const beforeAskDispatched = await page
    .evaluate(() => Number(window.__ragonDispatchedEvents || 0))
    .catch(() => 0);

  await composer.fill(ASK_PROMPT_TEXT);
  await page.locator('.composer button.send[aria-label="Send"]').click();
  const fullReply = await askReply(ASK_PROMPT_TEXT, 20_000);
  let sendReturned = false;
  if (fullReply) {
    await page
      .locator(IDLE_SEND)
      .waitFor({ state: "visible", timeout: 15_000 })
      .then(() => {
        sendReturned = true;
      })
      .catch(() => {});
  }
  const afterAskDispatched = await page
    .evaluate(() => Number(window.__ragonDispatchedEvents || 0))
    .catch(() => 0);
  const deltaFrames = traffic.deltaCount;
  const selectedRow = page.locator(".thread-row.selected").first();
  const threadId = (await selectedRow.count().catch(() => 0))
    ? await selectedRow.getAttribute("data-thread-id")
    : null;

  check(
    "63 real composer sends Ask turn and renders multi-chunk streamed answer",
    Boolean(fullReply) &&
      sendReturned &&
      deltaFrames >= 2 &&
      afterAskDispatched > beforeAskDispatched &&
      Boolean(threadId),
    `reply=${Boolean(fullReply)} send_ready=${sendReturned} deltas=${deltaFrames} dispatched_gain=${afterAskDispatched - beforeAskDispatched} thread=${threadId || "none"}`,
  );

  // 4. Verify real app-server hit the mock /v1 model server and created `$CODEX_HOME/ask/<threadId>` (`a-ask-13`).
  if (threadId) {
    const serverState = await probe(`verify_thread:${threadId}`);
    check(
      "63 real app-server asked mock model with Ask prompt and created per-question ask folder",
      Boolean(
        serverState &&
          serverState.saw_ask_prompt &&
          serverState.saw_composed_instructions &&
          serverState.ask_folder_exists &&
          serverState.ask_folder_prefix_q,
      ),
      `prompt=${Boolean(serverState && serverState.saw_ask_prompt)} composed=${Boolean(serverState && serverState.saw_composed_instructions)} ask_dir=${Boolean(serverState && serverState.ask_folder_exists)} q_prefix=${Boolean(serverState && serverState.ask_folder_prefix_q)}`,
    );

    // 5. Switch away to `New question` (clearing `.item.agent`), then reopen the thread from the sidebar.
    await newQuestionBtn.waitFor({ state: "visible", timeout: 10_000 });
    await newQuestionBtn.click();
    const clearedDeadline = Date.now() + 10_000;
    let cleared = false;
    while (Date.now() < clearedDeadline) {
      const texts = await page.locator(".item.agent").allInnerTexts().catch(() => []);
      if (!texts.join("\n").includes(ASK_EXPECTED_REPLY)) {
        cleared = true;
        break;
      }
      await page.waitForTimeout(100);
    }

    const rowBtn = page.locator(`.thread-row[data-thread-id="${threadId}"] button.thread`);
    await rowBtn.waitFor({ state: "visible", timeout: 10_000 });
    await rowBtn.click();
    const reopenedInSession = await askReply(ASK_PROMPT_TEXT, 15_000);
    const bodyInSession = await page.locator("body").innerText().catch(() => "");
    check(
      "63 streamed answer survives switching to a new question and reopening the thread",
      cleared && Boolean(reopenedInSession) && bodyInSession.includes("SYNTHETIC_ASK_CHECK_63"),
      `cleared=${cleared} reopened=${Boolean(reopenedInSession)} prompt_present=${bodyInSession.includes("SYNTHETIC_ASK_CHECK_63")}`,
    );

    // 6. Restart `ragon web` + `ragon app-server`, reload the browser page, reopen the thread from
    // persisted rollout storage (`thread/read`), and verify the streamed answer survives.
    const restarted = await probe("restart_web");
    await page.reload({ waitUntil: "domcontentloaded" });
    await composer.waitFor({ state: "visible", timeout: T });
    await dismissWelcome(page);
    const persistedRowBtn = page.locator(`.thread-row[data-thread-id="${threadId}"] button.thread`);
    await persistedRowBtn.waitFor({ state: "visible", timeout: T });
    await persistedRowBtn.click();
    const reopenedAfterRestart = await askReply(ASK_PROMPT_TEXT, 20_000);
    const bodyAfterRestart = await page.locator("body").innerText().catch(() => "");
    const sawThreadRead = traffic.sentMethods.includes("thread/read") || traffic.sentMethods.includes("thread/resume");
    check(
      "63 streamed answer survives browser reload and server restart reopen",
      Boolean(restarted) &&
        Boolean(reopenedAfterRestart) &&
        bodyAfterRestart.includes("SYNTHETIC_ASK_CHECK_63") &&
        sawThreadRead,
      `restarted=${Boolean(restarted)} reopened=${Boolean(reopenedAfterRestart)} read_rpc=${sawThreadRead}`,
    );
    await send("RESUMED_ASK_6895", "RESUMED-ASK-6895");
    check(
      "6895 resumed Ask keeps its thread and sends its history to the model",
      (await selectedThread()) === threadId && await probe("verify_history:RESUMED_ASK_6895"),
    );
    const rejected = "REFUSED_ASK_6895";
    await send(rejected, `I cannot answer with ${ASK_EXPECTED_REPLY}`);
    const previous = await completedAskAnswer(page, ASK_PROMPT_TEXT).allInnerTexts();
    const current = await completedAskAnswer(page, rejected).allInnerTexts();
    check("6895 a refusal and a stale success do not answer the current Ask turn",
      previous.length === 1 && previous[0].trim() === ASK_EXPECTED_REPLY
      && current.length === 1 && current[0].trim() !== ASK_EXPECTED_REPLY);

    // The model streams the exact words and then fails. The page keeps the words in a failed turn.
    const errored = "ERRORED_ASK_6895";
    await ask(errored);
    const turnOf = (question) => page.locator(".turn", {
      has: page.locator(".item.user").and(page.getByText(question, { exact: true })),
    });
    await turnOf(errored).locator(".turn-error").waitFor({ state: "visible" });
    const erroredText = await turnOf(errored).locator(".item.agent").allInnerTexts();
    check("6895 a failed turn that shows the exact words is not an answer",
      erroredText.length === 1 && erroredText[0].trim() === ASK_EXPECTED_REPLY
      && await completedAskAnswer(page, errored).count() === 0,
      `shown=${JSON.stringify(erroredText)}`);

    // An error that names a turn after it completed: the turn keeps its status and shows the error.
    const lateError = "LATE_ERROR_ASK_6895";
    await send(lateError, ASK_EXPECTED_REPLY);
    await page.evaluate((params) => window.dispatchEvent(new MessageEvent("message", {
      origin: "ragon-web",
      data: { channel: "work://message", payload: { method: "error", params } },
    })), {
      ...traffic.completedTurn,
      willRetry: false,
      error: { message: "a late error", codexErrorInfo: null, additionalDetails: null },
    });
    await turnOf(lateError).and(page.locator(".turn-completed")).locator(".turn-error").waitFor({ state: "visible" });
    check("6895 a completed turn with an error is not an answer",
      await completedAskAnswer(page, lateError).count() === 0);

    const taken = [];
    for (const question of [rejected, errored, lateError]) {
      if (await askReply(question, 1_500)) taken.push(question);
    }
    check("6895 the answer waits accept only their own question's exact answer",
      taken.length === 0 && Boolean(await askReply(ASK_PROMPT_TEXT, 1_500)), `taken=${taken.join(",") || "none"}`);
  } else {
    check(
      "63 real app-server asked mock model with Ask prompt and created per-question ask folder",
      false,
      "no Ask thread was created",
    );
    check(
      "63 streamed answer survives switching to a new question and reopening the thread",
      false,
      "no Ask thread to reopen",
    );
    check(
      "63 streamed answer survives browser reload and server restart reopen",
      false,
      "no Ask thread to reopen after reload",
    );
  }

  const work = async () => {
    const mode = page.getByRole("button", { name: "Mode", exact: true });
    if ((await mode.innerText()).trim() !== "Work") {
      await mode.click();
      await page.getByRole("menuitemradio", { name: /^Work/ }).click();
    }
  };
  await work();
  await page.getByRole("button", { name: "Add new project", exact: true }).click();
  const project = page.getByRole("dialog", { name: "New project" });
  await project.getByLabel("Name", { exact: true }).fill("Fork proof");
  await project.getByRole("button", { name: "Create project", exact: true }).click();
  await project.waitFor({ state: "hidden" });
  await page.locator(".server-project h2", { hasText: "Fork proof" }).click();
  await send("WORK_SHARED_6895", "WORK-SHARED-6895");
  await send("WORK_PARENT_6895", "WORK-PARENT-6895");
  const parent = await selectedThread();
  await page.locator(".turn").filter({
    has: page.locator(".item.user").and(page.getByText("WORK_SHARED_6895", { exact: true })),
  }).getByRole("button", { name: "Fork from here", exact: true }).click();
  await page.locator(`.thread-row.selected:not([data-thread-id="${parent}"])`).waitFor();
  const child = await selectedThread();
  await send("WORK_CHILD_6895", "WORK-CHILD-6895");
  const forkHistory = await probe("verify_history:WORK_CHILD_6895");
  await page.reload();
  await composer.waitFor({ state: "visible" });
  await dismissWelcome(page);
  await work();
  await openThread(parent);
  await expectAnswer("WORK_SHARED_6895", "WORK-SHARED-6895");
  await expectAnswer("WORK_PARENT_6895", "WORK-PARENT-6895");
  const historyUserMessage = (text) => page.locator(".turn .item.user").and(page.getByText(text, { exact: true }));
  const parentDistinct = await historyUserMessage("WORK_CHILD_6895").count() === 0;
  await openThread(child);
  await expectAnswer("WORK_SHARED_6895", "WORK-SHARED-6895");
  await expectAnswer("WORK_CHILD_6895", "WORK-CHILD-6895");
  const childDistinct = await historyUserMessage("WORK_PARENT_6895").count() === 0;
  check("6895 Work fork and parent keep separate histories",
    Boolean(parent && child && parent !== child && forkHistory && parentDistinct && childDistinct));

  await context.close();
} catch (err) {
  exitCode = 1;
  check(
    "63 Browser Ask chat driver completed without unhandled error",
    false,
    err && err.message ? err.message : String(err),
  );
} finally {
  clearTimeout(watchdog);
  await browser.close().catch(() => {});
  emit({ done: true });
}
process.exit(exitCode);
