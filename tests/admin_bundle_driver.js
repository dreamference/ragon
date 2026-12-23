// Makes and downloads a support bundle through the shipped Admin > Host page in a real browser.
// Env: BASE, USER, PASSWORD, SAVE (where the download goes), and optionally JOBS: the node's admin-jobs
// folder, whose bundle is damaged between "ready" and "download". Prints one JSON object.
const fs = require("fs");
const path = require("path");
const { chromium } = require("playwright");
const env = process.env;

(async () => {
  const browser = await chromium.launch();
  const context = await browser.newContext({ acceptDownloads: true, locale: "en-US" });
  const page = await context.newPage();
  page.setDefaultTimeout(60000);
  const downloads = [];
  page.on("download", (item) => downloads.push(item));

  await page.goto(env.BASE + "/");
  await page.fill("#username", env.USER);
  await page.fill("#password", env.PASSWORD);
  const landed = page.waitForNavigation();
  await page.press("#password", "Enter");
  await landed;

  await page.getByRole("button", { name: "Admin", exact: true }).click();
  await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: "Host", exact: true }).click();
  await page.getByRole("button", { name: "Make a support bundle" }).click();
  await page.getByText(/Support bundle ready: /).waitFor();

  if (env.JOBS) {
    for (const job of fs.readdirSync(env.JOBS)) {
      const archive = path.join(env.JOBS, job, "bundle.tar.gz");
      if (fs.existsSync(archive)) fs.appendFileSync(archive, "damaged after it was checked");
    }
  }

  const button = page.getByRole("button", { name: "Download support bundle" });
  await button.click();
  const outcome = page.getByText(/Saved .* to this machine\.|Support bundle could not be prepared or downloaded\./);
  await outcome.waitFor();
  // A save the page claims must also reach the browser; give a late one time to show up.
  await page.waitForTimeout(1500);
  const out = { message: (await outcome.innerText()).trim(), downloads: downloads.length };
  if (downloads.length) {
    out.name = downloads[0].suggestedFilename();
    await downloads[0].saveAs(env.SAVE);
  }
  console.log(JSON.stringify(out));
  await browser.close();
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
