// Runs a health check and a fix from the Admin Host page in a real browser, for
// test_admin_host_browser.py. Env: BASE, USER, PASSWORD, CHECK (the check to fix), RESULT (text the
// job's details must show). Prints one JSON object with what the page showed at each step.
const { chromium } = require("playwright");
const env = process.env;

let page;

(async () => {
  const browser = await chromium.launch();
  page = await (await browser.newContext({ locale: "en-US" })).newPage();
  page.setDefaultTimeout(60000);
  // A fresh home shows the welcome page, sometimes only after the first click: dismissed as a user would.
  await page.addLocatorHandler(page.locator('.welcome-page button:has-text("Not now")'), (later) => later.click());
  const out = {};
  const words = async (part) => (await part.innerText()).replace(/\s+/g, " ").trim();
  const check = page.locator(`.admin-host [data-check-id="${env.CHECK}"]`);
  // The passed checks are folded away, so the state is read from the page's own attribute.
  const read = async () => ({ state: await check.getAttribute("data-check-state"), text: (await check.textContent()).trim() });
  const checkAgain = async () => {
    const button = page.getByRole("button", { name: "Check this node", exact: true });
    const answered = page.waitForResponse((reply) => reply.url().includes("/admin/") && reply.request().method() === "POST");
    await button.click();
    await answered;
    await page.waitForFunction(() => [...document.querySelectorAll(".admin-host-toolbar button")].every((item) => !item.disabled));
  };

  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;

  await page.goto(env.BASE + "/?admin=host");
  await check.waitFor({ state: "attached" });
  await checkAgain();
  out.before = await read();
  out.helper = await words(page.locator(".admin-host-helper dd").first());

  await page.locator(`[data-admin-control="host-repair-${env.CHECK}"]`).click();
  const dialog = page.locator("dialog, [role=dialog]").last();
  await dialog.waitFor();
  out.confirm = await words(dialog);
  await dialog.locator(".dialog-buttons button.primary").click();

  // The page opens the fix's job by itself.
  const log = page.locator('[data-admin-control="job-log"]');
  const drawer = page.locator("dialog").filter({ has: log });
  await drawer.getByText(new RegExp(env.RESULT)).waitFor();
  await drawer.getByText("Completed").waitFor();
  out.drawer = await words(drawer);

  await page.goto(env.BASE + "/?admin=jobs");
  await page.locator('tr[data-job-id][data-job-state="done"]').waitFor();
  out.jobs = await page.locator("tr[data-job-id]").count();

  await page.goto(env.BASE + "/?admin=host");
  await check.waitFor({ state: "attached" });
  await checkAgain();
  out.after = await read();

  console.log(JSON.stringify(out));
  await browser.close();
})().catch(async (error) => {
  // What the page said instead is the reason it did not go on.
  if (page) console.error(await page.locator("body").innerText().catch(() => ""));
  console.error(error);
  process.exit(1);
});
