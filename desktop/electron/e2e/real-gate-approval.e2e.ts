// Packaged app + real `ragon app-server` + scripted model (TG114-1, tracker #292 / parent #114):
// Work window command approval (Deny / Approve) and the Read only permission profile against the
// real app-server rather than stand-in.ts.
//
// Acceptance:
// - A shell write asking for approval raises the Work approval card (`Run this command?`).
// - Deny sits behind the `shellApprovalDeny` switch, on by default; Settings switches it off.
// - Deny leaves the file untouched; auto-approving the request would write the file here and fail.
// - Approve (`Allow once`) executes the command and writes the file.
// - Selecting `Read only` in the permission picker blocks a shell write on disk.
//
// The dedicated release step runs `playwright test real-gate-approval` with RAGON_REAL_E2E=1
// after packaging the app with `resources/ragon`.
import { expect, test, type Page } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { packagedAppExecutable } from "../src/real-ragon";
import { closeDriven, launchOverCdp, welcomed, type DrivenApp } from "./debug-port";
import { messageItem, shellCallItem, startStub, type ShellCallOption, type Stub } from "./real-stub";
import { withWindowsSandbox } from "./windows-sandbox";

const out = path.join(__dirname, "..", "out");
const exe = packagedAppExecutable(out);
test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

// The app-server also sends requests of its own (the memory agent, with the same tools), and one can
// reach the stub first; only the request carrying the typed message is the thread under test.
function asksFor(request: Record<string, unknown>, prompt: string): boolean {
  const input = Array.isArray(request.input) ? (request.input as { role?: string; content?: { text?: string }[] }[]) : [];
  return input.some((item) => item.role === "user" && Array.isArray(item.content) && item.content.some((part) => part.text === prompt));
}

async function switchToWork(page: Page): Promise<void> {
  const modeButton = page.getByRole("button", { name: "Mode", exact: true });
  await expect(modeButton).toBeVisible({ timeout: 90_000 });
  if ((await modeButton.innerText()).trim() !== "Work") {
    await modeButton.click();
    await page.getByRole("menuitemradio", { name: /^Work/ }).click();
  }
  await expect.poll(() => page.url(), { timeout: 30_000 }).toBe("app://-/index.html#work");
}

async function createAndSelectProject(page: Page, home: string, name: string): Promise<string> {
  await page.getByRole("button", { name: "New project" }).first().click();
  const dialog = page.getByRole("dialog", { name: "New project" });
  await dialog.getByRole("textbox", { name: "Name" }).fill(name);
  await dialog.getByRole("button", { name: "Create project" }).click();
  const heading = page.locator(".server-project h2", { hasText: name });
  await expect(heading).toBeVisible({ timeout: 30_000 });
  await heading.click();
  const folder = path.join(home, "ragon-projects", "local", name.toLowerCase());
  expect(fs.existsSync(folder), `expected project folder ${folder}`).toBe(true);
  return folder;
}

function writeFileCommand(name: string, text: string): string {
  return process.platform === "win32"
    ? `$ErrorActionPreference = 'Stop'; Set-Content -LiteralPath '${name}' -Value '${text}' -NoNewline`
    : `printf '${text}' > ${name}`;
}

test.describe("Work command approval and Read only against the real ragon app-server", () => {
  let stub: Stub | null = null;
  let app: DrivenApp | null = null;

  test.afterEach(async () => {
    await closeDriven(app);
    app = null;
    if (stub) {
      await stub.close();
      stub = null;
    }
  });

  const launchWorkApp = async (stubUrl: string): Promise<DrivenApp> => {
    expect(exe, "no packaged app: run `npm run package` first").not.toBeNull();
    app = await launchOverCdp(exe!, { DREAMFERENCE_VLLM_HOST: stubUrl, RAGON_HIDDEN: "1" }, 90_000, (home) => {
      welcomed(home);
      withWindowsSandbox(home);
    });
    return app;
  };

  test("approval for a shell write: Deny leaves the file untouched, Approve writes it, and auto-approval is caught", async () => {
    test.setTimeout(240_000);
    let nextCall: ShellCallOption = {
      command: writeFileCommand("target.txt", "written-by-shell"),
      sandboxPermissions: "require_escalated",
      justification: "Write target.txt with approval",
    };
    let doneText = "done-deny";
    let prompt = "Write target.txt first try";
    stub = await startStub((req) => (asksFor(req, prompt) ? shellCallItem(req, nextCall) : null) ?? messageItem(doneText));

    const { page, home } = await launchWorkApp(stub.url);
    await switchToWork(page);
    const projectDir = await createAndSelectProject(page, home, "approvalproj");
    const targetFile = path.join(projectDir, "target.txt");

    const composer = page.getByRole("textbox", { name: "Message", exact: true });
    await expect(composer).toBeVisible({ timeout: 30_000 });

    // Turn 1: escalated shell write raises an approval card; before answering, and after Deny, the file does not exist.
    // If the approval reply were auto-approved, either `.approval` would never stay waiting or `target.txt` would be written.
    await composer.fill(prompt);
    await page.getByRole("button", { name: "Send", exact: true }).click();

    const card = page.locator(".approval", { hasText: "Run this command?" });
    await expect(card).toBeVisible({ timeout: 60_000 });
    await expect(card).toContainText("target.txt");
    expect(fs.existsSync(targetFile), "file must not exist while waiting for approval").toBe(false);

    await card.getByRole("button", { name: "Deny", exact: true }).click();
    await expect(page.getByText("done-deny").first()).toBeVisible({ timeout: 60_000 });
    await expect(page.locator(".approval")).toHaveCount(0);
    expect(fs.existsSync(targetFile), "Deny must leave target.txt untouched (auto-approval would write it)").toBe(false);

    // Turn 2: Approve (`Allow once`) runs the shell write and creates target.txt on disk.
    doneText = "done-approve";
    nextCall = {
      command: writeFileCommand("target.txt", "written-after-approve"),
      sandboxPermissions: "require_escalated",
      justification: "Write target.txt after approval",
    };
    prompt = "Write target.txt second try";
    await composer.fill(prompt);
    await page.getByRole("button", { name: "Send", exact: true }).click();

    const secondCard = page.locator(".approval", { hasText: "Run this command?" });
    await expect(secondCard).toBeVisible({ timeout: 60_000 });
    expect(fs.existsSync(targetFile), "file must still be absent before clicking Allow once").toBe(false);

    await secondCard.getByRole("button", { name: "Allow once", exact: true }).click();
    await expect(page.getByText("done-approve").first()).toBeVisible({ timeout: 60_000 });
    await expect(page.locator(".approval")).toHaveCount(0);
    expect(fs.existsSync(targetFile), "Approve must write target.txt").toBe(true);
    expect(fs.readFileSync(targetFile, "utf8")).toBe("written-after-approve");
  });

  test("Deny is on by default: the card offers it until Settings switches it off, and again once it is back on", async () => {
    test.setTimeout(240_000);
    const prompt = "Write switch.txt";
    stub = await startStub(
      (req) =>
        (asksFor(req, prompt)
          ? shellCallItem(req, {
              command: writeFileCommand("switch.txt", "written-by-shell"),
              sandboxPermissions: "require_escalated",
              justification: "Write switch.txt with approval",
            })
          : null) ?? messageItem("done-switch"),
    );

    const { page, home } = await launchWorkApp(stub.url);
    await switchToWork(page);
    const projectDir = await createAndSelectProject(page, home, "switchproj");

    await page.getByRole("textbox", { name: "Message", exact: true }).fill(prompt);
    await page.getByRole("button", { name: "Send", exact: true }).click();

    const card = page.locator(".approval", { hasText: "Run this command?" });
    await expect(card.getByRole("button", { name: "Allow once", exact: true })).toBeVisible({ timeout: 60_000 });
    await expect(card.getByRole("button", { name: "Stop the turn", exact: true })).toBeVisible();
    await expect(card.getByRole("button", { name: "Deny", exact: true })).toBeVisible();

    // Switched off in Settings, the waiting card loses Deny; switched on again, it gains it back.
    await page.keyboard.press("ControlOrMeta+,");
    const toggle = page.getByRole("checkbox", { name: /Offer Deny on command approvals/ });
    await expect(toggle).toBeChecked();
    await toggle.uncheck();
    await expect(toggle).not.toBeChecked();
    await page.getByRole("button", { name: "Back to the app" }).click();
    await expect(card.getByRole("button", { name: "Allow once", exact: true })).toBeVisible();
    await expect(card.getByRole("button", { name: "Deny", exact: true })).toHaveCount(0);
    await page.keyboard.press("ControlOrMeta+,");
    await toggle.check();
    await expect(toggle).toBeChecked();
    await page.getByRole("button", { name: "Back to the app" }).click();
    await expect(card.getByRole("button", { name: "Deny", exact: true })).toBeVisible();
    expect(fs.existsSync(path.join(projectDir, "switch.txt")), "nothing ran while the card waited").toBe(false);
  });

  test("Read only blocks a shell write on disk without writing the file", async () => {
    test.setTimeout(240_000);
    const prompt = "Try writing readonly.txt under Read only";
    stub = await startStub(
      (req) =>
        (asksFor(req, prompt) ? shellCallItem(req, { command: writeFileCommand("readonly.txt", "should-be-blocked") }) : null) ??
        messageItem("done-readonly"),
    );

    const { page, home } = await launchWorkApp(stub.url);
    await switchToWork(page);
    const projectDir = await createAndSelectProject(page, home, "readonlyproj");
    const blockedFile = path.join(projectDir, "readonly.txt");

    // Pick Read only in Work's permission picker before starting the thread.
    const picker = page.getByRole("button", { name: /^Change permissions/ });
    await expect(picker).toBeVisible({ timeout: 30_000 });
    await picker.click();
    await page.getByRole("menu", { name: "Change permissions" }).getByRole("menuitemradio", { name: /^Read only/ }).click();
    await expect(page.getByRole("button", { name: "Change permissions: Read only" })).toBeVisible();

    const composer = page.getByRole("textbox", { name: "Message", exact: true });
    await composer.fill(prompt);
    await page.getByRole("button", { name: "Send", exact: true }).click();

    await expect(page.getByText("done-readonly").first()).toBeVisible({ timeout: 60_000 });
    await expect(page.locator(".approval")).toHaveCount(0);
    expect(fs.existsSync(blockedFile), "Read only sandbox must block writing readonly.txt").toBe(false);
    // The shell call the stub emitted (`call-1`) came back to the model as a tool output that reports the
    // sandbox's write rejection: a missing file alone would also follow from a tool error before execution.
    expect(stub.requests.length).toBeGreaterThanOrEqual(2);
    const outputs = stub.requests
      .flatMap((request) => (Array.isArray(request.input) ? (request.input as Record<string, unknown>[]) : []))
      .filter((item) => typeof item.type === "string" && item.type.endsWith("call_output") && item.call_id === "call-1");
    // The same output is replayed in each later request of the thread; one distinct output is what matters.
    const distinct = [...new Set(outputs.map((item) => JSON.stringify(item.output)))];
    expect(distinct, "the output of the emitted shell call call-1").toHaveLength(1);
    const outputText = distinct[0];
    const writeRefused = process.platform === "win32"
      ? /Process exited with code 1[\s\S]*Access to the path [^\r\n]*readonly\.txt[^\r\n]*is denied/i
      : process.platform === "darwin"
        ? /Process exited with code 1[\s\S]*operation not permitted: readonly\.txt/
        : /Process exited with code 1[\s\S]*Read-only file system/;
    expect(outputText, "the shell ran under the sandbox and its write was rejected").toMatch(writeRefused);
    expect(outputText, "not a tool-invocation error").not.toMatch(/unsupported call|failed to parse|unknown tool|invalid arguments|respond to the model/i);
  });
});
