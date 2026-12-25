// Tracker #656: Work's /review reads the checkout's actual uncommitted changes, on the PACKAGED app and
// the REAL `ragon app-server` (phase2.e2e.ts has a stand-in that makes up the review without reading
// anything). The model is ours and knows nothing: it asks for `git diff` with the server's own tool and
// reports the added line it is given back, so a finding on screen came from the working tree.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, type DrivenApp } from "./debug-port";
import { openWorkChat, startApp, welcomedWithChat, type SeededChat } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

type Item = { type?: string; role?: string; output?: unknown; name?: string; call_id?: string };

let stub: Stub;
let app: DrivenApp | null = null;
let chat: SeededChat;
let reviews = 0;
/** What `git diff` answered in each review, as the server sent it back to the model. */
const diffs: string[] = [];

const say = (text: string) => ({ type: "message", role: "assistant", id: "msg-1", content: [{ type: "output_text", text }] });

/** The model: in a review, `git diff` first, then a finding for the line that diff added, if any. */
function model(body: Record<string, unknown>): Record<string, unknown> {
  const input = (body.input ?? []) as Item[];
  if (!JSON.stringify(body).includes("Review the current code changes")) return say("pong");
  const last = input[input.length - 1];
  if (last?.type !== "function_call_output") {
    const tools = ((body.tools ?? []) as { name?: string }[]).map((tool) => tool.name);
    const name = tools.includes("exec_command") ? "exec_command" : "shell_command";
    const args = name === "exec_command" ? { cmd: "git diff" } : { command: "git diff" };
    return { type: "function_call", id: `fc-${++reviews}`, call_id: `review-${reviews}`, name, arguments: JSON.stringify(args) };
  }
  const output = JSON.stringify(last.output);
  diffs.push(output);
  const added = /quokka-[a-z0-9-]+/.exec(output)?.[0];
  return say(JSON.stringify({
    findings: added ? [{ title: `Stray ${added}`, body: `The diff adds ${added}.`, confidence_score: 0.9, priority: 1,
      code_location: { absolute_file_path: path.join(chat.repo, "greeting.txt"), line_range: { start: 2, end: 2 } } }] : [],
    overall_correctness: added ? "patch is incorrect" : "patch is correct",
    overall_explanation: added ? "One finding." : "Nothing is uncommitted.",
    overall_confidence_score: 0.9,
  }));
}

test.beforeEach(async () => {
  stub = await startStub(model);
});
test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub.close();
});

test("/review reports the line the working tree holds uncommitted, and nothing of it once reverted", async () => {
  test.setTimeout(300_000);
  app = await startApp(stub.url, (home) => (chat = welcomedWithChat(home)));
  const { page } = app;
  const file = path.join(chat.repo, "greeting.txt");
  fs.writeFileSync(file, "hello\nquokka-8d21-uncommitted\n");
  await openWorkChat(page, stub.url, chat);

  const composer = page.getByRole("textbox", { name: "Message", exact: true });
  const review = async () => {
    await composer.fill("/review");
    await composer.press("Enter");
  };
  await review();
  await expect(page.locator(".review-result")).toContainText("Stray quokka-8d21-uncommitted", { timeout: 90_000 });
  expect(diffs.at(-1)).toContain("+quokka-8d21-uncommitted");

  fs.writeFileSync(file, "hello\n");
  await review();
  await expect(page.locator(".review-result")).toHaveCount(2, { timeout: 90_000 });
  await expect(page.locator(".review-result").nth(1)).toContainText("Nothing is uncommitted.");
  await expect(page.locator(".review-result").nth(1)).not.toContainText("quokka");
  expect(diffs.at(-1)).not.toContain("quokka");
});
