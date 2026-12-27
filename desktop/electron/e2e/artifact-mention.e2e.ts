// A shown file's Mention (test gap #3618), pressed in the real app: the file's path reaches the composer's draft.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- artifact-mention
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";
import { projectFolders } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("Mention on a shown file puts the file's path in the composer's draft (#3618)", async () => {
  let file = "";
  const { page, close } = await open({
    prepare: (home) => {
      file = path.join(projectFolders(home).website, "costs.csv");
      fs.writeFileSync(file, "item,cost\ndesk,10\n");
    },
  });
  try {
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "Compress the hero" }).click();
    await page.keyboard.press("ControlOrMeta+Shift+E");
    await page.getByRole("navigation", { name: "Files" }).getByRole("button", { name: "costs.csv" }).click();
    const composer = page.locator(".composer textarea");
    await expect(composer).toHaveValue("");
    await page.getByRole("tabpanel", { name: "costs.csv" }).getByRole("button", { name: "Mention", exact: true }).click();
    // The window may join the path with "/" where this test joins it with "\\" (Windows).
    const slashes = (text: string) => text.replaceAll("\\", "/");
    await expect.poll(async () => slashes(await composer.inputValue())).toBe(slashes(`@${file} `));
  } finally {
    await close();
  }
});
