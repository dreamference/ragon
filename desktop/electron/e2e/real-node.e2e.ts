// Desktop account flows against a REAL node: the built app starts the real `ragon app-server`, whose
// account calls reach the real accounts service of a scratch node (see real-node.ts). Nothing here is a
// stand-in. Skipped unless RAGON_E2E_REAL_NODE=1. Needs a display (xvfb) and the Vite build.
//   RAGON_E2E_REAL_NODE=1 npm run e2e -- real-node
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main } from "./backlog-session";
import { enabled, expectSignedInAs, openApp, scratchNode } from "./real-node";

test.skip(!enabled || !fs.existsSync(main), "needs RAGON_E2E_REAL_NODE=1 and the Vite build (npm run package)");
test.afterAll(closeLeftovers);

test("first account: the gate on a node with no accounts creates the first one, an admin, in the real accounts service", async () => {
  test.setTimeout(240_000);
  const node = await scratchNode();
  const app = await openApp(node);
  try {
    const gate = app.page.locator(".account-gate");
    await expect(gate.locator("#account-confirm")).toBeVisible({ timeout: 90_000 });
    await gate.locator("#account-username").fill("first-owner");
    await gate.locator("#account-password").fill("first-owner-secret-1");
    await gate.locator("#account-confirm").fill("first-owner-secret-1");
    await gate.locator("button[type=submit]").click();
    await expectSignedInAs(app.page, "first-owner");
    // The real accounts service holds it, as the node's admin.
    expect(node.admin(["node", "user", "list"])).toMatch(/first-owner\s+admin/);
  } finally {
    await app.close();
    await node.close();
  }
});
