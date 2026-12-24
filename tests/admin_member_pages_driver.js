// Works on a selected member from Admin's Energy, Dashboard, Audit and Settings pages in a real browser,
// for test_admin_member_job_browser.py.
// Env: BASE, USER, PASSWORD, FLOW (one of the names in `flows`), PRIMARY and MEMBER (node ids).
// Prints one JSON object: what the page showed at each step.
const { chromium } = require("playwright");
const fs = require("fs");
const env = process.env;

let page;
const refusals = [];

const open = async (area, node = env.MEMBER) => {
  // A fresh page holds nothing of its own: what it shows comes from the nodes.
  await page.goto(env.BASE + "/");
  await page.getByRole("button", { name: "Admin", exact: true }).click();
  await page.locator('[data-admin-control="target-node"]').selectOption(node);
  await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: area, exact: true }).click();
};
const ask = (id) => page.locator(`[data-ask-id="${id}"]`);
const control = (id) => page.locator(`[data-admin-control="${id}"]`);
const said = (text) => page.getByRole("status").filter({ hasText: text }).first().waitFor();
const confirm = async () => {
  await page.locator('dialog button.primary, dialog [data-testid="ask-confirm"]').first().click();
};

const quietHours = async (node, from, to) => {
  await open("Energy", node);
  await ask("quiet-hours.set.from").fill(from);
  await ask("quiet-hours.set.to").fill(to);
  await ask("quiet-hours.set").click();
  await said(`${from}`);
};

const flows = {
  async energy(out) {
    const shown = async () => {
      await open("Energy");
      await page.locator('button[data-ask-part="quiet-hours.set"]').waitFor();
      await page.waitForLoadState("networkidle");
      return [await ask("quiet-hours.set.from").inputValue(), await ask("quiet-hours.set.to").inputValue()];
    };
    if (env.STEP === "save") await quietHours(env.MEMBER, "22:00", "06:00");
    else {
      await open("Energy");
      await page.locator('button[data-ask-part="quiet-hours.set"]:enabled').click();
      await said("off");
    }
    out.reloaded = await shown();
  },

  async dashboard(out) {
    await open("Dashboard");
    const card = page.locator(`[data-node="${env.MEMBER}"]`);
    const problem = page.locator('li[data-problem-kind="backup-failed"]');
    await problem.waitFor();
    out.problems = await problem.allInnerTexts();
    await problem.getByRole("button", { name: "Back up now" }).click();
    await confirm();
    // The job's own drawer opens over the page; the problem is gone once the member has made its backup.
    await page.locator("dialog").getByRole("button", { name: "Close", exact: true }).click();
    await problem.waitFor({ state: "detached" });
    await card.getByLabel("New tag for Attic").fill("attic-tag");
    await card.getByRole("button", { name: "Add tag" }).click();
    await confirm();
    await card.getByText("attic-tag", { exact: true }).waitFor();

    await open("Dashboard");
    await card.getByText("attic-tag", { exact: true }).waitFor();
    out.tags = {};
    for (const node of [env.PRIMARY, env.MEMBER]) {
      out.tags[node] = await page.locator(`[data-node="${node}"] .admin-tag > span`).allInnerTexts();
    }
    const backup = card.locator('[data-ask-id="fact.dashboard.last-backup"]').filter({ hasNotText: "None" });
    out.backup = await backup.innerText();
    out.problemsAfter = await problem.count();
  },

  async audit(out) {
    await quietHours(env.PRIMARY, "21:00", "05:00");
    await quietHours(env.MEMBER, "22:00", "06:00");
    await open("Audit");
    const saved = async (button) => {
      const [file] = await Promise.all([page.waitForEvent("download"), control(button).click()]);
      const lines = fs.readFileSync(await file.path(), "utf8").trim().split("\n").map((line) => JSON.parse(line));
      return { name: file.suggestedFilename(), lines };
    };
    const day = (ago) => new Date(Date.now() - ago * 86400000).toISOString().slice(0, 10);
    await ask("audit.search.from").fill(day(1));
    await ask("audit.search.to").fill(day(0));
    await ask("audit.search.node").selectOption(env.MEMBER);
    await ask("audit.search.action").fill("quiet-hours.set");
    await control("audit.search").click();
    await page.waitForLoadState("networkidle");
    await page.locator(".admin-audit table tbody tr").first().waitFor();
    out.rows = await page.locator(".admin-audit table tbody tr").allInnerTexts();
    out.results = await saved("audit.export-results");
    out.period = await saved("audit.export-period");
  },

  async settings(out) {
    const field = control("setting-nightShift-bestOf");
    const group = async () => {
      await open("Settings");
      await control("settings.group").selectOption("nightShift");
      await field.waitFor();
    };
    await group();
    if (env.STEP === "save") {
      await field.fill("5");
      await control("settings.save").click();
      await page.locator(".admin-settings p[role=status]").waitFor();
      await group();
      out.reloaded = await field.inputValue();
      return;
    }
    await field.fill("99");
    out.outOfRangeCanBeSaved = await control("settings.save").isEnabled();
    // The page sends only what is in range, so the value the member must refuse is put in on the way.
    out.sent = 0;
    await page.route("**/*", async (route) => {
      const body = route.request().postData();
      if (!body || !body.includes('"bestOf":7')) return route.continue();
      out.sent += 1;
      return route.continue({ postData: body.replace('"bestOf":7', '"bestOf":99') });
    });
    await field.fill("7");
    await control("settings.save").click();
    const status = page.locator(".admin-settings p[role=status]");
    await status.waitFor();
    out.refused = await status.innerText();
  },
};

(async () => {
  const browser = await chromium.launch();
  page = await (await browser.newContext({ locale: "en-US" })).newPage();
  page.setDefaultTimeout(30000);
  // A fresh home shows the welcome page, sometimes only after the first click: dismissed as a user would.
  await page.addLocatorHandler(page.locator('.welcome-page button:has-text("Not now")'), (later) => later.click());
  page.on("response", async (reply) => {
    if (!reply.url().includes("/admin")) return;
    const text = await reply.text().catch(() => "");
    if (reply.status() >= 400 || text.includes('"ok":false')) refusals.push(`${reply.status()} ${reply.url()} ${text.slice(0, 300)}`);
  });
  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;

  const out = {};
  await flows[env.FLOW](out);
  console.log(JSON.stringify(out));
  await browser.close();
})().catch(async (error) => {
  // What the page said instead is the reason it did not go on.
  if (page) console.error(await page.locator("body").innerText().catch(() => ""));
  // The nodes' own refusals come last, where a shortened report still shows them.
  console.error(error);
  console.error(refusals.slice(-12).join("\n"));
  process.exit(1);
});
