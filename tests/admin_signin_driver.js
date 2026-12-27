// Drives Admin > Accounts > "Enterprise sign-in" of the shipped web app in a real browser.
// Usage: node admin_signin_driver.js approve-link | endpoints | mode | company | account-users
// Env: BASE, USER, PASSWORD, NODE_NAME; LINKED (approve-link); DEAD_ISSUER and ISSUER (endpoints).
// Prints one JSON object: what the page said after each step.
const { chromium } = require("playwright");
const env = process.env;

(async () => {
  const browser = await chromium.launch();
  const page = await (await browser.newContext({ locale: "en-US" })).newPage();
  page.setDefaultTimeout(20000);
  await page.goto(env.BASE + "/");
  if (process.argv[2] === "company") {
    // With the company account: to the provider and back, and the front page opens.
    const opened = page.waitForResponse((r) => r.request().isNavigationRequest() && r.url() === env.BASE + "/" && r.status() === 200);
    await page.locator("#do-company").click();
    await opened;
  } else {
    await page.fill("#username", env.USER);
    await page.fill("#password", env.PASSWORD);
    const landed = page.waitForNavigation();
    await page.press("#password", "Enter");
    await landed;
  }

  if (process.argv[2] === "account-users") {
    // The administrator's own Account page: the list of every account the node holds.
    await page.goto(env.BASE + "/account");
    await page.waitForSelector("#users tr");
    const rows = await page.evaluate(() => [...document.querySelectorAll("#users tr")].map((r) => [...r.cells].map((c) => c.textContent)));
    console.log(JSON.stringify({ rows }));
    await browser.close();
    return;
  }
  const area = page.getByRole("region", { name: "Enterprise sign-in", exact: true });
  const part = (name) => area.getByRole("region", { name, exact: true });
  const open = async () => {
    await page.getByRole("button", { name: "Admin", exact: true }).click();
    await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: "Accounts", exact: true }).click();
    await part("Status").waitFor();
  };
  const reload = async () => {
    await page.reload();
    const nav = page.getByRole("navigation", { name: "Areas" });
    await page.getByRole("button", { name: "Admin", exact: true }).or(nav).first().waitFor();
    if (!(await part("Status").isVisible())) await open();
  };
  // Every change asks for the admin's own password; a protection switched off also for the node's name.
  const confirm = async (password = env.PASSWORD) => {
    const dialog = page.getByRole("dialog");
    await dialog.locator("input[type=password]").fill(password);
    const name = dialog.getByTestId("confirm-node-name");
    if (await name.count()) await name.fill(env.NODE_NAME);
    await dialog.locator(".dialog-buttons button").last().click();
  };
  // The message of the last change: `status` when it was made, `alert` when it was refused.
  const said = async (role, text) => {
    const line = area.locator(`:scope > [role=${role}]`).filter({ hasText: text });
    await line.waitFor();
    return (await line.innerText()).trim();
  };
  const status = async () => (await part("Status").innerText()).replace(/\s+/g, " ");
  const links = async () => (await part("Links").innerText()).replace(/\s+/g, " ");
  const provider = async () => (await part("Provider settings").innerText()).replace(/\s+/g, " ");
  const out = {};
  await open();

  if (process.argv[2] === "approve-link") {
    out.before = await links();
    await part("Links").getByRole("button", { name: "Approve link" }).click();
    await confirm();
    await part("Links").getByText("waiting for review").waitFor({ state: "hidden" });
    await reload();
    out.after = await links();
  } else if (process.argv[2] === "endpoints") {
    const stage = async (issuer) => {
      await part("Provider settings").getByLabel("Issuer").fill(issuer);
      await part("Provider settings").getByRole("button", { name: "Stage settings" }).click();
      await confirm();
      await part("Status").getByText("Staged settings are waiting").waitFor();
      await area.locator(":scope > [role=status]").waitFor();
    };
    await stage(env.DEAD_ISSUER);
    await part("Provider settings").getByRole("button", { name: "Read endpoints from the issuer" }).click();
    await confirm();
    out.refused = await said("alert", /\S/);
    out.afterRefusal = await provider();
    await stage(env.ISSUER);
    await part("Provider settings").getByRole("button", { name: "Read endpoints from the issuer" }).click();
    await confirm();
    await part("Provider settings").getByText("These endpoints are NOT approved yet.").waitFor();
    await part("Provider settings").getByRole("button", { name: "Approve endpoints" }).click();
    await confirm();
    await part("Provider settings").getByText("These endpoints are approved.").waitFor();
    await reload();
    out.after = await provider();
  } else {
    // The sign-in screen, as somebody who is not signed in sees it.
    const signinOffersCompany = async () => {
      const visitor = await (await browser.newContext({ locale: "en-US" })).newPage();
      const answered = visitor.waitForResponse((r) => new URL(r.url()).pathname === "/auth/enterprise/mode");
      await visitor.goto(env.BASE + "/signin");
      await answered;
      await visitor.waitForTimeout(500);
      const shown = await visitor.locator("#do-company").isVisible();
      await visitor.context().close();
      return shown;
    };
    const change = async (mode) => {
      const form = part("Mode").or(part("Enforcement")).or(area.locator("section").filter({ has: page.getByLabel("Mode to switch to") })).first();
      await form.getByLabel("Mode to switch to").selectOption(mode);
      const acknowledge = form.getByRole("checkbox");
      if (await acknowledge.count()) await acknowledge.check();
      await form.getByRole("button", { name: "Switch mode" }).click();
    };
    if (process.argv[2] === "company") {
      await change("off");
      await confirm("not the password of this admin");
      out.refused = await said("alert", /\S/);
      out.status = await status();
      console.log(JSON.stringify(out));
      await browser.close();
      return;
    }
    const seen = async () => ({ status: await status(), company: await signinOffersCompany() });
    out.start = await seen();
    await change("off");
    await confirm("not the password of this admin");
    out.refused = await said("alert", /\S/);
    await reload();
    out.afterRefusal = await seen();
    await change("off");
    await confirm();
    await part("Status").getByText("Mode: Off").waitFor();
    await reload();
    out.off = await seen();
    await change("optional");
    await confirm();
    await part("Status").getByText("Mode: Optional").waitFor();
    await reload();
    out.optional = await seen();
  }
  console.log(JSON.stringify(out));
  await browser.close();
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
