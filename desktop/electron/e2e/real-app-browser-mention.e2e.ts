// `@Browser` in Work's composer on the packaged app and the real `ragon app-server` (tracker #526):
// with `browser_use` off in the user's own settings and `[features] browser_composer` on, naming the
// browser in a new chat gives that one chat the browser's tools; with the switch off nothing changes.
// Another server in the same home, as an editor starts one, changes nothing either (#4235).
// What counts is what the model is offered: the tools in the request the stand-in model server gets.
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";
import { closeDriven, launchOverCdp, type DrivenApp } from "./debug-port";
import { appEnv, packagedExe, startServerBeside, welcomed } from "./real-app-session";
import { startStub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

const browserMention = (enabled: boolean, beside = false) => async () => {
  test.setTimeout(180_000);
  const node = await startStub("pong");
  let app: DrivenApp | null = null;
  let endBeside = () => {};
  try {
    app = await launchOverCdp(packagedExe(), appEnv(node.url), 90_000, (home) => {
      welcomed(home);
      fs.writeFileSync(path.join(home, ".ragon", "config.toml"), `[features]\nbrowser_use = false\nbrowser_composer = ${enabled}\n`);
    }, (home) => ["--work", "--cwd", home]);
    const { page } = app;
    const available = enabled && process.platform !== "win32";
    const composer = page.getByRole("textbox", { name: "Message", exact: true });
    // The request that carries this message, and whether it offers the browser's tools.
    const offersBrowser = async (message: string): Promise<boolean> => {
      const sent = () => node.requests.find((body) => JSON.stringify((body.input as unknown[] | undefined)?.at(-1) ?? "").includes(message) && Array.isArray(body.tools) && body.tools.length > 0);
      await composer.fill(message);
      await page.keyboard.press("Enter");
      await expect.poll(() => sent() !== undefined, { timeout: 60_000 }).toBe(true);
      await expect(page.getByText("pong", { exact: true })).toBeVisible({ timeout: 60_000 });
      return (sent()!.tools as { name?: string }[]).some((tool) => tool.name === "browser_open");
    };
    const willTurnOn = page.getByText("Sending this message turns it on for this chat only", { exact: false });
    const tooLate = page.getByText("Start a new chat with @Browser to turn it on there.", { exact: false });
    const isOn = page.getByText("Browser use is on for this chat", { exact: false });

    expect(await offersBrowser("Say pong without a browser."), "a chat that does not name the browser").toBe(false);
    if (beside) endBeside = await startServerBeside(app.home, node.url);
    await composer.fill("@Browser open the page.");
    await expect(tooLate).toHaveCount(available ? 1 : 0);

    await composer.fill("");
    await page.getByRole("button", { name: "New chat", exact: true }).first().click();
    await expect(page.getByText("pong", { exact: true })).toHaveCount(0);
    await composer.fill("@Browser open the page.");
    await expect(willTurnOn).toHaveCount(available ? 1 : 0);
    expect(await offersBrowser("@Browser say pong."), "a new chat that names the browser").toBe(available);
    await composer.fill("@Browser once more.");
    await expect(isOn).toHaveCount(available ? 1 : 0);
    if (process.platform === "win32") {
      const dir = path.join(app.home, ".ragon", "browser");
      expect(fs.existsSync(dir) ? fs.readdirSync(dir).filter((name) => name.startsWith("app-server.")) : []).toEqual([]);
    }
  } finally {
    endBeside();
    await closeDriven(app);
    await node.close();
  }
};
test("the browser mention turns the browser on for one new chat", browserMention(true));
test("the browser mention stays when another server starts in the same home", browserMention(true, true));
test("the browser mention does nothing while its switch is off", browserMention(false));
