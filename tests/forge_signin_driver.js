// Drives Forgejo's "sign in with Ragon" in a real browser. Usage: node forge_signin_driver.js
// Env: BASE, USER, PASSWORD. Signs in to `ragon web`, opens the forge's sign-in page, presses its
// Ragon link, allows it, and prints one JSON object with the page it landed on and its reload.
const { chromium } = require("playwright");
const env = process.env;
(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext()).newPage();
  page.setDefaultTimeout(30000);
  const out = {};
  const signIn = async () => {
    await page.fill("#username", env.USER);
    await page.fill("#password", env.PASSWORD);
    await page.press("#password", "Enter");
  };
  const shown = async () => ({
    path: new URL(page.url()).pathname,
    title: await page.title(),
    profile: await page.locator(`#navbar a[href="/forge/${env.USER}"]`).first().getAttribute("href"),
  });
  try {
    out.stranger = (await page.goto(env.BASE + "/forge/user/login")).status();
    await page.goto(env.BASE + "/");
    const landed = page.waitForNavigation();
    await signIn();
    await landed;
    await page.waitForLoadState("load");
    await page.goto(env.BASE + "/forge/user/login");
    await page.locator('a[href="/forge/user/oauth2/ragon"]').click();
    // The authorize page may ask for the password again before it shows Allow.
    await page.locator("#authorize:not([hidden]) #do-allow, #signin:not([hidden]) #do-signin").first().waitFor();
    if (await page.locator("#do-signin").isVisible()) await signIn();
    await page.locator("#do-allow").click();
    await page.waitForURL((url) => url.pathname === "/forge/");
    out.landed = await shown();
    await page.reload();
    out.reloaded = await shown();
  } catch (error) {
    out.error = String(error.message).slice(0, 600);
    out.url = page.url().replace(/\?.*/, "?...");
    out.page = (await page.evaluate(() => document.body.innerText.replace(/\s+/g, " ")).catch(() => "")).slice(0, 700);
  }
  console.log(JSON.stringify(out));
  await browser.close();
})();
