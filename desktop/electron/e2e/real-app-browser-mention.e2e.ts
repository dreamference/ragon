// `@Browser` in Work's composer on the packaged app and the real `ragon app-server` (tracker #526):
// with `browser_use` off in the user's own settings and `[features] browser_composer` on, naming the
// browser in a new chat gives that one chat the browser's tools; with the switch off nothing changes.
// Another server in the same home, as an editor starts one, changes nothing either (#4235).
// What counts is what the model is offered: the tools in the request the stand-in model server gets.
import { randomUUID } from "node:crypto";
import http from "node:http";
import type { AddressInfo } from "node:net";
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";
import { closeDriven, launchOverCdp, type DrivenApp } from "./debug-port";
import { appEnv, packagedExe, startServerBeside, welcomed } from "./real-app-session";
import { lastCallOutput, startStub, userTexts } from "./real-stub";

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

test("the packaged Work chat shows the browser result and honors both decisions (#7158)", async () => {
  test.setTimeout(180_000);
  const chromium = process.env.RAGON_BROWSER_EXECUTABLE;
  if (!chromium || !path.isAbsolute(chromium)) {
    throw new Error("the release gate must supply its sandboxed Chromium executable");
  }
  fs.accessSync(chromium, fs.constants.X_OK);

  const fact = `Fixture reference ${randomUUID()}`;
  const button = "Submit fixture receipt";
  const saved = "Fixture receipt recorded";
  const denied = "not sent: denied by the user";
  const posted: string[] = [];
  const site = http.createServer((req, res) => {
    res.setHeader("Content-Type", "text/html; charset=utf-8");
    if (req.method === "GET" && (req.url === "/allow" || req.url === "/deny")) {
      res.end(`<!doctype html><title>${fact}</title><h1>${fact}</h1>
        <form method="post" action="${req.url}/submit"><button>${button}</button></form>`);
    } else if (req.method === "POST") {
      posted.push(req.url ?? "");
      res.end(`<!doctype html><title>${saved}</title><h1>${saved}</h1>`);
    } else {
      res.writeHead(404).end();
    }
  });
  const origin = await new Promise<string>((resolve, reject) => {
    site.once("error", reject);
    site.listen(0, "127.0.0.1", () => resolve(`http://127.0.0.1:${(site.address() as AddressInfo).port}`));
  });

  const browserCall = (name: string, args: Record<string, string>) => ({
    type: "function_call",
    namespace: "mcp__ragon_browser",
    name,
    arguments: JSON.stringify(args),
  });
  let app: DrivenApp | null = null;
  let node: Awaited<ReturnType<typeof startStub>> | undefined;
  try {
    node = await startStub((request) => {
      const turn = userTexts(request).at(-1) ?? "";
      const result = lastCallOutput(request);
      if (!result) {
        const fixture = turn.includes("first receipt") ? "allow" : "deny";
        return browserCall("browser_open", { url: `${origin}/${fixture}` });
      }
      if (result.includes(saved) || result.includes(denied)) return "Fixture turn complete.";
      const ref = /Submit fixture receipt[^\n]*?\[ref=([^\]]+)\]/.exec(result)?.[1];
      if (result.includes(fact) && ref) return browserCall("browser_click", { ref, element: button });
      return "Browser did not return the fixture.";
    }, "sglang");
    app = await launchOverCdp(packagedExe(), {
      ...appEnv(node.url),
      RAGON_BROWSER_UNATTENDED_LOG: undefined,
    }, 90_000, (home) => {
      welcomed(home);
      fs.writeFileSync(path.join(home, ".ragon", "config.toml"), "[features]\nbrowser_use = false\nbrowser_composer = true\n");
      // Use the ordinary clean-browser discovery path in the disposable profile.
      const browser = path.join(home, ".ragon", "browser");
      fs.mkdirSync(path.join(browser, "bin"), { recursive: true });
      fs.symlinkSync(chromium, path.join(browser, "bin", "chromium"));
      fs.writeFileSync(path.join(browser, "policy.toml"), 'browser = "clean"\n');
    }, (home) => ["--work", "--cwd", home]);

    const { page } = app;
    for (const [message, decision, output] of [
      ["first receipt", "Allow once", saved],
      ["second receipt", "Deny", denied],
    ] as const) {
      if (decision === "Deny") await page.getByRole("button", { name: "New chat", exact: true }).first().click();
      const requestStart = node.requests.length;
      await page.getByRole("textbox", { name: "Message", exact: true }).fill(`@Browser submit the ${message}.`);
      await page.keyboard.press("Enter");
      const opened = page.locator('.browser-card[data-browser-tool="browser_open"].status-completed');
      await opened.getByText(/^Page snapshot/).click({ timeout: 60_000 });
      await expect(opened.locator(".browser-page-text").filter({ hasText: fact })).toBeVisible();
      const outputs = () => node!.requests.slice(requestStart).map(lastCallOutput);
      await expect.poll(() => outputs().some((result) => result.includes(fact)), {
        timeout: 60_000,
      }).toBe(true);

      const approval = page.locator(".browser-approval");
      await expect(approval).toBeVisible({ timeout: 60_000 });
      expect(posted).toEqual(decision === "Allow once" ? [] : ["/allow/submit"]);
      await approval.getByRole("button", { name: decision, exact: true }).click();
      await expect(approval).toHaveCount(0);
      await expect(page.getByText("Fixture turn complete.", { exact: true })).toBeVisible({ timeout: 60_000 });
      expect(outputs().some((result) => result.includes(output))).toBe(true);
      const click = page.locator('.browser-card[data-browser-tool="browser_click"]');
      if (decision === "Allow once") {
        await expect(click).toHaveClass(/\bstatus-completed\b/);
        await click.getByText(/^Page snapshot/).click();
        await expect(click.locator(".browser-page-text").filter({ hasText: saved })).toBeVisible();
      } else {
        await expect(click.getByText(denied, { exact: false })).toBeVisible();
      }
      expect(posted).toEqual(["/allow/submit"]);
    }
  } finally {
    try {
      await closeDriven(app);
    } finally {
      await node?.close();
      await new Promise<void>((resolve) => site.close(() => resolve()));
    }
  }
});
