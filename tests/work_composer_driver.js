// Drives the shipped Work composer in a real browser. Usage: node work_composer_driver.js
// Env: BASE, USER, PASSWORD, CASE (shell | plan). Signs in, opens the node's one Work thread, types
// as a user does, and prints one JSON object with what the page showed.
const { chromium } = require("playwright");
const env = process.env;
(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext()).newPage();
  page.setDefaultTimeout(30000);
  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;
  const out = {};
  const composer = page.getByRole("textbox", { name: "Message", exact: true });
  const say = async (words) => {
    await composer.fill(words);
    await composer.press("Enter");
  };
  const openThread = async () => {
    // A fresh home shows the welcome page first; dismiss it as a user would.
    const later = page.locator('.welcome-page button:has-text("Not now")');
    if (await later.waitFor({ timeout: 5000 }).then(() => true, () => false)) await later.click();
    const mode = page.getByRole("button", { name: "Mode", exact: true });
    if ((await mode.innerText()).trim() !== "Work") {
      await mode.click();
      await page.getByRole("menuitemradio", { name: /^Work/ }).click();
    }
    await page.locator(".thread", { hasText: "hi" }).first().click();
    await page.locator(".item.agent", { hasText: "Done: hi" }).waitFor();
  };
  // The Plan entry of the composer's Add menu: its state, and switched when asked.
  const plan = async (press) => {
    await page.getByRole("button", { name: "Add", exact: true }).click();
    const entry = page.getByRole("menuitemcheckbox", { name: /Plan mode/ });
    const state = await entry.getAttribute("aria-checked");
    if (press) await entry.click();
    else await page.keyboard.press("Escape");
    return state;
  };
  const planned = async (task) => {
    await say(task);
    const shown = page.locator(".item.plan", { hasText: task });
    await shown.waitFor();
    return shown.innerText();
  };
  try {
    await openThread();
    if (env.CASE === "shell") {
      await say("!cat fixture-713.txt");
      const ran = page.locator(".item.command.user-shell", { hasText: "the words of" });
      await ran.waitFor();
      out.output = await ran.innerText();
      await say("/airgapped default on");
      await page.getByRole("dialog").waitFor();
      await page.keyboard.press("Escape");
      await say("!touch ran-while-airgapped");
      const refusal = page.locator(".notice", { hasText: "airgapped" }).last();
      await refusal.waitFor();
      out.refusal = await refusal.innerText();
      out.kept = await composer.inputValue();
    } else {
      await plan(true);
      out.plan = await planned("task one");
      // The page forgets its switch at a reload; the thread is still in Plan mode, and shows it.
      await page.reload();
      await openThread();
      out.planAfterReload = await planned("task two");
      out.shownAfterReload = await plan(true);
      await say("task three");
      const answer = page.locator(".item.agent, .item.plan", { hasText: "task three" });
      await answer.waitFor();
      out.ordinary = await answer.innerText();
      out.plans = await page.locator(".item.plan").count();
    }
  } catch (error) {
    out.error = String(error.message).slice(0, 600);
    out.page = (await page.evaluate(() => document.body.innerText.replace(/\s+/g, " "))).slice(-900);
  }
  console.log(JSON.stringify(out));
  await browser.close();
})();
