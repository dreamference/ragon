// Tracker #114: the parts of the Work window no other packaged spec runs on the REAL `ragon app-server`:
// a message that steers the running turn, and the permission picker's Ask for approval and Full access.
// Deny, Approve and Read only are in real-gate-approval.e2e.ts, Stop and Revert in real-work-stop-revert.e2e.ts.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app-steer-access
import { expect, test, type Page } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, type DrivenApp } from "./debug-port";
import { openWorkChat, serverAnswers, startApp, welcomedWithChat, type SeededChat } from "./real-app-session";
import { lastCallOutput, shellCallItem, startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

/** The text of every user message in a request, oldest first. */
function userTexts(request: Record<string, unknown>): string[] {
  const input = (request.input ?? []) as { role?: string; content?: { text?: string }[] }[];
  return input.filter((item) => item.role === "user").map((item) => (item.content ?? []).map((part) => part.text ?? "").join(""));
}

let stub: Stub | null = null;
let app: DrivenApp | null = null;
let chat: SeededChat;
let outside: string | null = null;
let release: () => void = () => {};

test.afterEach(async () => {
  release();
  await closeDriven(app);
  app = null;
  await stub?.close();
  stub = null;
  if (outside) fs.rmSync(outside, { recursive: true, force: true });
  outside = null;
});

const send = async (page: Page, text: string) => {
  const composer = page.getByRole("textbox", { name: "Message", exact: true });
  await composer.fill(text);
  await composer.press("Enter");
};

test("a message sent while a turn runs steers that turn: the model gets it before the turn ends", async () => {
  test.setTimeout(240_000);
  const running = "Hold this turn open.";
  const steered = "Use the blue logo instead.";
  const answer = "The blue logo it is.";
  const held = new Promise<void>((resolve) => (release = resolve));
  stub = await startStub(async (request) => {
    const last = userTexts(request).at(-1);
    if (last === running) await held;
    return last === steered ? answer : "pong";
  });
  const { requests, url } = stub;
  const asked = () => requests.map((request) => userTexts(request).at(-1) ?? "").filter((text) => [running, steered].includes(text));

  app = await startApp(url, (home) => (chat = welcomedWithChat(home)));
  const { page } = app;
  await openWorkChat(page, url, chat);
  await send(page, running);
  await expect.poll(asked, { timeout: 60_000 }).toEqual([running]);
  await send(page, steered);
  // Taken by the running turn, not kept for the next one.
  await expect(page.getByRole("textbox", { name: "Message", exact: true })).toHaveValue("");
  await expect(page.locator(".queued")).toHaveCount(0);
  release();
  await expect(page.locator(".item.user", { hasText: steered })).toBeVisible({ timeout: 60_000 });
  await expect(page.getByText(answer).first()).toBeVisible({ timeout: 60_000 });
  expect(asked()).toEqual([running, steered]);

  // What the server recorded: one turn holds both messages and the answer to the second.
  const [list] = await serverAnswers(url, chat.home, [{ method: "thread/list", params: {} }]);
  const [{ id }] = list!.data as { id: string }[];
  const [read] = await serverAnswers(url, chat.home, [{ method: "thread/read", params: { threadId: id, includeTurns: true } }]);
  const { turns } = read!.thread as { turns: unknown[] };
  const holding = (text: string) => turns.flatMap((turn, index) => (JSON.stringify(turn).includes(text) ? [index] : []));
  expect(turns).toHaveLength(2);
  expect([holding(running), holding(steered), holding(answer)]).toEqual([[1], [1], [1]]);
});

/** Under the picker's `row`, one command writes in the project folder and outside it: the first always works, the second only if `reaches`. */
async function writesUnder(row: string, reaches: boolean): Promise<void> {
  test.setTimeout(240_000);
  const prompt = `Write both files under ${row}`;
  // Beside this spec: the sandbox lets every command write to the temporary folders.
  outside = fs.mkdtempSync(path.join(__dirname, "outside-"));
  const beyond = path.join(outside, "beyond.txt");
  const outputs: string[] = [];
  stub = await startStub((request) => {
    if (userTexts(request).at(-1) !== prompt) return "pong";
    const call = shellCallItem(request, { command: `printf inside > inside.txt; printf beyond > '${beyond}'; echo "status $?"` });
    if (!call) outputs.push(lastCallOutput(request));
    return call ?? "both tried";
  });
  app = await startApp(stub.url, (home) => (chat = welcomedWithChat(home)));
  const { page } = app;
  await openWorkChat(page, stub.url, chat);
  await page.getByRole("button", { name: /^Change permissions/ }).click();
  await page.getByRole("menu", { name: "Change permissions" }).getByRole("menuitemradio", { name: new RegExp(`^${row}`) }).click();
  await expect(page.getByRole("button", { name: `Change permissions: ${row}` })).toBeVisible();
  await send(page, prompt);

  await expect(page.getByText("both tried").first()).toBeVisible({ timeout: 60_000 });
  await expect(page.locator(".approval")).toHaveCount(0);
  expect(fs.readFileSync(path.join(chat.repo, "inside.txt"), "utf8")).toBe("inside");
  expect(fs.existsSync(beyond), "the file outside the project folder").toBe(reaches);
  // The command ran both times: a missing file alone would also follow from a call that never started.
  expect(outputs[0]).toMatch(reaches ? /status 0/ : /Read-only file system[\s\S]*status [1-9]/);
}

test("Ask for approval: a command writes in the project folder and not outside it", () => writesUnder("Ask for approval", false));

test("Full access: a command writes in the project folder and outside it too", () => writesUnder("Full access", true));
