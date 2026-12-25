// The W19 row's served-model check (servingProblem, debug-port.ts) against the real Settings ›
// Connections table, with the stand-in's two nodes: spark-1 serving, spark-2 known but stopped with
// no model. Needs a display and the Vite build, like the other app specs.
//   npm run e2e -- node-row
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open } from "./backlog-session";
import { inUseNodeProblem, servingProblem } from "./debug-port";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("W19: the in-use row passes while its node serves the model, and fails once the node in use has none", async () => {
  const { page, close } = await open();
  const model = "RadixArk/Qwen3.8-27B-NVFP4";
  try {
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections", exact: true }).click();
    const table = page.getByRole("table", { name: "Nodes" });
    const inUse = table.locator("tr.node.in-use");
    await expect(inUse).toContainText("spark-1");
    expect(servingProblem(await inUse.locator("td.planned-note").innerText(), model, "0.9.1")).toBeNull();
    // The label must be the node's name exactly: "spark" is in "spark-1" but is not that node.
    const label = await inUse.locator("td").first().innerText();
    expect(inUseNodeProblem(label, "spark-1")).toBeNull();
    expect(inUseNodeProblem(label, "spark")).toBe('the node in use is "spark-1", not spark');
    // spark-2 answers with its version but serves no model: the same version must not pass.
    await table.locator("tr", { hasText: "spark-2" }).getByRole("button", { name: "Use" }).click();
    await expect(inUse).toContainText("spark-2");
    const cell = await inUse.locator("td.planned-note").innerText();
    expect(cell).toContain("Ragon 0.9.1");
    expect(servingProblem(cell, model, "0.9.1")).toContain('shows "stopped');
  } finally {
    await close();
  }
});
