import { readFileSync } from "node:fs";
import { beforeEach, expect, test } from "vitest";
import { FakeWebview, registered, reset, Uri } from "../test/mocks/vscode";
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

test("in a dev container without ragon, activation offers the install command and copies it on request", async () => {
  const { env, messages, answerWith } = await import("../test/mocks/vscode");
  env.remoteName = "dev-container";
  const saved = process.env.PATH;
  const savedHome = process.env.HOME;
  process.env.PATH = "/nonexistent-dir";
  process.env.HOME = "/nonexistent-home";
  try {
    answerWith(STRINGS.copyInstallCommand);
    activate(context);
    await new Promise((r) => setTimeout(r, 0));
  } finally {
    if (saved === undefined) delete process.env.PATH; else process.env.PATH = saved;
    if (savedHome === undefined) delete process.env.HOME; else process.env.HOME = savedHome;
  }
  expect(messages).toEqual([{ message: STRINGS.containerNoRagon, items: [STRINGS.copyInstallCommand] }]);
  expect(env.clipboard.text).toContain("install.sh");
  expect(registered.views).toHaveLength(1);
});

test("a local window without ragon shows no container offer", () => {
  return import("../test/mocks/vscode").then(({ messages }) => {
    activate(context);
    expect(messages).toEqual([]);
  });
});

function resolveView(): { disposed: () => void } {
  const handlers: (() => void)[] = [];
  const view = { webview: new FakeWebview(), onDidDispose: (h: () => void) => void handlers.push(h) };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  return { disposed: () => handlers.forEach((h) => h()) };
}

test("a container with ragon starts the app-server with the binary the lookup found, and stops it with the view", async () => {
  const { mkdtempSync, writeFileSync, chmodSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const { env } = await import("../test/mocks/vscode");
  const dir = mkdtempSync(join(tmpdir(), "ragon-ext-"));
  const binary = join(dir, "ragon");
  writeFileSync(binary, "#!/bin/sh\n");
  chmodSync(binary, 0o755);
  env.remoteName = "dev-container";
  const saved = process.env.PATH;
  process.env.PATH = dir;
  const started: { ragon: string; args: string[]; killed: boolean }[] = [];
  try {
    activate(context, (ragon, args) => {
      const entry = { ragon, args, killed: false };
      started.push(entry);
      return { kill: () => void (entry.killed = true) };
    });
  } finally {
    if (saved === undefined) delete process.env.PATH; else process.env.PATH = saved;
    rmSync(dir, { recursive: true, force: true });
  }
  expect(started).toEqual([]);
  const view = resolveView();
  expect(started).toEqual([{ ragon: binary, args: ["app-server"], killed: false }]);
  view.disposed();
  expect(started[0].killed).toBe(true);
});

test("without a successful lookup nothing is started, in a container or locally", () => {
  return import("../test/mocks/vscode").then(({ env, messages }) => {
    for (const remote of ["dev-container", undefined]) {
      env.remoteName = remote;
      messages.length = 0;
      reset();
      const saved = process.env.PATH;
      process.env.PATH = "/nonexistent-dir";
      let spawned = 0;
      try {
        activate(context, () => ({ kill: () => void spawned++ }));
      } finally {
        if (saved === undefined) delete process.env.PATH; else process.env.PATH = saved;
      }
      resolveView();
      expect(spawned).toBe(0);
    }
  });
});
