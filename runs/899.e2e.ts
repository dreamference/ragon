import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { isIP } from "node:net";
import { appVersionLine, closeDriven, launchOverCdp, welcomed } from "./debug-port";

test("the direct native node advertises an update until the client reaches its version", async () => {
  test.setTimeout(240_000);
  const endpoint = new URL(process.env.RAGON_RUN_UPDATE_NODE ?? "");
  expect(["http:", "https:"]).toContain(endpoint.protocol);
  expect(endpoint.username || endpoint.password).toBe("");
  expect(isIP(endpoint.hostname.replace(/^\[|\]$/g, ""))).not.toBe(0);
  const current = process.env.RAGON_GATE_APP!;
  const updated = process.env.RAGON_RUN_UPDATED_APP!;
  const version = appVersionLine(updated).replace(/^Ragon /, "");
  expect(appVersionLine(current)).not.toBe(appVersionLine(updated));

  const response = await fetch(new URL("/ragon/v1/version", endpoint), { redirect: "error", signal: AbortSignal.timeout(10_000) });
  expect(response.ok).toBe(true);
  expect((await response.json()).version).toBe(version);

  for (const [exe, enabled, visible] of [
    [current, true, true], [current, false, false], [updated, true, false],
  ] as const) {
    const app = await launchOverCdp(exe, { DREAMFERENCE_VLLM_HOST: endpoint.href, RAGON_HIDDEN: "1" }, 60_000, home => {
      welcomed(home);
      const config = path.join(home, ".ragon");
      fs.mkdirSync(config, { recursive: true });
      fs.writeFileSync(path.join(config, "config.toml"), `[features]\ndesktop_update_notice = ${enabled}\n`);
    });
    try {
      await expect(app.page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 60_000 });
      const notice = app.page.getByText(`Ragon ${version} is available.`, { exact: false });
      const update = app.page.getByRole("button", { name: "Copy update command" });
      if (visible) {
        await expect(notice).toBeVisible({ timeout: 10_000 });
        await expect(update).toBeVisible();
      } else {
        await expect(notice).toBeHidden();
        await expect(update).toBeHidden();
      }
    } finally {
      await closeDriven(app);
    }
  }
});
