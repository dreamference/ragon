// Bar W19 (owner answers Q70, Q71): the PACKAGED app on a client (Windows or macOS) driven through
// its debug port against a Windows node, on every build, with no person at the screen. It extends
// the gate's E7 (gate-signin.e2e.ts) with what a node's user sees of the node: the app reports the
// build's version, signs in as the gate's test user, finds the node in use under Settings >
// Connections with its served model and Ragon version (the node answered, through the pairing this
// client made with `ragon node pair`), and signs out. Every assertion goes into a machine-readable
// result (RAGON_GATE_RESULT) with the build, so a box run leaves evidence, not a screenshot.
//
// Skipped unless RAGON_GATE_E7_DIR (a mode-700 folder holding `user` and `pass`) and
// RAGON_GATE_PIECES=1 are set.
//   RAGON_GATE_NODE          the node's name (required)
//   RAGON_GATE_NODE_MODEL    the model the node must be serving, as the Nodes table shows it (required)
//   RAGON_GATE_VERSION       the version the app must report (required)
//   RAGON_GATE_NODE_VERSION  the version the node must report (optional)
//   RAGON_GATE_RESULT        where the JSON result goes (optional)
//   RAGON_GATE_APP           the packaged executable (default: the installed app)
import { expect, test, type Page } from "@playwright/test";
import { appVersionLine, closeDriven, confirmPrimary, credentials, expectSignedInAs, launchOverCdp, nodesTableInUseProblem, packagedApp, servingProblem, welcomed, type Assertion, type DrivenApp, writeResult } from "./debug-port";

const dir = process.env.RAGON_GATE_E7_DIR ?? "";
test.skip(!dir || process.env.RAGON_GATE_PIECES !== "1", "the Windows node's desktop row only (RAGON_GATE_E7_DIR and RAGON_GATE_PIECES=1)");

async function signIn(page: Page, user: string, password: string): Promise<void> {
  await expect(page.locator(".account-gate #account-username")).toBeVisible({ timeout: 90_000 });
  await page.locator("#account-username").fill(user);
  await page.locator("#account-password").fill(password);
  await page.locator(".account-gate button[type=submit]").click();
  await expectSignedInAs(page, user);
}

test("W19: the packaged app signs in, sees the Windows node serving, and signs out", async () => {
  test.setTimeout(300_000);
  const node = process.env.RAGON_GATE_NODE ?? "";
  const version = process.env.RAGON_GATE_VERSION ?? "";
  const nodeVersion = process.env.RAGON_GATE_NODE_VERSION ?? "";
  const model = process.env.RAGON_GATE_NODE_MODEL ?? "";
  expect(node, "RAGON_GATE_NODE").not.toBe("");
  expect(model, "RAGON_GATE_NODE_MODEL").not.toBe("");
  expect(version, "RAGON_GATE_VERSION").not.toBe("");
  const { user, password } = credentials(dir);
  const exe = packagedApp();
  const assertions: Assertion[] = [];
  // Each step is recorded; a failed one does not hide the ones after it that can still run.
  const step = async (name: string, run: () => Promise<void>, needed = false): Promise<boolean> => {
    try {
      await run();
      assertions.push({ name, ok: true });
      return true;
    } catch (error) {
      assertions.push({ name, ok: false, detail: String(error instanceof Error ? error.message : error).split("\n")[0] });
      if (needed) throw error;
      return false;
    }
  };

  let app = null as DrivenApp | null;
  try {
    await step("version", async () => expect(appVersionLine(exe)).toBe(`Ragon ${version}`));
    await step("debug port", async () => {
      app = await launchOverCdp(exe, {}, 60_000, (home) => {
        welcomed(home);
        confirmPrimary(exe, node, home);
      });
    }, true);
    const page = app!.page;
    await step("sign in", () => signIn(page, user, password), true);
    await step("node in use and serving", async () => {
      await page.keyboard.press("ControlOrMeta+,");
      await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections", exact: true }).click();
      // The one row in use, and its label is the node's name exactly (another node whose name
      // contains it does not pass).
      await expect.poll(() => nodesTableInUseProblem(page, node), { timeout: 60_000 }).toBeNull();
      const row = page.getByRole("table", { name: "Nodes" }).locator("tr.node.in-use");
      // The node serves the expected model: a loading, stopped or silent node shows its state
      // there instead, and fails (node-row.e2e.ts checks this against the real table).
      const cell = row.locator("td.planned-note");
      await expect.poll(async () => servingProblem(await cell.innerText(), model, nodeVersion), { timeout: 120_000 }).toBeNull();
      await page.keyboard.press("Escape");
    });
    await step("sign out", async () => {
      await page.getByRole("button", { name: "Account", exact: true }).click();
      const logOut = page.getByRole("menuitem", { name: /^Log out/ });
      await expect(logOut.locator(".menu-key")).toContainText(`Signed in as ${user} (`);
      await logOut.click();
      await expect(page.locator(".account-gate #account-username")).toBeVisible({ timeout: 60_000 });
    });
  } finally {
    writeResult(process.env.RAGON_GATE_RESULT, { version, exe, node }, assertions);
    await closeDriven(app);
  }
  expect(assertions.filter((a) => !a.ok)).toEqual([]);
});
