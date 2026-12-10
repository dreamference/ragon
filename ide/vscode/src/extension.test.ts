import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { socketExists } from "../test/support/socket-exists";
import { defaultSocketPath } from "./ipc";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, expect, test } from "vitest";
import { FakeWebview, registered, reset, Uri, workspace } from "../test/mocks/vscode";
import { activate, deactivate, OPEN_TAB_COMMAND, TAB_VIEW_TYPE, VIEW_ID } from "./extension";
import { STRINGS } from "./strings";
import { contentSecurityPolicy } from "./webview";

const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const subscriptions: unknown[] = [];
const context = { extensionUri: new Uri("/ext"), subscriptions } as never;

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
  activate(context);
  expect(registered.views.map((v) => v.id)).toEqual([VIEW_ID]);
  expect([...registered.commands.keys()]).toEqual([OPEN_TAB_COMMAND]);
  expect(subscriptions).toHaveLength(2);
  expect(() => deactivate()).not.toThrow();
});

test("the side-bar view and the editor tab get the same page, with scripts only from media/", () => {
  activate(context);
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  registered.commands.get(OPEN_TAB_COMMAND)!();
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
  activate(context);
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

test("with a workspace folder open the context socket starts and is disposed with the context (I6)", async () => {
  const home = mkdtempSync(join(tmpdir(), "ragon-ext-"));
  const saved = process.env.CODEX_HOME;
  process.env.CODEX_HOME = home;
  try {
    workspace.workspaceFolders = [{ uri: { fsPath: "/w" } }];
    const before = subscriptions.length;
    activate(context);
    const added = subscriptions.slice(before);
    expect(added.length).toBeGreaterThan(0);
    const sock = defaultSocketPath(); // $CODEX_HOME/ipc/ipc.sock, or the named pipe on Windows
    for (let i = 0; i < 50 && !socketExists(sock); i++) await new Promise((r) => setTimeout(r, 20));
    expect(socketExists(sock)).toBe(true);
    for (const d of added) (d as { dispose(): void }).dispose(); // includes the socket's disposable
    await new Promise((r) => setTimeout(r, 50));
    expect(socketExists(sock)).toBe(false);
  } finally {
    if (saved === undefined) delete process.env.CODEX_HOME;
    else process.env.CODEX_HOME = saved;
    rmSync(home, { recursive: true, force: true });
  }
});
