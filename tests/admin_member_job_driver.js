// Starts SearXNG on a paired member from Admin > Sidecars in a real browser, reopens the job from the
// Jobs page of that member, reads its log and cancels it, for test_admin_member_job_browser.py.
// Env: BASE, USER, PASSWORD, MEMBER (the member's node id), LOG (text the log must show).
// Prints one JSON object: the job's id and what the page showed at each step.
const { chromium } = require("playwright");
const env = process.env;

let page;

(async () => {
  const browser = await chromium.launch();
  page = await (await browser.newContext({ locale: "en-US" })).newPage();
  page.setDefaultTimeout(30000);
  // A fresh home shows the welcome page, sometimes only after the first click: dismissed as a user would.
  await page.addLocatorHandler(page.locator('.welcome-page button:has-text("Not now")'), (later) => later.click());
  const out = {};

  const target = page.locator('[data-admin-control="target-node"]');
  const open = async (area) => {
    await page.getByRole("button", { name: "Admin", exact: true }).click();
    await target.selectOption(env.MEMBER);
    await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: area, exact: true }).click();
  };
  const log = page.locator('[data-admin-control="job-log"]');
  const drawer = page.locator("dialog").filter({ has: log });
  const words = async (part) => (await part.innerText()).replace(/\s+/g, " ").trim();

  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;

  await open("Sidecars");
  // Clicked as soon as it is there, while the page still reads: a start does not wait for the reads' places (#1235).
  await page.locator('[data-ask-id="searxng.start"]').first().click();
  await drawer.waitFor();
  out.started = await words(drawer);

  // A page opened later has nothing of its own left: what it shows of the job comes from the nodes.
  await page.goto(env.BASE + "/");
  await open("Jobs");
  const row = page.locator("tr[data-job-id]");
  await row.first().waitFor();
  out.jobs = await row.count();
  out.job = await row.first().getAttribute("data-job-id");
  out.row = await words(row.first());
  await row.first().getByRole("button", { name: "View job" }).click();
  await log.getByText(env.LOG).waitFor();
  out.log = (await log.innerText()).trim();
  out.drawer = await words(drawer);

  await drawer.locator('[data-admin-control="job-cancel"]').click();
  await page.locator(`tr[data-job-id="${out.job}"][data-job-state="cancelled"]`).waitFor();
  out.cancelled = await words(row.first());

  console.log(JSON.stringify(out));
  await browser.close();
})().catch(async (error) => {
  // What the page said instead is the reason it did not go on.
  if (page) console.error(await page.locator("body").innerText().catch(() => ""));
  console.error(error);
  process.exit(1);
});
