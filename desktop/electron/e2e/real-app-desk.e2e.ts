// Work with documents (docs/apps/desktop/desk.md) in the packaged app with its real `ragon app-server`
// (#1017, #763): a task is started in the documents folder, the Files view lists what is really in it,
// a Word document opens in the preview, the file a turn writes is shown as what Ragon made, and the
// view chosen for the folder is still chosen after a restart. Only the model server is ours; the preview
// needs LibreOffice and bubblewrap on the machine.
import { expect, test, type Page } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, restartDriven, type DrivenApp } from "./debug-port";
import { appEnv, packagedExe, startApp, welcomed } from "./real-app-session";
import { shellCallItem, startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

const chapter = path.join(__dirname, "../../../tests/desk/doc/14_merge_chapter_drafts/inputs/ch1_receiving.docx");
const task = "Write the agenda for the dock meeting";
const agenda = "Bring the pallet scanner";

let stub: Stub | null = null;
let app: DrivenApp | null = null;

test.afterEach(async () => {
  if (app) await closeDriven(app);
  await stub?.close();
  app = stub = null;
});

async function workMode(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Mode", exact: true }).click({ timeout: 90_000 });
  await page.getByRole("menuitemradio", { name: /^Work/ }).click();
}

test("a folder of documents: its files, a Word preview, what a turn made, and the view after a restart", async () => {
  test.setTimeout(300_000);
  stub = await startStub((request) => {
    if (!JSON.stringify(request.input ?? "").includes(task)) return "pong";
    return shellCallItem(request, { command: `printf '# Agenda\\n\\n${agenda}\\n' > agenda.md` }) ?? "The agenda is written.";
  });
  let folder = "";
  app = await startApp(stub.url, (home) => {
    welcomed(home);
    folder = path.join(fs.realpathSync(home), "Documents", "Ragon");
    fs.mkdirSync(path.join(folder, "drafts"), { recursive: true });
    fs.copyFileSync(chapter, path.join(folder, "receiving.docx"));
    fs.writeFileSync(path.join(folder, "budget.csv"), "item,cost\npallets,40\n");
    fs.writeFileSync(path.join(folder, "drafts", "notes.md"), "Ask about dock two.\n");
  });
  const { url } = stub;
  let page = app.page;
  await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  await workMode(page);

  await page.locator(".project-chip").click();
  await page.getByRole("menuitem", { name: "New task in a folder…" }).click();
  await page.getByRole("dialog", { name: "New task in a folder" }).getByRole("button", { name: /^Use / }).click();
  const composer = page.locator(".composer textarea");
  await composer.fill("hello");
  await composer.press("Enter");
  await expect(page.getByText("pong").first()).toBeVisible({ timeout: 90_000 });
  await page.getByRole("button", { name: "Show as files" }).click();

  const files = () => page.getByRole("navigation", { name: "Files", exact: true });
  const preview = () => page.getByRole("region", { name: "Preview", exact: true });
  const row = (name: string) => files().getByRole("treeitem", { name, exact: true });
  await expect(row("receiving.docx")).toBeVisible();
  await expect(row("budget.csv")).toBeVisible();
  await row("drafts").getByRole("button").first().click();
  await expect(row("notes.md")).toBeVisible();
  await expect(row("agenda.md")).toHaveCount(0);

  await row("receiving.docx").getByRole("button").click();
  // LibreOffice makes the page and a canvas shows it: the chapter's text is ink on it, not text in the document.
  // On a 1280-pixel display the page is 266 pixels wide and its small letters are smoothed to grey: ink is anything clearly not paper.
  const sheet = preview().locator("canvas.pdf-page");
  await expect(sheet).toHaveCount(1, { timeout: 60_000 });
  const ink = () => sheet.evaluate((canvas: HTMLCanvasElement) => {
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    let dark = 0;
    for (let at = 0; at < data.length; at += 4) if (data[at + 3] > 200 && data[at] + data[at + 1] + data[at + 2] < 600) dark += 1;
    return dark;
  });
  await expect.poll(ink, { timeout: 20_000 }).toBeGreaterThan(500);

  await composer.fill(task);
  await composer.press("Enter");
  await expect(row("agenda.md")).toBeVisible({ timeout: 90_000 });
  expect(fs.readFileSync(path.join(folder, "agenda.md"), "utf8")).toContain(agenda);
  await expect(preview().getByText("What Ragon made", { exact: true })).toBeVisible();
  await expect(preview().locator(".desk-preview-name")).toHaveText("agenda.md");
  await expect(preview()).toContainText(agenda);

  app = await restartDriven(app, packagedExe(), appEnv(url));
  page = app.page;
  await workMode(page);
  await page.locator(".thread", { hasText: "hello" }).click({ timeout: 60_000 });
  await expect(page.getByRole("button", { name: "Show as code" })).toBeVisible({ timeout: 60_000 });
  await expect(row("agenda.md")).toBeVisible();
  await expect(row("receiving.docx")).toBeVisible();
});
