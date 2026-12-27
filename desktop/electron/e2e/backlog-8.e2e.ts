// The parity backlog's B8 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): always allow from the approval card.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-8
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { appServers, main, open, startWork } from "./backlog-session";
import { received } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("B8: a command's approval offers to always allow its prefix, answered with the rule", async () => {
  const { app, page, home, close } = await open();
  try {
    await startWork(app, page, home, "Run the crate's tests with a rule.");
    const card = page.locator(".approval", { hasText: "cargo test -p fetcher" });
    await expect(card.getByRole("button", { name: "Always allow crates.io" })).toBeVisible();
    await card.getByRole("button", { name: "Always allow cargo test …" }).click();
    await expect.poll(() => received(home).find((m) => m.id === "approve-rule")?.result).toEqual({ decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["cargo", "test"] } } });
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
  }
});

for (const [what, prompt, id, command] of [
  ["whose list holds an answer it cannot read", "Publish the crate with an unreadable answer.", "approve-unreadable", "cargo publish -p fetcher"],
  ["whose two places read the same", "Clean the crate with places alike.", "approve-alike", "cargo clean -p fetcher"],
] as const) {
  test(`#4062: a command's approval ${what} offers only Deny`, async () => {
    const { app, page, home, close } = await open();
    try {
      await startWork(app, page, home, prompt);
      const card = page.locator(".approval", { hasText: command });
      const deny = card.getByRole("button", { name: "Deny" });
      await expect(deny).toBeEnabled();
      await expect(card.getByRole("button", { name: /allow|approve/i })).toHaveCount(0);
      await deny.click();
      await expect.poll(() => received(home).find((m) => m.id === id)?.result).toEqual({ decision: "decline" });
    } finally {
      await close();
    }
  });
}
