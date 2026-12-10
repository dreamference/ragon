import { readFileSync } from "node:fs";
import { beforeEach, expect, test } from "vitest";
import { FakeWebview, registered, reset, shown, Uri } from "../test/mocks/vscode";
import { activate, deactivate, OPEN_TAB_COMMAND, TAB_VIEW_TYPE, VIEW_ID } from "./extension";
import type { SessionHost } from "./session";
import { STRINGS } from "./strings";
import { contentSecurityPolicy } from "./webview";

const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const subscriptions: unknown[] = [];
const context = { extensionUri: new Uri("/ext"), subscriptions } as never;

const host = (version: string | null | Error): SessionHost => ({
  readVersion: async () => {
    if (version instanceof Error) throw version;
    return version;
  },
  showWarning: (m) => void shown.warnings.push(m),
  showError: (m) => void shown.errors.push(m),
  range: { own: "0.9.10", oldest: "0.9.10", firstBreaking: null },
});
const good = () => host("ragon 0.9.10");

beforeEach(() => {
  reset();
  subscriptions.length = 0;
});

test("the manifest names the extension and its floor", () => {
  expect(manifest.name).toBe("ragon");
  expect(manifest.publisher).toBe("dreamference");
  expect(manifest.displayName).toBe("Ragon");
  expect(manifest.engines.vscode).toBe("^1.96.0");
  expect(manifest.extensionKind).toEqual(["workspace"]);
  expect(Object.keys(manifest.dependencies ?? {})).toEqual([]);
});

test("the manifest declares the view and the command that activation registers", () => {
  const views = Object.values(manifest.contributes.views).flat() as { id: string; type: string }[];
  expect(views).toEqual([expect.objectContaining({ id: VIEW_ID, type: "webview" })]);
  expect(manifest.contributes.commands.map((c: { command: string }) => c.command)).toEqual([OPEN_TAB_COMMAND]);
});

test("activation registers the panel view and the editor-tab command", () => {
  activate(context, good());
  expect(registered.views.map((v) => v.id)).toEqual([VIEW_ID]);
  expect([...registered.commands.keys()]).toEqual([OPEN_TAB_COMMAND]);
  expect(subscriptions).toHaveLength(2);
  expect(() => deactivate()).not.toThrow();
});

test("the side-bar view and the editor tab get the same page, with scripts only from media/", async () => {
  activate(context, good());
  const view = { webview: new FakeWebview() };
  await (registered.views[0].provider as { resolveWebviewView(v: unknown): Promise<void> }).resolveWebviewView(view);
  await registered.commands.get(OPEN_TAB_COMMAND)!();
  expect(registered.panels).toHaveLength(1);
  expect(registered.panels[0].viewType).toBe(TAB_VIEW_TYPE);
  expect(registered.panels[0].webview.html).toBe(view.webview.html);
  expect(view.webview.html).toContain('<script src="vscode-resource:/ext/media/main.js">');
  expect(view.webview.options).toEqual({ enableScripts: true, localResourceRoots: [expect.objectContaining({ path: "/ext/media" })] });
});

test("the CSP is default-src 'none' with no connect-src and only the resource scheme for assets", () => {
  const csp = contentSecurityPolicy("vscode-resource:");
  expect(csp).toContain("default-src 'none'");
  expect(csp).not.toContain("connect-src");
  for (const directive of ["script-src", "style-src", "font-src", "img-src"]) {
    expect(csp).toContain(`${directive} vscode-resource:`);
  }
  expect(csp).not.toMatch(/unsafe|https?:|\*/);
});

test("the bundle is empty and the page has no inline script or handler", () => {
  activate(context, good());
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  expect(view.webview.html).not.toMatch(/<script>|\son\w+=/);
  for (const file of ["main.js", "main.css"]) {
    const text = readFileSync(new URL(`../media/${file}`, import.meta.url), "utf8");
    expect(text.replace(/\/\*[\s\S]*?\*\//g, "").trim()).toBe("");
  }
});

test("the manifest's titles are the strings module's", () => {
  expect(manifest.contributes.viewsContainers.activitybar[0].title).toBe(STRINGS.viewContainerTitle);
  expect(Object.values(manifest.contributes.views).flat()[0]).toMatchObject({ name: STRINGS.panelTitle });
  expect(manifest.contributes.commands[0].title).toBe(STRINGS.openInTabTitle);
  expect(manifest.displayName).toBe(STRINGS.panelTitle);
});

async function open(h: SessionHost) {
  activate(context, h);
  const view = { webview: new FakeWebview() };
  await (registered.views[0].provider as { resolveWebviewView(v: unknown): Promise<void> }).resolveWebviewView(view);
  await registered.commands.get(OPEN_TAB_COMMAND)!();
  return view;
}

test("startup: a matching ragon loads the page and shows nothing", async () => {
  const view = await open(host("ragon 0.9.10"));
  expect(view.webview.html).not.toBe("");
  expect(registered.panels).toHaveLength(1);
  expect(shown).toEqual({ warnings: [], errors: [] });
});

test("startup: a different but compatible ragon warns once and the page still loads", async () => {
  const view = await open(host("ragon 0.9.10.1"));
  expect(view.webview.html).not.toBe("");
  expect(registered.panels).toHaveLength(1);
  expect(shown.warnings).toHaveLength(1);
  expect(shown.errors).toEqual([]);
});

test.each([
  ["a protocol-too-old ragon", "ragon 0.9.2"],
  ["a new major version", "ragon 1.0.0"],
  ["an unreadable version", "garbage"],
  ["no version", null],
  ["a failed `ragon --version`", new Error("ENOENT")],
])("startup refuses on %s: nothing loads, no panel, one error", async (_name, version) => {
  const view = await open(host(version));
  expect(view.webview.html).toBe("");
  expect(registered.panels).toHaveLength(0);
  expect(shown.errors).toHaveLength(1);
  expect(shown.warnings).toEqual([]);
});
