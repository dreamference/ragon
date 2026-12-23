// Tracker #1022 (#650): an Ask question continued in a Work project on the PACKAGED app and the REAL
// `ragon app-server`. backlog-33.e2e.ts has a stand-in that copies the question's object and gives it the folder,
// so it cannot see whether the copy holds the history on disk, or whether its turns work in the project.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app-continue
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, restartDriven, type DrivenApp } from "./debug-port";
import { appEnv, packagedExe, startApp } from "./real-app-session";
import { hasCallOutput, patchItem, startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

let stub: Stub | null = null;
let app: DrivenApp | null = null;

test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub?.close();
  stub = null;
});

const question = "Which animal is on the badge?";
const answer = "The badge shows quokka-5521.";
const request2 = "Write that answer to badge.txt.";

/** The model: answers the question; asked to write it down, it writes what the history it was sent says. */
function model(request: Record<string, unknown>): string | Record<string, unknown> {
  const history = JSON.stringify(request.input ?? []);
  if (!history.includes(request2)) return history.includes(question) ? answer : "pong";
  if (hasCallOutput(request)) return "Saved badge.txt.";
  return patchItem("badge-1", ["*** Add File: badge.txt", `+${/The badge shows [a-z0-9-]+\./.exec(history)?.[0] ?? "the history is missing"}`]);
}

test("a question continued in a project works in the project with its history and both chats survive a restart", async () => {
  test.setTimeout(420_000);
  stub = await startStub(model, "ragon-engine");
  app = await startApp(stub.url);
  let { page } = app;
  const mode = async (name: "Ask" | "Work") => {
    await page.getByRole("button", { name: "Mode", exact: true }).click({ timeout: 90_000 });
    await page.getByRole("menuitemradio", { name: new RegExp(`^${name}`) }).click();
  };
  const row = () => page.locator(".sidebar .thread-row", { hasText: question });

  // A question with an answer, and a project to continue it in.
  const ask = page.getByPlaceholder("Ask anything…");
  await expect(ask).toBeVisible({ timeout: 90_000 });
  await ask.fill(question);
  await ask.press("Enter");
  await expect(page.getByText(answer, { exact: true })).toBeVisible({ timeout: 90_000 });
  await mode("Work");
  await page.getByRole("button", { name: "New project" }).first().click();
  const dialog = page.getByRole("dialog", { name: "New project" });
  await dialog.getByRole("textbox", { name: "Name", exact: true }).fill("Badges");
  await dialog.getByRole("button", { name: "Create project" }).click();
  const header = page.locator(".server-project h2", { hasText: "Badges" });
  await expect(header).toBeVisible();
  const folder = ((await header.getAttribute("title")) ?? "").split("\n")[1] ?? "";
  expect(fs.statSync(folder).isDirectory()).toBe(true);

  // Continued from the question's own menu.
  await mode("Ask");
  await row().locator(".thread").click({ timeout: 60_000 });
  await page.locator("main .bar").getByRole("button", { name: "More" }).click();
  await page.getByRole("menuitem", { name: "Continue in a project…" }).click();
  await page.getByRole("dialog", { name: "Continue in a project" }).getByRole("button", { name: "Continue in Badges" }).click();
  await expect(page.locator("header .title-icon")).toHaveAttribute("title", folder, { timeout: 60_000 });
  const copy = page.locator(".server-project", { hasText: "Badges" }).locator(".thread-row");
  await expect(copy).toHaveCount(1);
  const copyId = await copy.getAttribute("data-thread-id");

  // The copy works in the project: the file is there, and says what only the history held.
  const composer = page.getByRole("textbox", { name: "Message", exact: true });
  await composer.fill(request2);
  await composer.press("Enter");
  await expect(page.getByText("Saved badge.txt.")).toBeVisible({ timeout: 90_000 });
  expect(fs.readFileSync(path.join(folder, "badge.txt"), "utf8")).toBe(`${answer}\n`);

  // The app and its server started again: both chats come back from disk, two threads, each with the answer.
  // The copy has had a turn of its own by now: until it has, the server's list leaves a fork out.
  app = await restartDriven(app, packagedExe(), appEnv(stub.url));
  page = app.page;
  await mode("Work");
  await page.locator(".server-project", { hasText: "Badges" }).locator(`.thread-row[data-thread-id="${copyId}"] .thread`).click({ timeout: 60_000 });
  await expect(page.locator("header .title-icon")).toHaveAttribute("title", folder);
  await expect(page.getByText(answer, { exact: true })).toBeVisible({ timeout: 60_000 });
  await expect(page.getByText("Saved badge.txt.")).toBeVisible();

  // The question is still in Ask, a thread of its own, without the project's turn.
  await mode("Ask");
  await expect(row()).toHaveCount(1, { timeout: 60_000 });
  expect(await row().getAttribute("data-thread-id")).not.toBe(copyId);
  await row().locator(".thread").click();
  await expect(page.getByText(answer, { exact: true })).toBeVisible({ timeout: 60_000 });
  await expect(page.getByText(request2)).toHaveCount(0);
});
