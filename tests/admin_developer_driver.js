// Turns the Developer area on in Admin > Settings, then starts builds and one filtered test run from
// Admin > Developer in a real browser. Env: BASE, USER, PASSWORD and
// STEPS, a JSON list of {action, check: [field], fill: {field: value}}. Prints a JSON list: for each start, the command the page showed and the state and log the job ended with.
const { chromium } = require("playwright");
const env = process.env;

const STEPS = JSON.parse(env.STEPS);

(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext({ locale: "en-US" })).newPage();
  page.setDefaultTimeout(60000);

  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;

  await page.getByRole("button", { name: "Admin", exact: true }).click();
  const areas = page.getByRole("navigation", { name: "Areas" });
  await areas.getByRole("link", { name: "Settings", exact: true }).click();
  await page.getByLabel("Enable Developer area").check();
  await areas.getByRole("link", { name: "Developer", exact: true }).click();

  const outcomes = [];
  for (const step of STEPS) {
    const start = page.locator(`button[data-admin-control="${step.action}"]`);
    const form = page.locator("form").filter({ has: start });
    const group = page.locator("details.admin-developer-group").filter({ has: start });
    if ((await group.getAttribute("open")) === null) await group.locator("> summary").click();
    const field = (key) => form.locator(`[data-field="admin-dev-${step.action.replace(".", "-")}-${key}"] input`);
    for (const key of step.check || []) await field(key).check();
    for (const [key, value] of Object.entries(step.fill || {})) await field(key).fill(value);
    const command = await form.locator("xpath=..").locator("details code").textContent();
    await start.click();
    const drawer = page.locator("dialog").filter({ has: page.locator('[data-admin-control="job-log"]') });
    const state = drawer.locator(".admin-job-meta dd").first();
    const refused = form.locator("xpath=..").getByRole("alert");
    await state.or(refused).first().waitFor();
    if (await refused.count()) throw new Error(`${step.action} did not start: ${await refused.first().textContent()}`);
    await page.waitForFunction(
      (el) => !["Queued", "Running"].includes(el.textContent.trim()),
      await state.elementHandle(),
      { timeout: 300000 },
    );
    // The last log lines arrive with the next read of the finished job.
    await page.waitForTimeout(2500);
    outcomes.push({
      command,
      state: (await state.textContent()).trim(),
      log: await drawer.locator('[data-admin-control="job-log"]').textContent(),
    });
    await drawer.locator('[data-admin-control="job-drawer-close"]').click();
  }
  console.log(JSON.stringify(outcomes));
  await browser.close();
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
