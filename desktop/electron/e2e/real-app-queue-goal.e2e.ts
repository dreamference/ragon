// Tracker #1014 (#710 and #657): Work's message queue and thread goals on the PACKAGED app and the REAL
// `ragon app-server`. forkqueue.e2e.ts and phase2.e2e.ts have a stand-in that keeps the queue and the goals
// itself, so they cannot see whether the next turns carry what the queue showed, or whether a goal is on disk.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app
import { expect, test, type Page } from "@playwright/test";
import { closeDriven, restartDriven, type DrivenApp } from "./debug-port";
import { appEnv, holdTurn, openWorkChat, packagedExe, startApp, welcomedWithChat, workMode, type SeededChat } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

/** The text of every user message in a request, oldest first. */
function userTexts(request: Record<string, unknown>): string[] {
  const input = (request.input ?? []) as { role?: string; content?: { text?: string }[] }[];
  return input.filter((item) => item.role === "user").map((item) => (item.content ?? []).map((part) => part.text ?? "").join(""));
}

let stub: Stub | null = null;
let app: DrivenApp | null = null;
let chat: SeededChat;
let release: () => void = () => {};

test.afterEach(async () => {
  release();
  await closeDriven(app);
  app = null;
  await stub?.close();
  stub = null;
});

const composerOf = (page: Page) => page.getByRole("textbox", { name: "Message", exact: true });

test("two queued messages, one edited and then reordered, are the next two turns the model gets, once each", async () => {
  test.setTimeout(300_000);
  const running = "Hold this turn open.";
  const first = "Then add a line to the changelog.";
  const edited = "Then add two lines to the changelog.";
  const second = "Then run the whole suite.";
  const held = new Promise<void>((resolve) => (release = resolve));
  stub = await startStub(async (request) => {
    if (userTexts(request).at(-1) === running) await held;
    return "pong";
  });
  const { requests } = stub;
  /** Which of this test's messages each request ended with, in the order the model was asked. */
  const asked = () => requests.map((request) => userTexts(request).at(-1) ?? "").filter((text) => [running, first, edited, second].includes(text));

  app = await startApp(stub.url, (home) => (chat = welcomedWithChat(home)));
  const { page } = app;
  await openWorkChat(page, stub.url, chat);
  await page.keyboard.press("ControlOrMeta+,");
  await page.getByLabel("Follow-up behaviour").selectOption("queue");
  await page.keyboard.press("Escape");

  const composer = composerOf(page);
  await composer.fill(running);
  await composer.press("Enter");
  await expect.poll(asked, { timeout: 60_000 }).toEqual([running]);
  const queued = page.locator(".queued");
  await composer.fill(first);
  await composer.press("Enter");
  await expect(queued).toHaveCount(1);
  await composer.fill(second);
  await composer.press("Enter");
  await expect(queued).toHaveCount(2);

  await queued.first().getByRole("button", { name: "Edit the queued message" }).click();
  const edit = page.getByRole("textbox", { name: "The queued message" });
  await edit.fill(edited);
  await edit.press("Enter");
  await expect(queued.first()).toContainText(edited);
  await queued.nth(1).getByRole("button", { name: "Move up" }).click();
  await expect(queued.first()).toContainText(second);
  await expect(queued.nth(1)).toContainText(edited);
  expect(asked(), "nothing queued is sent while the turn runs").toEqual([running]);

  release();
  await expect.poll(asked, { timeout: 90_000 }).toEqual([running, second, edited]);
  await expect(queued).toHaveCount(0);
  // A third delivery would follow the last turn's end.
  await page.waitForTimeout(3_000);
  expect(asked()).toEqual([running, second, edited]);
  const history = userTexts(requests.filter((request) => userTexts(request).at(-1) === edited)[0]);
  expect(history.filter((text) => [running, first, edited, second].includes(text))).toEqual([running, second, edited]);
  expect(JSON.stringify(requests)).not.toContain(first);
});

test("a paused goal stays with its own chat over a restart, and stays cleared over the next", async () => {
  test.setTimeout(420_000);
  const objective = "The hero image is served in three sizes";
  // An active goal goes on asking for turns: its first one is held until the goal is paused.
  const held = new Promise<void>((resolve) => (release = resolve));
  stub = await startStub(async (request) => {
    if (JSON.stringify(request).includes(objective)) await held;
    return "pong";
  });
  const { url } = stub;
  const other = "the other work chat";
  app = await startApp(url, (home) => (chat = welcomedWithChat(home)));
  await expect(app.page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  await holdTurn(url, { ...chat, title: other });
  await openWorkChat(app.page, url, chat);

  const goal = () => app!.page.getByLabel("Goal", { exact: true });
  const open = async (title: string) => {
    await app!.page.locator(".thread", { hasText: title }).click({ timeout: 60_000 });
    await expect(app!.page.getByText("pong").first()).toBeVisible({ timeout: 60_000 });
  };
  const noGoal = async () => {
    // The row follows the chat by one request: give a goal that is there the time to show.
    await app!.page.waitForTimeout(2_000);
    await expect(goal()).toHaveCount(0);
  };
  const relaunch = async () => {
    app = await restartDriven(app!, packagedExe(), appEnv(url));
    await workMode(app.page);
  };

  const composer = composerOf(app.page);
  await composer.fill(`/goal ${objective}`);
  await app.page.keyboard.press("Escape");
  await composer.press("Enter");
  await expect(goal()).toContainText(objective);
  await goal().getByRole("button", { name: "Pause" }).click();
  await expect(goal()).toContainText("paused");
  release();
  await open(other);
  await noGoal();

  await relaunch();
  await open(other);
  await noGoal();
  await open(chat.title);
  await expect(goal()).toContainText(objective);
  await expect(goal()).toContainText("paused");
  await goal().getByRole("button", { name: "Clear the goal" }).click();
  await expect(goal()).toHaveCount(0);

  await relaunch();
  await open(chat.title);
  await noGoal();
});
