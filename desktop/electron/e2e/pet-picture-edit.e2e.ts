// Choosing a pet picture leaves the open folder editable (tracker #1047): the packaged main process and
// page against the scripted stand-in, a folder opened with the chooser that is not a saved project.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- pet-picture-edit
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";
import { workIn } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("a pet picture chosen in Settings does not take away the open folder's edit permission", async () => {
  const { app, page, home, close } = await open({
    env: { DREAMFERENCE_CONFIG_PATH: "" },
    prepare: (scratch) => {
      const config = path.join(scratch, ".config", "dreamference");
      fs.mkdirSync(config, { recursive: true });
      fs.writeFileSync(path.join(config, "config.toml"), "[features]\ndesktop_file_edit = true\n");
      fs.mkdirSync(path.join(scratch, "loose"));
      fs.writeFileSync(path.join(scratch, "loose", "notes.txt"), "first\n");
      fs.mkdirSync(path.join(scratch, "pictures"));
      fs.writeFileSync(path.join(scratch, "pictures", "pet.svg"), '<svg xmlns="http://www.w3.org/2000/svg"/>');
    },
  });
  try {
    const folder = path.join(home, "loose");
    const file = path.join(folder, "notes.txt");
    const picture = path.join(home, "pictures", "pet.svg");
    await mode(page, "Work");
    await workIn(app, page, folder);
    await page.keyboard.press("ControlOrMeta+p");
    await page.getByRole("dialog", { name: "Search files" }).getByRole("textbox", { name: "File name" }).fill("notes");
    await expect(page.getByRole("dialog", { name: "Search files" }).getByRole("option").first()).toContainText("notes.txt");
    await page.keyboard.press("Enter");
    const tab = page.getByRole("tabpanel", { name: "notes.txt" });
    const save = async (text: string) => {
      await tab.getByRole("button", { name: "Edit", exact: true }).click({ timeout: 10_000 });
      await tab.getByRole("textbox", { name: "File contents" }).fill(text);
      await tab.getByRole("button", { name: "Save", exact: true }).click();
      await expect.poll(() => fs.readFileSync(file, "utf8")).toBe(text);
      await expect(tab.getByRole("textbox", { name: "File contents" })).toHaveCount(0);
    };
    await save("second\n");

    await app.evaluate(({ dialog }, chosen) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [chosen] })) as typeof dialog.showOpenDialog;
    }, picture);
    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    await settings.getByRole("button", { name: "Mini & Pets" }).click();
    await settings.locator(".pet-look", { hasText: "A picture of your own" }).click();
    await expect(settings.getByRole("radio", { name: /A picture of your own.*pet\.svg/ })).toBeChecked();
    await page.keyboard.press("Escape");
    await expect(settings).toHaveCount(0);

    await save("third\n");
  } finally {
    await close();
  }
});
