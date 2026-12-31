// Desk work's plain approvals and Undo buttons in the app's window (specs/DREAMFERENCE_RAGON_DESK_WORK.md §6.2, §6.3),
// behind `[features] desk_work`, against the scripted stand-in for `ragon` (stand-in.ts).
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";
import { projectFolders, received, runs } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

const REASON = "Run the whole file to check nothing else depends on the old behaviour";

/** A website task that changed `notes.txt`, with the text it had before kept in the folder's Undo list. */
function websiteTask(home: string, deskWork: string): void {
  const codexHome = path.join(home, ".ragon");
  fs.writeFileSync(path.join(codexHome, "config.toml"), deskWork);
  const folder = fs.realpathSync(projectFolders(home).website);
  fs.writeFileSync(path.join(folder, "notes.txt"), "after\n");
  const store = path.join(codexHome, "desk", "undo", createHash("sha256").update(folder).digest("hex"));
  fs.mkdirSync(store, { recursive: true });
  fs.writeFileSync(path.join(store, "snapshots.json"), JSON.stringify([
    { id: 1, created_at: 1, task_id: "w3", kind: "before_change", task_start: true, file: "notes.txt", content: "before\n" },
    { id: 2, created_at: 2, task_id: "w3", kind: "before_change", task_start: false, file: "notes.txt", content: "after\n" },
  ]));
}
const notes = (home: string) => fs.readFileSync(path.join(projectFolders(home).website, "notes.txt"), "utf8");
const undoRuns = (home: string) => runs(home).filter((args) => args[0] === "desk" && args[1] === "undo");

test("desk work on: an approval in plain words is answered natively, and Undo puts the folder back and forth", async () => {
  const { page, home, close } = await open({ prepare: (at) => websiteTask(at, "[features]\ndesk_work = true\n") });
  try {
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "Fix the flaky retry test" }).click();
    await expect(page.getByText("Run this command?")).toBeVisible();
    await page.getByRole("button", { name: "Show as files" }).click();
    const card = page.getByRole("group", { name: "Ragon is asking first" });
    await expect(card).toContainText(`Ragon wants to run a command: ${REASON}.`);
    const command = "pytest tests/test_fetch.py -q";
    const details = card.locator(".desk-approval-details");
    await expect(card.getByText(command, { exact: true })).toBeVisible();
    await expect(details).toHaveCount(0);
    await expect(page.getByText("Run this command?")).toHaveCount(0);
    await expect(page.getByRole("group", { name: "Undo" })).toHaveCount(0);
    await card.getByRole("button", { name: "Show details" }).click();
    await expect(card.getByRole("button", { name: "Hide details" })).toHaveAttribute("aria-expanded", "true");
    await expect(details.getByText(command, { exact: true })).toBeVisible();
    await card.getByRole("button", { name: "Don't allow" }).click();
    await expect(card).toHaveCount(0);
    await expect.poll(() => received(home).find((message) => String((message as { id?: unknown }).id) === "ask-1")).toMatchObject({ result: { decision: "decline" } });

    await page.locator(".thread", { hasText: "Compress the hero image" }).click();
    await page.getByRole("button", { name: "Show as files" }).click();
    const undo = page.getByRole("group", { name: "Undo" });
    const change = undo.getByRole("button", { name: "Undo this change" });
    const back = undo.getByRole("button", { name: "Bring it back" });
    await expect(back).toHaveCount(0);
    await change.click();
    await expect(undo.getByRole("status")).toHaveText("The change was undone. Press it again to go one change further back.");
    expect(notes(home)).toBe("before\n");
    await change.click();
    await expect(undo.getByRole("alert")).toHaveText("Undo did not work: there is no saved change to undo.");
    expect(notes(home)).toBe("before\n");
    await back.click();
    await expect(undo.getByRole("status")).toHaveText("The change is back.");
    expect(notes(home)).toBe("after\n");
    await expect(back).toHaveCount(0);
    await undo.getByRole("button", { name: "Undo the whole task" }).click();
    await expect(undo.getByRole("status")).toHaveText("The whole task was undone. “Undo this change” brings it back.");
    expect(notes(home)).toBe("before\n");
    await change.click();
    await expect(undo.getByRole("status")).toHaveText("The change was undone. Press it again to go one change further back.");
    expect(notes(home)).toBe("after\n");
  } finally {
    await close();
  }
});

test("desk work off: the files view keeps the developer card and has no Undo", async () => {
  const { page, home, close } = await open({ prepare: (at) => websiteTask(at, "[features]\ndesk_work = false\n") });
  try {
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "Fix the flaky retry test" }).click();
    await page.getByRole("button", { name: "Show as files" }).click();
    await expect(page.getByRole("button", { name: "Show as code" })).toBeVisible();
    await expect(page.getByText("Run this command?")).toBeVisible();
    await expect(page.getByRole("group", { name: "Ragon is asking first" })).toHaveCount(0);
    await page.locator(".thread", { hasText: "Compress the hero image" }).click();
    await page.getByRole("button", { name: "Show as files" }).click();
    await expect(page.getByRole("button", { name: "Show as code" })).toBeVisible();
    await expect(page.getByRole("group", { name: "Undo" })).toHaveCount(0);
    expect(undoRuns(home)).toEqual([]);
    expect(notes(home)).toBe("after\n");
  } finally {
    await close();
  }
});
