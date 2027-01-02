// Drives the shipped web UI's Settings page (Personalization > Memory) in a real browser.
// usage: node settings_page_driver.js <sign-in-url>, RAGON_E2E_USER and RAGON_E2E_PASSWORD being the account to sign in with; prints one JSON line. Playwright comes from
// RAGON_E2E_PLAYWRIGHT_DIR (a directory holding node_modules/playwright); RAGON_CHROMIUM is optional.
const path = require("path");
const { chromium } = require(path.join(process.env.RAGON_E2E_PLAYWRIGHT_DIR, "node_modules", "playwright"));

async function openPersonalization(page) {
  await page.waitForSelector('button[aria-label="Account"]');
  // A fresh home shows the welcome page first; dismiss it as a user would.
  const later = page.locator('.welcome-page button:has-text("Not now")');
  if (await later.isVisible().catch(() => false)) await later.click();
  await page.waitForSelector(".welcome-page", { state: "detached" });
  await page.click('button[aria-label="Account"]');
  await page.getByRole("menuitem", { name: /Settings/ }).first().click();
  await page.click('.settings-nav button:has-text("Personalization")');
  await page.waitForSelector('input[aria-label="Memories"]');
}

// Whether the real app-server answered a config write with okOverridden (a session flag wins): the UI
// shows nothing of it, so the page's own socket is watched. A write is known by its request id, and only
// the answer with that id says anything about its key: another key's override explains nothing here.
const writes = new Map(); // request id -> key path
const statuses = new Map(); // key path -> the status of its latest answered write
function parsed(frame) {
  try { return JSON.parse(String(frame.payload)); } catch (e) { return {}; }
}
function sent(frame) {
  const request = (parsed(frame).message || {}).message || {};
  if (request.method === "config/value/write") writes.set(request.id, request.params.keyPath);
}
function received(frame) {
  const { channel, payload } = parsed(frame).event || {};
  if (channel !== "work://message" || !payload || payload.method || !writes.has(payload.id)) return;
  statuses.set(writes.get(payload.id), (payload.result || {}).status || "refused");
  writes.delete(payload.id);
}

// A control's state after the write: wait for the page to re-read the config, and on a timeout say what the page shows.
async function expect(locator, what, checked) {
  try {
    await locator.page().waitForFunction(([el, want]) => el.checked === want, [await locator.elementHandle(), checked], { timeout: 15000 });
  } catch (e) {
    const text = (await locator.page().innerText("body")).slice(-600).replace(/\n+/g, " | ");
    throw new Error(`${what} did not become ${checked}; app-server answered this key's write: ${statuses.get(what) || "nothing"}; page says: ${text}`);
  }
}

(async () => {
  const browser = await chromium.launch({ headless: true, executablePath: process.env.RAGON_CHROMIUM || undefined });
  const page = await (await browser.newContext()).newPage();
  const out = {};
  page.on("websocket", (ws) => { ws.on("framesent", sent); ws.on("framereceived", received); });
  // The browser's only way in: the username and password form; the page then replaces itself with "/".
  await page.goto(process.argv[2]);
  await page.fill("#username", process.env.RAGON_E2E_USER);
  await page.fill("#password", process.env.RAGON_E2E_PASSWORD);
  await page.press("#password", "Enter");
  await openPersonalization(page);
  const memories = page.locator('input[aria-label="Memories"]');
  const generate = page.getByLabel(/add to the memories/);
  const use = page.getByLabel("New chats use what is remembered");
  out.initial = { memories: await memories.isChecked(), generate: await generate.isChecked(), use: await use.isChecked() };
  // Nested key: memories.generate_memories. The page re-reads the config after the write.
  await generate.click();
  await expect(generate, "memories.generate_memories", false);
  await use.click();
  await expect(use, "memories.use_memories", false);
  // Reload the whole page: what it shows now comes from the server's config, not from page state.
  await page.reload();
  await openPersonalization(page);
  out.afterReloadUse = await use.isChecked();
  out.afterReloadGenerate = await page.getByLabel(/add to the memories/).isChecked();
  // Top-level feature flag: features.memories. Turning it off disables the dependent switches.
  await page.locator('input[aria-label="Memories"]').click();
  await expect(memories, "features.memories", false);
  if (!(await generate.isDisabled()) || !(await use.isDisabled())) {
    throw new Error("The dependent memory switches stayed enabled after turning Memories off");
  }
  await page.reload();
  await openPersonalization(page);
  out.afterReloadMemories = await page.locator('input[aria-label="Memories"]').isChecked();
  out.dependentsDisabled = await generate.isDisabled() && await use.isDisabled();
  console.log(JSON.stringify(out));
  await browser.close();
})().catch((e) => { console.error(String(e && e.stack || e)); process.exit(1); });
