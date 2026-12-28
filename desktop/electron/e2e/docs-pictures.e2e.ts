// The pictures on docs/apps/desktop/{install,use,review,desk,browser,automations}.md (#927), docs/apps/ask.md (#898)
// and docs/get-started/first-task.md (#922), taken from the PACKAGED app with its real `ragon app-server`: only the
// model server and the scratch projects are ours, and every name in them is made up.
// docs/apps/{web,admin}.md (#898) come from the real `ragon web` of the same build, which
// `scripts/docs_pictures_node.py` starts with a made-up account; RAGON_DOCS_WEB names its folder.
// Not a check: it runs only when RAGON_DOCS_PICTURES names a folder for the PNGs, and a person looks at them before they
// go to docs/assets/desktop/. It does refuse a picture that shows this computer's user or host name.
//   RAGON_DOCS_PICTURES=/tmp/pictures xvfb-run -a npx playwright test -c e2e/playwright.config.ts docs-pictures
import { chromium, expect, test, type Locator, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { closeDriven, launchOverCdp, type DrivenApp } from "./debug-port";
import { appEnv, holdTurn, packagedExe, welcomed, workMode, type SeededChat } from "./real-app-session";
import { hasCallOutput, patchItem, shellCallItem, startStub, userTexts, type Stub, type StubResponder } from "./real-stub";

const out = process.env.RAGON_DOCS_PICTURES ?? "";
const size = { width: 1280, height: 800 };

let stub: Stub | null = null;
let app: DrivenApp | null = null;
test.setTimeout(240_000);
test.afterEach(async () => {
  await closeDriven(app);
  await stub?.close();
  app = stub = null;
  delete process.env.RAGON_E2E_STUB_NODE;
});

/** The app in light colours at the pictures' size, two pixels to a point. `firstLaunch` leaves the home untouched. */
async function start(answer: string | StubResponder, prepare: (home: string) => void, firstLaunch = false): Promise<Page> {
  stub = await startStub(answer, "ragon-engine", undefined, "qwen3.8-27b");
  // A hidden window draws no pictures: give the run a display of its own (xvfb-run), not a person's.
  app = await launchOverCdp(packagedExe(), { ...appEnv(stub.url), RAGON_HIDDEN: "" }, 90_000, (home) => {
    if (!firstLaunch) {
      welcomed(home);
      fs.writeFileSync(path.join(home, ".local", "share", "dev.dreamference.ragon", "prefs.json"), JSON.stringify({ welcomed: true, firstStepsHidden: true }));
    }
    prepare(home);
  }, () => ["--force-device-scale-factor=2"]);
  const { page } = app;
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "reduce" });
  await page.setViewportSize(size);
  if (!firstLaunch) await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  return page;
}

async function save(page: Page, name: string): Promise<void> {
  const shown = (await page.locator("body").innerText()).toLowerCase();
  for (const own of [os.userInfo().username, os.hostname()]) expect(shown).not.toContain(own.toLowerCase());
  await page.mouse.move(size.width / 2, size.height - 1);
  fs.mkdirSync(out, { recursive: true });
  await page.screenshot({ path: path.join(out, `${name}.png`), animations: "disabled", caret: "hide" });
}

/** A folder below the scratch home, with `files`; a git repository with one commit when `git`. */
function project(home: string, name: string, files: Record<string, string>, git = true): string {
  const folder = path.join(fs.realpathSync(home), "projects", name);
  for (const [file, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(folder, file)), { recursive: true });
    fs.writeFileSync(path.join(folder, file), text);
  }
  if (git) {
    const run = (...args: string[]) => execFileSync("git", ["-C", folder, "-c", "user.name=e2e", "-c", "user.email=e2e@example.invalid", ...args], { stdio: "ignore" });
    run("init", "-b", "main");
    run("add", "-A");
    run("commit", "-m", "start");
  }
  fs.appendFileSync(path.join(home, ".ragon", "config.toml"), `[projects."${folder}"]\ntrust_level = "trusted"\n`);
  return folder;
}

/** Holds the chat's first turn on the real server and opens the chat. */
async function openChat(page: Page, chat: SeededChat): Promise<void> {
  await holdTurn(stub!.url, chat);
  await page.reload();
  await workMode(page);
  await page.locator(".thread", { hasText: chat.title.slice(0, 40) }).click({ timeout: 60_000 });
}

/** Opens the Review pane beside the chat, on the changes that are not staged. */
async function openReview(page: Page): Promise<Locator> {
  await page.getByRole("button", { name: "Review", exact: true }).click();
  const pane = page.getByRole("complementary", { name: "Review" });
  await pane.getByRole("navigation", { name: "Scope" }).getByRole("button", { name: "Unstaged" }).click();
  return pane;
}

const ROUTE = `"""Distances on a trail map."""

from math import hypot


def length(points):
    total = 0
    for i in range(len(points)):
        a, b = points[i], points[i + 1]
        total += hypot(b[0] - a[0], b[1] - a[1])
    return total
`;

test("review", async () => {
  let chat!: SeededChat;
  const page = await start(
    (request) => {
      if (hasCallOutput(request)) return "Fixed. `length` read one point past the end of the trail. It now walks the points in pairs, so a trail with one point has length 0.";
      return patchItem("call-1", [
        "*** Update File: trails/route.py",
        "@@ def length(points):",
        "     total = 0",
        "-    for i in range(len(points)):",
        "-        a, b = points[i], points[i + 1]",
        "+    for a, b in zip(points, points[1:]):",
        "         total += hypot(b[0] - a[0], b[1] - a[1])",
        "     return total",
      ]);
    },
    (home) => {
      const repo = project(home, "trail-map", { "trails/route.py": ROUTE, "README.md": "# Trail map\n" });
      chat = { repo, title: "Fix the crash when a trail's length is measured", home };
    },
  );
  await openChat(page, chat);
  expect(fs.readFileSync(path.join(chat.repo, "trails/route.py"), "utf8")).toContain("zip(points, points[1:])");
  const pane = await openReview(page);
  await expect(pane.locator(".file-name")).toHaveText([/route\.py/]);
  const line = pane.locator(".diff-line, tr, [class*=line]").filter({ hasText: "zip(points, points[1:])" }).last();
  await line.hover();
  await line.getByRole("button", { name: "Comment on this line" }).click();
  await pane.getByRole("textbox", { name: "Comment", exact: true }).fill("Add a test for a trail with one point.");
  await save(page, "review");
});

test("first-task", async () => {
  // The request is the one the page tells the reader to send.
  const text = fs.readFileSync(path.join(__dirname, "..", "..", "..", "docs", "get-started", "first-task.md"), "utf8");
  const task = text.match(/^> (.+)$/m)![1];
  let chat!: SeededChat;
  const page = await start(
    (request) => {
      const done = (request.input as { type?: string }[]).filter((item) => item.type?.endsWith("call_output")).length;
      if (done === 0) return shellCallItem(request, { command: "python3 -m unittest" })!;
      if (done === 1) return patchItem("call-2", ["*** Update File: README.md", "@@", " Distances and times for the walks from the station.", "+", "+## Run the tests", "+", "+```bash", "+python3 -m unittest", "+```"]);
      return "The README had no command for running the tests. I ran `python3 -m unittest`: one test ran and passed. I added a short section with that command to `README.md` and left the edit unstaged.";
    },
    (home) => {
      const repo = project(home, "trail-map", {
        "README.md": "# Trail map\n\nDistances and times for the walks from the station.\n",
        "trails.py": "def minutes(km):\n    return round(km * 15)\n",
        "test_trails.py": "import unittest\n\nfrom trails import minutes\n\n\nclass Minutes(unittest.TestCase):\n    def test_four_kilometres_take_an_hour(self):\n        self.assertEqual(minutes(4), 60)\n",
        ".gitignore": "__pycache__/\n",
      });
      chat = { repo, title: task, home };
    },
  );
  await openChat(page, chat);
  await expect(page.getByText("left the edit unstaged").first()).toBeVisible({ timeout: 60_000 });
  // What the picture says happened did happen: the tests ran and passed, and the README is the only changed file.
  const outputs = stub!.requests.flatMap((request) => request.input as { type?: string }[]).filter((item) => item.type?.endsWith("call_output"));
  expect(JSON.stringify(outputs)).toContain("Ran 1 test");
  expect(execFileSync("git", ["-C", chat.repo, "status", "--short"], { encoding: "utf8" })).toBe(" M README.md\n");
  const pane = await openReview(page);
  await expect(pane.locator(".file-name")).toHaveText([/README\.md/]);
  await expect(pane.getByText("## Run the tests")).toBeVisible();
  await save(page, "first-task");
});

test("desk", async () => {
  const task = "Create a one-page meeting agenda as a Word document and save it in this folder.";
  const agenda = "dock-meeting-agenda.docx";
  let made = "";
  let folder = "";
  const page = await start(
    (request) => {
      if (!JSON.stringify(request.input ?? "").includes(task)) return "Ready.";
      return shellCallItem(request, { command: `cp ../.agenda/${agenda} .` }) ?? "The agenda is ready: one page, four topics, 45 minutes.";
    },
    (home) => {
      folder = project(home, "Dock meeting", { "budget.csv": "item,cost\npallets,40\nstraps,12\n", "notes.md": "Ask about dock two.\n" }, false);
      made = path.join(folder, "..", ".agenda");
      fs.mkdirSync(made);
      fs.writeFileSync(path.join(made, "dock-meeting-agenda.html"), `<html><body style="font-family: sans-serif"><h1>Dock meeting</h1><p>Monday, 09:00 to 09:45, meeting room 2</p>
<h2>Agenda</h2><ol><li>Deliveries of the last week (10 min)</li><li>Dock two: when is the gate repaired? (15 min)</li><li>Pallets and straps: the budget (10 min)</li><li>Who does what until Friday (10 min)</li></ol>
<h2>Please bring</h2><ul><li>The pallet scanner</li><li>Your list of open deliveries</li></ul></body></html>`);
      execFileSync("soffice", [`-env:UserInstallation=file://${home}/office`, "--headless", "--convert-to", "docx:MS Word 2007 XML", "--outdir", made, path.join(made, "dock-meeting-agenda.html")], { stdio: "ignore", timeout: 90_000 });
    },
  );
  const chat = { repo: folder, title: "What is in this folder?", home: app!.home };
  await openChat(page, chat);
  const composer = page.locator(".composer textarea");
  await composer.fill(task);
  await composer.press("Enter");
  await expect(page.getByText("The agenda is ready").first()).toBeVisible({ timeout: 90_000 });
  await page.getByRole("button", { name: "Show as files" }).click();
  await page.getByRole("navigation", { name: "Files", exact: true }).getByRole("treeitem", { name: agenda, exact: true }).getByRole("button").click();
  const preview = page.getByRole("region", { name: "Preview", exact: true });
  await expect(preview.locator("canvas.pdf-page")).toHaveCount(1, { timeout: 60_000 });
  await page.waitForTimeout(1_500);
  await save(page, "desk");
});

const SITE = `<!doctype html><html lang="en"><meta charset="utf-8"><title>Trail map</title><style>
body{margin:0;font:16px/1.5 sans-serif;color:#1d2a22;background:#f6f8f4}header{background:#2f6b4a;color:#fff;padding:20px 28px}h1{margin:0;font-size:26px}
main{padding:24px 28px;display:grid;gap:14px}article{background:#fff;border:1px solid #d6dfd3;border-radius:10px;padding:14px 18px}h2{margin:0 0 4px;font-size:18px}p{margin:0;color:#52635a}
</style><header><h1>Trail map</h1><p style="color:#d9ebdf">Three walks from the station</p></header><main>
<article><h2>Lake loop</h2><p>6.2 km, flat, about 1 h 30 min</p></article><article><h2>Mill path</h2><p>4.8 km, one steep part, about 1 h 20 min</p></article>
<article><h2>Ridge walk</h2><p>11.5 km, 420 m up, about 4 h</p></article></main></html>`;

test("browser", async () => {
  const server = http.createServer((_request, response) => response.writeHead(200, { "Content-Type": "text/html" }).end(SITE));
  await new Promise<void>((resolve) => server.listen(5173, "127.0.0.1", resolve));
  try {
    const address = `http://localhost:${(server.address() as AddressInfo).port}/`;
    let chat!: SeededChat;
    const page = await start("The start page lists the three walks, each with its length and time. Open it in the preview at `localhost:5173`.", (home) => {
      const repo = project(home, "trail-map", { "index.html": SITE });
      chat = { repo, title: "Make a start page for the three walks", home };
    });
    await openChat(page, chat);
    await page.getByRole("button", { name: "Review", exact: true }).waitFor();
    await page.keyboard.press("ControlOrMeta+t");
    if (await page.getByRole("menuitem", { name: "Preview" }).isVisible().catch(() => false)) await page.getByRole("menuitem", { name: "Preview" }).click();
    await page.getByRole("textbox", { name: "Address" }).or(page.getByRole("combobox", { name: "Address" })).fill(address);
    await page.keyboard.press("Enter");
    const context = page.context();
    await expect.poll(() => context.pages().some((entry) => entry.url() === address), { timeout: 30_000 }).toBe(true);
    // The page is a view of its own over the tab, which a picture of the window leaves out: its own picture is laid where it is.
    const view = context.pages().find((entry) => entry.url() === address)!;
    const surface = page.getByRole("region", { name: "The previewed page" });
    const box = (await surface.boundingBox())!;
    await view.setViewportSize({ width: Math.round(box.width), height: Math.round(box.height) });
    const picture = (await view.screenshot()).toString("base64");
    await surface.evaluate((node, data) => {
      const image = new Image();
      image.src = `data:image/png;base64,${data}`;
      image.style.cssText = "display:block;width:100%;height:100%";
      node.replaceChildren(image);
      return image.decode();
    }, picture);
    await save(page, "browser");
  } finally {
    server.close();
  }
});

test("automations", async () => {
  let repo = "";
  const page = await start("Ready.", (home) => {
    fs.writeFileSync(path.join(home, ".ragon", "config.toml"), "[features]\nscheduled_view = true\n");
    repo = project(home, "trail-map", { "README.md": "# Trail map\n" });
  });
  await openChat(page, { repo, title: "What does this project do?", home: app!.home });
  await page.getByRole("button", { name: /Scheduled/ }).first().click();
  await page.getByRole("button", { name: "New automation" }).click();
  const form = page.locator("[aria-label='New automation']").last();
  await form.getByLabel("Automation name").fill("Daily dependency check");
  await form.getByLabel("Automation prompt").fill("Look for dependencies with a newer version or a known security problem. Say which file names each one and what would change. End with NO_FINDINGS when there is nothing to report.");
  await form.getByLabel("Schedule preset").selectOption("weekdays");
  await form.scrollIntoViewIfNeeded();
  await page.waitForTimeout(1_000);
  await save(page, "automations");
});

test("ask", async () => {
  // The question is the one the page tells the reader to try.
  const question = "What should I check before sending a spreadsheet to a client?";
  const page = await start(
    "Check four things:\n\n1. **Hidden content.** Unhide sheets, rows and columns, and read the comments.\n2. **Formulas.** Look for error values and links to files the client does not have.\n3. **Totals.** Add up one column by hand and compare.\n4. **The file name.** It should say what the file is and its date.",
    () => {},
  );
  const composer = page.getByPlaceholder("Ask anything…");
  await composer.fill(question);
  await composer.press("Enter");
  await expect(page.getByText("The file name.").first()).toBeVisible({ timeout: 90_000 });
  await page.waitForTimeout(1_500);
  await save(page, "ask");
});

test("install", async () => {
  // The first launch names the machine the model runs on.
  process.env.RAGON_E2E_STUB_NODE = "my-node";
  const page = await start("Ready.", () => {}, true);
  await expect(page.getByRole("heading", { name: "Welcome to Ragon" })).toBeVisible({ timeout: 90_000 });
  await expect(page.getByText("The model runs on my-node.")).toBeVisible();
  await page.waitForTimeout(1_000);
  await save(page, "install");
});

test("use", async () => {
  let chat!: SeededChat;
  const answer = (request: Record<string, unknown>) =>
    userTexts(request).at(-1)?.includes("README")
      ? "The README has a title, `Trail map`, and one line: three walks from the station."
      : "The project has a short README for a set of walks from the station. There is no code in it yet.";
  const page = await start(answer, (home) => {
    const repo = project(home, "trail-map", { "README.md": "# Trail map\n\nThree walks from the station.\n" });
    chat = { repo, title: "What does this project do?", home };
  });
  await openChat(page, chat);
  const composer = page.locator(".composer textarea");
  await composer.fill("What is in the README?");
  await composer.press("Enter");
  await expect(page.getByText("and one line").first()).toBeVisible({ timeout: 90_000 });
  await page.waitForTimeout(5_000);
  await save(page, "use");
});

const web = process.env.RAGON_DOCS_WEB ?? "";

/** The web page, signed in with the made-up administrator account. */
async function signedIn(run: (page: Page) => Promise<void>): Promise<void> {
  const read = (name: string) => fs.readFileSync(path.join(web, name), "utf8").trim();
  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({ viewport: size, deviceScaleFactor: 1, colorScheme: "light", reducedMotion: "reduce" });
    const page = await context.newPage();
    await page.addLocatorHandler(page.getByRole("dialog", { name: /^welcome/i }), (dialog) => dialog.getByRole("button", { name: /^not now$/i }).click());
    await page.goto(new URL("/login", read("url")).toString());
    await page.getByLabel(/^(user ?name|name)$/i).fill(read("user"));
    await page.getByLabel(/^password$/i).fill(read("password"));
    await page.getByRole("button", { name: /^sign in$/i }).click();
    await expect(page.getByRole("button", { name: "Mode", exact: true })).toBeVisible({ timeout: 90_000 });
    await run(page);
  } finally {
    await browser.close();
  }
}

test("web", async () => {
  test.skip(!web, "needs RAGON_DOCS_WEB (scripts/docs_pictures_node.py)");
  await signedIn(async (page) => {
    // The two entry points the page names, shown open.
    await page.getByRole("button", { name: "Mode", exact: true }).click();
    await expect(page.getByRole("menuitemradio", { name: /^Work/ })).toBeVisible();
    await save(page, "web");
  });
});

test("admin", async () => {
  test.skip(!web, "needs RAGON_DOCS_WEB (scripts/docs_pictures_node.py)");
  await signedIn(async (page) => {
    await page.getByRole("button", { name: "Admin", exact: true }).click();
    // A new node offers its setup first; the page documents the view behind it.
    await page.getByRole("button", { name: "Not now" }).click({ timeout: 60_000 });
    await expect(page.getByText("No active problems across 1 node.")).toBeVisible({ timeout: 60_000 });
    await page.waitForTimeout(3_000);
    await save(page, "admin");
  });
});
