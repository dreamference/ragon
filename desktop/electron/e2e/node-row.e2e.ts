// The W19 row's served-model check (servingProblem, debug-port.ts) against the real Settings ›
// Connections table, with the stand-in's two nodes: spark-1 serving, spark-2 known but stopped with
// no model. Needs a display and the Vite build, like the other app specs.
//   npm run e2e -- node-row
import fs from "node:fs";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open } from "./backlog-session";
import { inUseNodeProblem, servingProblem } from "./debug-port";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

async function nodes(page: Page) {
  await page.keyboard.press("ControlOrMeta+,");
  await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections", exact: true }).click();
  return page.getByRole("table", { name: "Nodes" });
}

test("W19: the in-use row passes for a serving primary and fails for a stopped primary", async () => {
  const model = "RadixArk/Qwen3.8-27B-NVFP4";
  const serving = await open();
  try {
    const table = await nodes(serving.page);
    const inUse = table.locator("tr.node.in-use");
    await expect(inUse).toContainText("spark-1");
    expect(servingProblem(await inUse.locator("td.planned-note").innerText(), model, "0.9.1")).toBeNull();
    // The label must be the node's name exactly: "spark" is in "spark-1" but is not that node.
    const label = await inUse.locator("td").first().innerText();
    expect(inUseNodeProblem(label, "spark-1")).toBeNull();
    expect(inUseNodeProblem(label, "spark")).toBe('the node in use is "spark-1", not spark');
    const other = table.getByRole("row", { name: /spark-2/ });
    await expect(other).toBeVisible();
    await expect(other.getByRole("button", { name: "Use", exact: true })).toHaveCount(0);
  } finally {
    await serving.close();
  }

  // A different sign-in has spark-2 as its primary. Its matching version must not pass without a model.
  const stopped = await open({ prepare: (home) => fs.writeFileSync(path.join(home, "node-choice"), "spark-2") });
  try {
    const table = await nodes(stopped.page);
    const inUse = table.locator("tr.node.in-use");
    await expect(inUse).toContainText("spark-2");
    const cell = await inUse.locator("td.planned-note").innerText();
    expect(cell).toContain("Ragon 0.9.1");
    expect(servingProblem(cell, model, "0.9.1")).toContain('shows "stopped');
  } finally {
    await stopped.close();
  }
});
