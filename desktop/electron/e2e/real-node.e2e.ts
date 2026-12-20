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

test("must_change: a one-time password from `ragon-admin node user reset` signs in only to set a new one", async () => {
  test.setTimeout(240_000);
  const node = await scratchNode();
  // An existing admin (so the gate is the sign-in face, not the first-account one) and a plain user.
  node.admin(["node", "user", "add", "boss"], "boss-secret-1\nboss-secret-1\n");
  node.admin(["node", "user", "add", "carol"], "carol-old-secret-1\ncarol-old-secret-1\n");
  const reset = node.admin(["node", "user", "reset", "carol"]);
  const oneTime = /\(shown once\):\s*(\S+)/.exec(reset)?.[1] ?? "";
  expect(oneTime, "the one-time password reset printed").not.toBe("");
  const app = await openApp(node);
  try {
    const gate = app.page.locator(".account-gate");
    await expect(gate.locator("#account-username")).toBeVisible({ timeout: 90_000 });
    await gate.locator("#account-username").fill("carol");
    await gate.locator("#account-password").fill(oneTime);
    await gate.locator("button[type=submit]").click();
    // The real accounts service says the next sign-in must set a new password: the gate asks for one
    // (a new password and its confirmation) instead of answering "wrong password", and signs in with it.
    await expect(gate.locator("#account-confirm")).toBeVisible({ timeout: 30_000 });
    await gate.locator("#account-password").fill("carol-new-secret-2");
    await gate.locator("#account-confirm").fill("carol-new-secret-2");
    await gate.locator("button[type=submit]").click();
    await expectSignedInAs(app.page, "carol");
  } finally {
    await app.close();
    await node.close();
  }
});
