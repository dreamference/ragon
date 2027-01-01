// Browser tool results and approval decisions in packaged Work (tracker #7158).
import { randomUUID } from "node:crypto";
import http from "node:http";
import type { AddressInfo } from "node:net";
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";
import { closeDriven, launchOverCdp, type DrivenApp } from "./debug-port";
import { appEnv, packagedExe, welcomed } from "./real-app-session";
import { lastCallOutput, startStub, userTexts } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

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
