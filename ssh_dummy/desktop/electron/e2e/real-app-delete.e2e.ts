// Tracker #1023 (#651): "Delete for good…" on the PACKAGED app and the REAL `ragon app-server`. backlog-36.e2e.ts has a
// stand-in that takes the rows out of its own list, so it cannot see whether the chat and its subagent's
// chat are gone from disk, or whether a restarted server can still open them.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app-delete
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, restartDriven, type DrivenApp } from "./debug-port";
import { appEnv, filesHolding, packagedExe, serverAnswers, startApp } from "./real-app-session";
import { hasCallOutput, shellCallItem, startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

let stub: Stub | null = null;
let app: DrivenApp | null = null;

test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub?.close();
  stub = null;
});

const parent = "Look into marker-parent-41d7 with a helper.";
const task = "Helper task marker-child-8e02.";
const other = "What about marker-other-c6f9?";

/** The model: for `parent`, a file in the question's folder, a subagent for `task`, then an answer. */
function model(request: Record<string, unknown>): string | Record<string, unknown> {
  const text = JSON.stringify(request.input ?? []);
  if (!text.includes(parent)) return text.includes(task) ? "helper-done" : "pong";
  if (!hasCallOutput(request)) return shellCallItem(request, { command: "echo kept for later > note.txt" }) ?? "no shell tool was offered";
  if (!text.includes("spawn_agent")) return { type: "function_call", namespace: "multi_agent_v1", name: "spawn_agent", arguments: JSON.stringify({ message: task }) };
  return "parent-done";
}

test("a chat deleted for good takes its subagent's chat with it for the restarted server too, and leaves another chat and the question's files", async () => {
  test.setTimeout(420_000);
  stub = await startStub(model);
  app = await startApp(stub.url);
  let { page, home } = app;
  /** The chats whose session file holds `text`, by their ids; an archived chat's file counts too. */
  const idsHolding = (text: string) => ["sessions", "archived_sessions"].map((name) => path.join(home, ".ragon", name)).filter((dir) => fs.existsSync(dir)).flatMap((dir) => filesHolding(dir, text)).map((file) => /[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}(?=\.jsonl)/.exec(file)![0]);
  const row = (text: string) => page.locator(".sidebar .thread-row", { hasText: text });
  const ask = async (question: string, answer: string) => {
    await page.locator(".composer textarea").fill(question);
    await page.keyboard.press("Enter");
    await expect(page.getByText(answer, { exact: true }).first()).toBeVisible({ timeout: 120_000 });
  };

  await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  await ask(other, "pong");
  await page.getByRole("button", { name: "New question" }).click();
  await ask(parent, "parent-done");
  // The parent's file names the task as well; the child's does not hold the parent's question.
  const childIds = () => idsHolding(task).filter((id) => !idsHolding(parent).includes(id));
  await expect.poll(childIds, { timeout: 60_000 }).toHaveLength(1);
  const [child] = childIds();
  const [kept] = idsHolding(other);
  const [deleted] = idsHolding(parent);
  expect(new Set([child, kept, deleted]).size).toBe(3);
  const [note] = filesHolding(path.join(home, ".ragon", "ask"), "kept for later");
  expect(note).toMatch(/note\.txt$/);

  // Declined, nothing goes; accepted, the row does. The question names the chat, its subagents' and the files that stay.
  const remove = async (answer: "accept" | "dismiss") => {
    let asked = "";
    page.once("dialog", (question) => {
      asked = question.message();
      void question[answer]();
    });
    await row(parent).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Delete for good…" }).click();
    await expect.poll(() => asked).toContain(`• ${parent}`);
    expect(asked).toContain("Subagents' chats started from it go too. Files the agent wrote in a question's folder stay on disk.");
  };
  await remove("dismiss");
  await expect(row(parent)).toHaveCount(1);
  expect(idsHolding(parent)).toContain(deleted);
  await remove("accept");
  await expect(row(parent)).toHaveCount(0, { timeout: 30_000 });

  // Started again: the other chat is there and opens, the deleted one is not.
  app = await restartDriven(app, packagedExe(), appEnv(stub.url));
  ({ page, home } = app);
  await expect(row(other)).toBeVisible({ timeout: 90_000 });
  await expect(row(parent)).toHaveCount(0);
  await row(other).locator(".thread").click();
  await expect(page.getByText("pong", { exact: true }).first()).toBeVisible({ timeout: 60_000 });
  await app.browser.close();
  app.child.kill();

  // A server of its own: it opens the other chat and neither of the deleted ones, and nothing of them is on disk.
  const everyKind = { limit: 50, sourceKinds: ["cli", "vscode", "exec", "appServer", "subAgent", "subAgentThreadSpawn", "unknown"] };
  const [listed, archived, ...resumed] = await serverAnswers(stub.url, home, [
    { method: "thread/list", params: everyKind },
    { method: "thread/list", params: { ...everyKind, archived: true } },
    ...[kept, deleted, child].map((threadId) => ({ method: "thread/resume", params: { threadId } })),
  ]);
  expect((listed!.data as { id: string }[]).map((thread) => thread.id)).toEqual([kept]);
  expect(archived!.data).toEqual([]);
  expect(resumed.map((answer) => (answer?.thread as { id: string } | undefined)?.id ?? null)).toEqual([kept, null, null]);
  expect([...idsHolding(parent), ...idsHolding(task)]).toEqual([]);
  expect(fs.readFileSync(path.join(home, ".ragon", "ask", note), "utf8")).toBe("kept for later\n");
});
