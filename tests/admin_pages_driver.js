// Drives Admin pages of the shipped web app in a real browser, for test_admin_pages_browser.py.
// Usage: node admin_pages_driver.js restart | power | panes
// Env: BASE, USER, PASSWORD, NODE_NAME; SERVICE (restart); BUTTON (power).
// Prints one JSON object: what the page said after each step.
const { chromium } = require("playwright");
const env = process.env;

(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext({ locale: "en-US" })).newPage();
  page.setDefaultTimeout(20000);
  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;

  const dialog = page.getByRole("dialog");
  const button = (name) => page.getByRole("button", { name, exact: true });
  const open = async (area) => {
    await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: area, exact: true }).click();
  };
  const words = async (part) => (await part.innerText()).replace(/\s+/g, " ").trim();
  const confirm = async () => {
    const password = dialog.locator("input[type=password]");
    if (await password.count()) await password.fill(env.PASSWORD);
    const name = dialog.getByTestId("confirm-node-name");
    if (await name.count()) await name.fill(env.NODE_NAME);
    await dialog.locator(".dialog-buttons button").last().click();
  };
  const out = {};
  await button("Admin").click();

  if (process.argv[2] === "restart") {
    await open("Services");
    const restart = button("Restart service");
    await page.locator('[data-admin-control="power.service"]').selectOption(env.SERVICE);
    await restart.click();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await dialog.waitFor({ state: "hidden" });
    await restart.click();
    out.asked = await words(dialog);
    await confirm();
    out.said = await words(page.getByRole("status").filter({ hasText: "ragon-" }));
  } else if (process.argv[2] === "power") {
    await open("Services");
    await button(env.BUTTON).click();
    out.refused = await words(page.getByRole("status").filter({ hasText: "running" }));
    out.askedWhenRefused = await dialog.count();
    await page.getByLabel("Force while a job runs").check();
    await button(env.BUTTON).click();
    out.asked = await words(dialog);
    const sent = page.waitForRequest((request) => request.method() === "POST" && request.url().includes("/nodes/"));
    await confirm();
    const request = await sent;
    out.sent = { path: new URL(request.url()).pathname, force: request.postDataJSON().force };
  } else if (process.argv[2] === "panes") {
    // Each pane draws its frame before the node has answered; a value of the node's tells the two apart.
    const shown = { Backups: "Next run", Forge: "Read-only mirror", Sidecars: "Node config file Air-gapped" };
    for (const [area, value] of Object.entries(shown)) {
      await open(area);
      const main = page.locator("main");
      const deadline = Date.now() + 15000;
      while (!(await words(main)).includes(value) && Date.now() < deadline) await page.waitForTimeout(200);
      out[area] = await words(main);
    }
  }
  console.log(JSON.stringify(out));
  await browser.close();
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
