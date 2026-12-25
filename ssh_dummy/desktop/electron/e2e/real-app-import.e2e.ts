// Tracker #712: importing from another coding agent with the PACKAGED app and the REAL `ragon app-server`.
// phase3.e2e.ts has a stand-in that answers the import with the items it was asked for and writes nothing,
// so it cannot see whether the ticked item reached the disk, or whether an unticked one did too.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app
import { expect, test, type Page } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, restartDriven, type DrivenApp } from "./debug-port";
import { appEnv, filesHolding, packagedExe, startApp, welcomed } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

let stub: Stub | null = null;
let app: DrivenApp | null = null;

test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub?.close();
  stub = null;
});

// No product name in either text: the import rewrites those, and the bytes are compared.
const INSTRUCTIONS = "# House rules\n\nEvery answer ends with marker-instructions-5127.\n";
const SKILL = "---\nname: release-notes\ndescription: Writes the release notes, marker-skill-8364.\n---\n\nRead `scripts/list.sh`, then write the notes.\n";
const SCRIPT = "#!/bin/sh\ngit log --oneline # marker-script-2950\n";

/** The other agent's profile in the scratch home: one instruction file and one skill of two files. */
function otherAgent(home: string): void {
  welcomed(home);
  const profile = path.join(home, ".claude");
  const skill = path.join(profile, "skills", "release-notes");
  fs.mkdirSync(path.join(skill, "scripts"), { recursive: true });
  fs.writeFileSync(path.join(profile, "CLAUDE.md"), INSTRUCTIONS);
  fs.writeFileSync(path.join(skill, "SKILL.md"), SKILL);
  fs.writeFileSync(path.join(skill, "scripts", "list.sh"), SCRIPT);
}

/** Settings › Import, once it has looked. */
async function importPage(page: Page) {
  await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  await page.keyboard.press("ControlOrMeta+,");
  const settings = page.getByRole("region", { name: "Settings" });
  await settings.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Import", exact: true }).click();
  const found = settings.getByRole("list", { name: "Found" });
  await expect(found.getByRole("listitem").first()).toBeVisible({ timeout: 30_000 });
  return {
    settings,
    items: found.getByRole("listitem"),
    instructions: found.getByRole("checkbox", { name: /Instructions \(AGENTS\.md\)/ }),
    skills: found.getByRole("checkbox", { name: /Skills/ }),
    history: settings.locator(".import-history").getByRole("listitem"),
  };
}

test("the ticked skill arrives byte for byte, the unticked instructions do not, and the import is still recorded after a restart", async () => {
  test.setTimeout(300_000);
  stub = await startStub(() => "pong");
  app = await startApp(stub.url, otherAgent);
  const { home } = app;
  const skill = path.join(home, ".agents", "skills", "release-notes");
  /** What the import wrote: the files outside the other agent's profile that hold one of its texts. */
  const written = () => ["marker-instructions-5127", "marker-skill-8364", "marker-script-2950"].map((marker) => filesHolding(home, marker).filter((file) => !file.startsWith(`.claude${path.sep}`)));
  const onlyTheSkill = [[], [path.join(".agents", "skills", "release-notes", "SKILL.md")], [path.join(".agents", "skills", "release-notes", "scripts", "list.sh")]];

  const before = await importPage(app.page);
  await expect(before.items).toHaveCount(2);
  await expect(before.skills).toBeChecked();
  await expect(before.history).toHaveCount(0);
  expect(written(), "looking writes nothing").toEqual([[], [], []]);
  await before.instructions.uncheck();
  await before.settings.getByRole("button", { name: "Import the ticked items" }).click();
  await expect(before.settings.locator(".import-results")).toHaveText("Skills: 1 imported", { timeout: 60_000 });

  expect(fs.readFileSync(path.join(skill, "SKILL.md"), "utf8")).toBe(SKILL);
  expect(fs.readFileSync(path.join(skill, "scripts", "list.sh"), "utf8")).toBe(SCRIPT);
  expect(written()).toEqual(onlyTheSkill);
  expect(fs.existsSync(path.join(home, ".ragon", "AGENTS.md"))).toBe(false);

  // Reopened: one import of one item is recorded, and what is offered again is what is not on disk.
  app = await restartDriven(app, packagedExe(), appEnv(stub.url));
  const after = await importPage(app.page);
  await expect(after.history).toHaveCount(1);
  await expect(after.history).toContainText("1 imported");
  await expect(after.history).not.toContainText("failed");
  await expect(after.items).toHaveCount(1);
  await expect(after.instructions).toBeVisible();
  expect(written()).toEqual(onlyTheSkill);
});
