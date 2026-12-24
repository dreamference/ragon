// Tracker #1023 (#653): a side chat kept as a saved chat, on the PACKAGED app and the REAL `ragon app-server`.
// backlog-37.e2e.ts has a stand-in that makes the thread and scripts what is said in it, so it cannot see
// whether the kept copy is on disk and opens after a restart, or whether a closed side chat left nothing.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app-side-chat
import { expect, test } from "@playwright/test";
import { closeDriven, restartDriven, type DrivenApp } from "./debug-port";
import { appEnv, filesHolding, openWorkChat, packagedExe, serverAnswers, startApp, welcomedWithChat, type SeededChat } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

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

/** The model: "echo-" and the marker of the last user message, "kept-ok" for the message a kept chat starts with. */
function model(request: Record<string, unknown>): string {
  const user = ((request.input ?? []) as { role?: string; content?: { text?: string }[] }[]).filter((item) => item.role === "user").at(-1);
  const text = (user?.content ?? []).map((part) => part.text ?? "").join("");
  if (text.startsWith("This conversation was a side chat")) return "kept-ok";
  const marker = /marker-[a-z]+-[0-9a-f]+/.exec(text)?.[0];
  return marker ? `echo-${marker}` : "pong";
}

test("a side chat kept is a saved chat with its words after a restart; one closed is nowhere", async () => {
  test.setTimeout(420_000);
  stub = await startStub(model);
  app = await startApp(stub.url, (home) => (chat = welcomedWithChat(home)));
  let { page } = app;
  await openWorkChat(page, stub.url, chat);
  const pane = page.getByRole("complementary", { name: "Side chat" });
  const say = async (words: string, marker: string) => {
    if (!(await pane.isVisible())) await page.keyboard.press("ControlOrMeta+Alt+s");
    const box = pane.getByRole("textbox", { name: "Side chat message" });
    await box.fill(`${words} ${marker}`);
    await box.press("Enter");
    await expect(pane.getByText(`echo-${marker}`)).toBeVisible({ timeout: 90_000 });
  };
  const kept = ["marker-kept-3b71", "marker-kept-90ac"];
  const closed = "marker-closed-5d18";

  // One closed without keeping it, one of two turns kept.
  await say("What about", closed);
  await pane.getByRole("button", { name: "Close the side chat" }).click();
  await expect(pane).toHaveCount(0);
  await say("What about", kept[0]);
  await say("And about", kept[1]);
  await pane.getByRole("button", { name: "Keep as a chat" }).click();
  await expect(pane).toHaveCount(0, { timeout: 60_000 });
  await expect(page.getByText("kept-ok", { exact: true })).toBeVisible({ timeout: 90_000 });

  // Started again: the kept copy opens from the sidebar, with the recap of both turns and the answer to it.
  app = await restartDriven(app, packagedExe(), appEnv(stub.url));
  page = app.page;
  await page.getByRole("button", { name: "Mode", exact: true }).click({ timeout: 90_000 });
  await page.getByRole("menuitemradio", { name: /^Work/ }).click();
  const name = `Side chat: ${chat.title}`;
  const row = page.locator(".thread", { hasText: name });
  await expect(row).toHaveCount(1, { timeout: 90_000 });
  await row.click();
  await expect(page.getByText("kept-ok", { exact: true })).toBeVisible({ timeout: 60_000 });
  const recap = page.locator(".item.user", { hasText: "was a side chat beside the conversation" });
  for (const words of [`"${chat.title}"`, `User: What about ${kept[0]}`, `Agent: echo-${kept[0]}`, `User: And about ${kept[1]}`, `Agent: echo-${kept[1]}`]) await expect(recap).toContainText(words);
  await expect(page.locator("body")).not.toContainText(closed);
  await app.browser.close();
  app.child.kill();

  // The server's own list: the chat it was beside and the copy, nothing else; the closed one left no file.
  const [listed] = await serverAnswers(stub.url, chat.home, [{ method: "thread/list", params: { limit: 50 } }]);
  expect((listed!.data as { name: string | null; preview: string }[]).map((thread) => thread.name ?? thread.preview).sort()).toEqual([name, chat.title].sort());
  expect(filesHolding(chat.home, kept[0]).length).toBeGreaterThan(0);
  expect(filesHolding(chat.home, closed)).toEqual([]);
});
