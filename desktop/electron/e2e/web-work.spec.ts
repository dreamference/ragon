import { resolve } from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";

const ui = resolve(__dirname, "../../ui");
let server: ViteDevServer;
let origin: string;

test.beforeAll(async () => {
  server = await createServer({ root: ui, server: { host: "127.0.0.1", port: 0, hmr: false, watch: null }, logLevel: "error" });
  await server.listen();
  origin = new URL(server.resolvedUrls!.local[0]).origin;
});

test.afterAll(async () => server?.close());

async function openWork(page: Page, { width, height, work = false, prefs = {}, messageCount = 0, airgapped = false }: {
  width: number; height: number; work?: boolean; prefs?: Record<string, unknown>; messageCount?: number; airgapped?: boolean;
}) {
  await page.setViewportSize({ width, height });
  await page.route("**/ragon/v1/setup", (route) => route.fulfill({ json: { accounts: false, local: true } }));
  await page.addInitScript(({ work, prefs, messageCount, airgapped }) => {
    localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true, ...prefs }));
    const folder = "/work/project";
    const thread = messageCount ? {
      id: "long-chat", preview: "Long chat", cwd: folder, createdAt: 1, updatedAt: 1,
      name: null, status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
      turns: Array.from({ length: messageCount }, (_, index) => ({
        id: `turn-${index}`, status: "completed", error: null, items: [
          { type: "userMessage", id: `user-${index}`, content: [{ type: "text", text: `Question ${index + 1}`, text_elements: [] }] },
          { type: "agentMessage", id: `agent-${index}`, text: `Answer ${index + 1}` },
        ],
      })),
    } : null;
    const replies: Record<string, unknown> = {
      "config/read": { config: {} },
      "configRequirements/read": { requirements: null },
      "thread/list": { data: thread ? [{ ...thread, turns: [] }] : [], nextCursor: null },
      "thread/resume": { thread },
      "model/list": { data: [] },
      "permissionProfile/list": { data: [] },
      "fs/readDirectory": { entries: [] },
      "command/exec": { exitCode: 0 },
    };
    // Only the app-server transport is replaced. Without a desktop host marker this is the Web renderer.
    Object.defineProperty(window, "electronBridge", { value: {
      async sendMessageFromView({ type, message }: { type: string; message?: { id?: number; method?: string } }) {
        if (type === "work/start") return { started: true, served_model: "test-model", ask_root: "/work/ask" };
        if (type === "work/target") return { cwd: work ? folder : null, thread: thread?.id ?? null };
        if (type === "work/airgapped") return { level: airgapped ? "on" : "off", source: "fixture" };
        if (type === "work/advisor-status" && airgapped) return { state: "off", node: null, level: "auto" };
        if (type === "editors/list") return [];
        if (type !== "work/send" || message?.id === undefined || !message.method) return null;
        const { id, method } = message;
        if (method === "command/exec") document.documentElement.dataset.terminalStarted = "true";
        const result = replies[method] ?? {};
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id, result } },
        })));
        return undefined;
      },
    } });
  }, { work, prefs, messageCount, airgapped });
  await page.goto(`${origin}/${work ? "#work" : ""}`);
  await expect(page.locator(work ? ".work.view-work" : ".work.view-ask")).toBeVisible();
  await expect(page.locator(".composer")).toBeVisible();
}

test("closed narrow Chats drawer is skipped by Tab and Shift+Tab (#6094)", async ({ page }) => {
  await openWork(page, { width: 360, height: 640 });
  const chats = page.locator(".menu-toggle");
  await expect(chats).toBeVisible();
  const work = page.locator(".work");
  await expect(work).not.toHaveClass(/drawer-open/);

  for (const key of ["Tab", "Shift+Tab"]) {
    await chats.focus();
    for (let step = 0; step < 24; step++) {
      await page.keyboard.press(key);
      await expect(page.locator(".sidebar :focus")).toHaveCount(0);
    }
  }

  await page.keyboard.press("ControlOrMeta+Comma");
  const settings = page.getByRole("navigation", { name: "Settings pages" });
  await expect(settings).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(settings).toBeHidden();

  await chats.click();
  const search = page.locator(".sidebar").getByRole("button", { name: "Search", exact: true });
  await expect(search).toBeVisible();
  await search.focus();
  await expect(search).toBeFocused();
});

test("closes_open_chats_drawer_and_returns_focus_on_escape (#6097)", async ({ page }) => {
  await openWork(page, { width: 360, height: 600 });
  const chats = page.locator(".menu-toggle");
  const work = page.locator(".work");
  await chats.focus();
  await page.keyboard.press("Enter");
  await expect(work).toHaveClass(/drawer-open/);
  const focusMoved = await page.locator(".sidebar:is(:focus, :focus-within)").count();

  await page.keyboard.press("Escape");
  await expect(work).not.toHaveClass(/drawer-open/);
  await expect(page.locator(".backdrop")).toBeHidden();
  await expect(chats).toBeFocused();
  expect(focusMoved).toBe(1);
});

test("keeps the focused Choose project control in view at 200% (#6103)", async ({ page }) => {
  await openWork(page, { width: 800, height: 600 });
  const choose = page.getByRole("button", { name: "Choose project", exact: true });
  await expect(choose).toBeVisible();
  for (let step = 0; step < 5; step++) await page.keyboard.press("ControlOrMeta+Equal");
  await expect(page.locator("#root")).toHaveCSS("zoom", "2");
  await choose.focus();
  await expect(choose).toBeFocused();
  const bounds = await choose.boundingBox();
  expect(bounds).not.toBeNull();

  const { x, y, width, height } = bounds!;
  expect(x).toBeGreaterThanOrEqual(0);
  expect(y).toBeGreaterThanOrEqual(0);
  expect(x + width).toBeLessThanOrEqual(800);
  expect(y + height).toBeLessThanOrEqual(600);
});

test("uses a visible Web terminal for a saved Bottom panel preference (#6402)", async ({ page }) => {
  await openWork(page, { width: 1200, height: 800, work: true, prefs: { terminalPlace: "panel" } });
  await page.getByRole("button", { name: "Account", exact: true }).click();
  await page.getByRole("menuitem", { name: /^Settings/ }).click();
  const location = page.getByLabel("Default terminal location");
  await expect(location).toBeVisible();
  const options = await location.locator("option").evaluateAll((entries) => entries.map((entry) => (entry as HTMLOptionElement).value));
  const selected = await location.inputValue();
  await page.keyboard.press("Escape");
  await expect(location).toBeHidden();

  await page.keyboard.press("ControlOrMeta+Backquote");
  await expect(page.locator("html")).toHaveAttribute("data-terminal-started", "true");
  await expect(page.getByRole("tab", { name: /Terminal/ })).toBeVisible();
  await expect(page.getByRole("application", { name: "Terminal" })).toBeVisible();
  expect(options).toEqual(["tabs"]);
  expect(selected).toBe("tabs");
});

test("the last chat tick stays visible after shrinking the window (#6566)", async ({ page }) => {
  const count = 400;
  await openWork(page, {
    width: 1200, height: 800, work: true, messageCount: count, prefs: { summarizeThreads: false },
  });
  const rail = page.getByRole("navigation", { name: "Chat position" });
  await expect(rail.getByRole("button")).toHaveCount(count);
  const lastTick = rail.getByRole("button", { name: `Jump to user message ${count}` });
  const chat = page.locator(".turns");
  const lastMessage = chat.getByText(`Question ${count}`, { exact: true });
  await chat.evaluate((element) => { element.scrollTop = 0; });
  await expect(lastMessage).not.toBeInViewport();

  await rail.evaluate((element) => { element.scrollTop = element.scrollHeight; });
  await expect(lastTick).toBeInViewport({ ratio: 1 });
  await lastTick.click();
  await expect(lastMessage).toBeInViewport({ ratio: 1 });
  await expect(lastTick).toHaveAttribute("aria-current", "true");
  await expect.poll(() => chat.evaluate((element) =>
    element.scrollHeight - element.scrollTop - element.clientHeight)).toBeLessThanOrEqual(2);
  const chatTop = await chat.evaluate((element) => element.scrollTop);
  const railHeight = await rail.evaluate((element) => element.clientHeight);

  await page.setViewportSize({ width: 1200, height: 520 });
  await expect.poll(() => rail.evaluate((element) => element.clientHeight)).toBeLessThan(railHeight);
  await expect(lastTick).toBeInViewport({ ratio: 1 });
  await expect(lastTick).toHaveAttribute("aria-current", "true");
  expect(await chat.evaluate((element) => element.scrollTop)).toBe(chatTop);
  expect(await page.locator(".work").evaluate((element) => element.scrollTop)).toBe(0);
});

test("the advisor line leaves room for the sidebar Status button (#5217)", async ({ page }) => {
  await openWork(page, { width: 1280, height: 800, work: true, airgapped: true });
  const footer = page.locator(".sidebar-foot");
  await expect(footer.locator(".airgap-mark")).toHaveText("Air-gapped");
  await expect(footer.getByRole("status")).toHaveText("Advisor: off (no advisor node)");
  const button = footer.getByRole("button", { name: "Status" });
  await expect(button).toBeVisible();

  const bounds = await button.evaluate((element) => {
    const buttonBox = element.getBoundingClientRect();
    const footerBox = element.closest(".sidebar-foot")!.getBoundingClientRect();
    return { buttonRight: buttonBox.right, footerRight: footerBox.right };
  });
  test.fail(true, "bug #5217: the advisor label pushes the Status button past the footer edge");
  expect(bounds.buttonRight).toBeLessThanOrEqual(bounds.footerRight);
});
