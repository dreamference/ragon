// A project's page in Ask and its knowledge searched through ragon-docs (specs/DREAMFERENCE_RAGON_
// DESKTOP_PARITY_CLAUDE.md §4.7) end to end: the packaged main process and page against the scripted
// stand-in for `ragon` (stand-in.ts), whose `docs` keeps its collections in a file. The file dialog is
// answered in the main process. Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- knowledge
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeApp, closeLeftovers, launch } from "./apps";
import { newProject, projectFolders, received, runs, writeStandIn } from "./stand-in";
import { homeEnv } from "./node-bin";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");
const out = process.env.RAGON_LOOK_DIR;

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("a project's page in Ask: instructions, knowledge made searchable, its questions; the context tells the agent to search it", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-knowledge-"));
  const codexHome = path.join(home, ".ragon");
  const askRoot = path.join(codexHome, "ask");
  const { fetcher, website } = projectFolders(home);
  for (const folder of [path.join(askRoot, "q-1a2b3c"), fetcher, website]) fs.mkdirSync(folder, { recursive: true });
  const checklist = path.join(home, "checklist.md");
  fs.writeFileSync(checklist, "# Release checklist\n\nSign the manifest before publishing.\n");
  const ragon = writeStandIn(home, askRoot);
  const app = await launch({ args: [main], env: { ...process.env, ...homeEnv(home), CODEX_HOME: codexHome, RAGON_BIN: ragon, ...(out ? {} : { RAGON_HIDDEN: "1" }) } });
  try {
    const page = await app.firstWindow();
    await page.waitForLoadState("domcontentloaded");
    await page.locator(".thread", { hasText: "GB10" }).waitFor({ timeout: 30_000 });
    // The file dialog, answered with the checklist.
    await app.evaluate(({ dialog }, file) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [file] })) as typeof dialog.showOpenDialog;
    }, checklist);

    // A project made in Ask, with instructions.
    await newProject(page, "Adapters", "Cite the spec section for every claim.");
    await page.locator(".server-project h2", { hasText: "Adapters" }).click();

    // Its page: the instructions, no knowledge yet; a file added becomes a collection the agent searches.
    const project = page.locator(".project-page");
    await expect(project.getByRole("heading", { name: "Adapters" })).toBeVisible();
    await expect(project).toContainText("Cite the spec section for every claim.");
    await expect(project).toContainText("No files yet.");
    await project.getByRole("button", { name: "Add files…" }).click();
    await expect(project.locator(".project-files")).toContainText("checklist.md");
    // The real index takes its time, and an open page reads its state only once: opened again, as a user would.
    await expect(async () => {
      await page.locator(".thread", { hasText: "GB10" }).first().click();
      await expect(project).toHaveCount(0);
      await page.locator(".server-project h2", { hasText: "Adapters" }).click();
      await expect(project.locator(".knowledge-reach")).toContainText("searches these files", { timeout: 2_000 });
    }).toPass({ timeout: 60_000 });
    await expect.poll(() => runs(home).filter((args) => args[0] === "docs").map((args) => args[1])).toEqual(expect.arrayContaining(["add", "reindex"]));
    const added = runs(home).find((args) => args[0] === "docs" && args[1] === "add") as string[];
    expect(added[2]).toMatch(/[\\/]projects[\\/]proj-1[\\/]knowledge$/);
    expect(added.slice(3)).toEqual(["--name", "project-proj-1"]);
    if (out) await page.screenshot({ path: path.join(out, "project-page.png") });

    // A question in the project: its first turn carries the context, with the collection to search.
    await page.locator(".composer textarea").fill("What must happen before publishing?");
    await page.keyboard.press("Enter");
    await expect(page.locator(".item.agent").last()).toContainText("Done", { timeout: 15_000 });
    const first = received(home).filter((line) => line.method === "turn/start").pop();
    expect(JSON.stringify(first?.params)).toContain('docs_search with collection \\"project-proj-1\\"');
    // The question is listed on the project's page.
    await page.locator(".server-project h2", { hasText: "Adapters" }).click();
    await expect(page.locator(".project-page .project-questions")).toContainText("What must happen before publishing?");

    // A file removed in Edit project, opened from the page: once the dialog closes, the page lists what is left and says nothing of a search over nothing.
    await project.getByRole("button", { name: "Edit project…" }).click();
    const edit = page.getByRole("dialog", { name: "Edit project" });
    await edit.getByRole("button", { name: "Remove checklist.md" }).click();
    await expect(edit.getByRole("group", { name: "Knowledge files" })).toHaveCount(0);
    await edit.getByRole("button", { name: "Cancel" }).click();
    await expect(edit).toHaveCount(0);
    await expect(project).toContainText("No files yet.");
    await expect(project.locator(".project-files, .knowledge-reach")).toHaveCount(0);
    await expect.poll(() => runs(home).filter((args) => args[0] === "docs").map((args) => args.slice(1).join(" "))).toContain("remove project-proj-1");
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true });
  }
});
