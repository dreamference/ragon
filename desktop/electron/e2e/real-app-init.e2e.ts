// Tracker #1022 (#652): Work's /init on the PACKAGED app and the REAL `ragon app-server`. backlog-38.e2e.ts has a
// stand-in that writes the file and announces the change itself, so it cannot see whether the agent's own
// tools put the file on disk, whether the card shows that change, or whether Undo takes it back.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app-init
import { expect, test, type Page } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, type DrivenApp } from "./debug-port";
import { openWorkChat, startApp, welcomedWithChat, type SeededChat } from "./real-app-session";
import { lastCallOutput, patchItem, shellCallItem, startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

let stub: Stub | null = null;
let app: DrivenApp | null = null;
let chat: SeededChat;

test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub?.close();
  stub = null;
});

type Item = { type?: string; role?: string; content?: { text?: string }[] };

/** The text of the last user message: the turn the model is asked to work on. */
function asked(request: Record<string, unknown>): string {
  const user = ((request.input ?? []) as Item[]).filter((item) => item.role === "user").at(-1);
  return (user?.content ?? []).map((part) => part.text ?? "").join("");
}

/** How many of this turn's tool calls have answered. */
function answered(request: Record<string, unknown>): number {
  const types = ((request.input ?? []) as Item[]).map((item) => (item.role === "user" ? "user" : item.type ?? ""));
  return types.slice(types.lastIndexOf("user") + 1).filter((type) => type.endsWith("call_output")).length;
}

/**
 * The model: reads the repository with the shell, then patches AGENTS.md with what the command printed
 * (nothing here knows the scripts, so the file can only name them if the real command ran), then says so.
 */
function model(request: Record<string, unknown>): string | Record<string, unknown> {
  const text = asked(request);
  const creating = text.startsWith("Write a short AGENTS.md");
  if (!creating && !text.startsWith("This repository already has an AGENTS.md")) return "pong";
  if (answered(request) === 0) return shellCallItem(request, { command: "cat package.json" }) ?? "no shell tool was offered";
  if (answered(request) > 1) return creating ? "Wrote the notes." : "Updated the notes.";
  const script = (name: string) => new RegExp(`"${name}": "([^"]+)"`).exec(lastCallOutput(request))?.[1] ?? `no ${name} script`;
  return creating
    ? patchItem("init-1", ["*** Add File: AGENTS.md", "+# Commands", `+- Test: \`${script("test")}\``])
    : patchItem("init-2", ["*** Update File: AGENTS.md", "@@", " # Commands", `-- Test: \`old\``, `+- Test: \`${script("test")}\``, `+- Lint: \`${script("lint")}\``]);
}

/** The lines the card's diff adds and takes away. */
async function shownChange(page: Page, nth: number): Promise<{ added: string[]; removed: string[] }> {
  const card = page.locator(".item.files details", { hasText: "AGENTS.md" }).nth(nth);
  if ((await card.getAttribute("open")) === null) await card.locator("summary code").click();
  const lines = async (kind: string) => (await card.locator(`pre.diff .${kind}`).allTextContents()).map((line) => line.replace(/\n$/, "").slice(1));
  return { added: await lines("add"), removed: await lines("del") };
}

test("/init writes what the repository's own files say, edits the notes that are there, and Undo puts them back", async () => {
  test.setTimeout(300_000);
  stub = await startStub(model, "ragon-engine");
  app = await startApp(stub.url, (home) => {
    chat = welcomedWithChat(home);
    fs.writeFileSync(path.join(chat.repo, "package.json"), JSON.stringify({ scripts: { test: "node --test quokka-31/", lint: "eslint wombat-7/" } }, null, 2));
  });
  const { page } = app;
  const notes = path.join(chat.repo, "AGENTS.md");
  await openWorkChat(page, stub.url, chat);
  const composer = page.getByRole("textbox", { name: "Message", exact: true });
  const init = async (command: string, done: string) => {
    await composer.fill(command);
    await composer.press("Enter");
    await expect(page.getByText(done)).toBeVisible({ timeout: 90_000 });
  };

  // No notes yet: the file on disk is the agent's, made of what its command read, and the card shows that file.
  await init("/init", "Wrote the notes.");
  const written = "# Commands\n- Test: `node --test quokka-31/`\n";
  expect(fs.readFileSync(notes, "utf8")).toBe(written);
  await expect(page.locator(".item.files summary", { hasText: "AGENTS.md" })).toContainText("Added");
  expect(await shownChange(page, 0)).toEqual({ added: written.trimEnd().split("\n"), removed: [] });

  // Notes a person has written since: the edit changes the stale line and leaves their rule alone.
  const own = "# Commands\n- Test: `old`\n\n# Rules\n- Never edit generated/ by hand.\n";
  fs.writeFileSync(notes, own);
  await init("/init mention the lint command", "Updated the notes.");
  const before = own.split("\n");
  const after = fs.readFileSync(notes, "utf8").split("\n");
  expect(after).toEqual([before[0], "- Test: `node --test quokka-31/`", "- Lint: `eslint wombat-7/`", ...before.slice(2)]);
  await expect(page.locator(".item.files summary", { hasText: "AGENTS.md" }).nth(1)).toContainText("Edited");
  const change = await shownChange(page, 1);
  expect(change).toEqual({ added: after.filter((line) => !before.includes(line)), removed: before.filter((line) => !after.includes(line)) });

  // Undo on the card: the person's own notes, byte for byte, and the first turn's card still there.
  page.once("dialog", (dialog) => void dialog.accept());
  await page.locator(".item.files details", { hasText: "AGENTS.md" }).nth(1).getByRole("button", { name: "Undo" }).click();
  await expect.poll(() => fs.readFileSync(notes, "utf8"), { timeout: 30_000 }).toBe(own);
  await expect(page.getByText("Updated the notes.")).toHaveCount(0, { timeout: 30_000 });
  await expect(page.getByText("Wrote the notes.")).toBeVisible();
});
