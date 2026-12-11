import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { RpcClient } from "../../../desktop/ui/src/rpc";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { FakeWebview, FakeWebviewView, env, messages, answerWith, registered, reset, Uri } from "../test/mocks/vscode";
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
  activate(context, isolated());
  expect(registered.views.map((v) => v.id)).toEqual([VIEW_ID]);
  expect([...registered.commands.keys()]).toEqual([OPEN_TAB_COMMAND]);
  expect(subscriptions).toHaveLength(2);
  expect(() => deactivate()).not.toThrow();
});

test("the side-bar view and the editor tab get the same page, with scripts only from media/", () => {
  activate(context, isolated());
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  registered.commands.get(OPEN_TAB_COMMAND)!();
  expect(registered.panels).toHaveLength(1);
  expect(registered.panels[0].viewType).toBe(TAB_VIEW_TYPE);
  expect(registered.panels[0].webview.html).toBe(view.webview.html);
  expect(view.webview.html).toContain('<script src="vscode-resource:/ext/media/main.js">');
  expect(view.webview.html).toContain('<script src="vscode-resource:/ext/media/preload.js"></script><script');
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
  activate(context, isolated());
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

function isolated() {
  return { platform: "linux" as const, findRagon: vi.fn(() => null), env: { PATH: "", HOME: "" }, executableSetting: () => undefined,
    dirExists: () => false, spawnServer: vi.fn(() => { throw new Error("unexpected child"); }) };
}

afterEach(() => deactivate());

function openSurface(tab: boolean) {
  if (tab) {
    registered.commands.get(OPEN_TAB_COMMAND)!();
    return registered.panels[0];
  }
  const view = new FakeWebviewView();
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  return view;
}

test.each(["dev-container", undefined])("missing executable prevents dispatch on both surfaces (%s)", async remote => {
  env.remoteName = remote;
  const options = isolated();
  answerWith(STRINGS.copyInstallCommand);
  activate(context, options);
  for (const tab of [false, true]) {
    const view = openSurface(tab);
    view.webview.receive({ ragonRequest: 1, message: { type: "work/start" } });
    if (remote) expect(view.webview.listenerCount).toBe(0);
    else await vi.waitFor(() => expect(view.webview.posted).toContainEqual(expect.objectContaining({ ragonReply: 1, error: expect.any(String) })));
    view.dispose();
  }
  expect(options.spawnServer).toHaveBeenCalledTimes(0);
  expect(messages).toHaveLength(remote ? 1 : 0);
  await vi.waitFor(() => expect(env.clipboard.text.includes("install.sh")).toBe(Boolean(remote)));
});

test.each([false, true])("container request and applied diff cross the session transport (tab=%s)", async tab => {
  const fs = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dir = fs.mkdtempSync(join(tmpdir(), "container-session-"));
  const file = join(dir, "note.txt");
  const patch = "@@ -1 +1 @@\n-before\n+after\n";
  try {
    fs.writeFileSync(file, "before\n", { flag: "wx" });
    const decoy = join(dir, "decoy");
    fs.mkdirSync(join(decoy, "ragon"), { recursive: true });
    const binary = join(dir, "ragon");
    fs.writeFileSync(binary, [
      `#!${process.execPath}`,
      'const fs = require("node:fs");',
      'let ready = false;',
      'const send = frame => console.log(JSON.stringify(frame));',
      'require("node:readline").createInterface({input: process.stdin}).on("line", line => {',
      '  const f = JSON.parse(line);',
      '  if (f.method === "initialize") { send({id:f.id,result:{userAgent:"fixture"}}); return; }',
      '  if (f.method === "initialized") { ready = true; return; }',
      '  if (!ready) return;',
      '  if (f.method === "thread/start") { send({id:f.id,result:{thread:{id:"fixture-thread"}}}); return; }',
      '  if (f.method !== "turn/start" || f.params.threadId !== "fixture-thread" || f.params.input[0].text !== "update note") return;',
      '  if (fs.readFileSync("note.txt","utf8") !== "before\\n") process.exit(1);',
      '  fs.writeFileSync("note.txt", "after\\n");',
      '  send({id:f.id,result:{turn:{id:"t"}}});',
      `  send({method:"item/completed",params:{item:{type:"fileChange",changes:[{path:"note.txt",kind:{type:"update"},diff:${JSON.stringify(patch)}}]}}});`,
      '});',
    ].join("\n"), { flag: "wx", mode: 0o700 });
    env.remoteName = "dev-container";
    const { appServer, findRagon } = await import("./node");
    const spawnServer = vi.fn(appServer);
    activate(context, { env: { PATH: [decoy, dir].join(":"), HOME: dir }, platform: "linux", findRagon, spawnServer, restart: null,
      executableSetting: () => undefined, workspaceFolder: () => dir, airgappedOn: async () => false });
    const surface = openSurface(tab);
    const webview = surface.webview;
    const listeners: Array<(event: { data: unknown }) => void> = [];
    const window = {
      addEventListener(_type: string, handler: typeof listeners[number]) { listeners.push(handler); },
      electronBridge: undefined as unknown as { sendMessageFromView(message: unknown): Promise<void> },
    };
    runInNewContext(readFileSync(new URL("../media/preload.js", import.meta.url), "utf8"), {
      window, acquireVsCodeApi: () => ({ postMessage: (frame: unknown) => webview.receive(frame) }),
    });
    const bridge = window.electronBridge;
    const rpc = new RpcClient({ send: message => bridge.sendMessageFromView({ type: "work/send", message }) });
    const completed = vi.fn();
    rpc.onNotification = completed;
    const post = webview.postMessage.bind(webview);
    webview.postMessage = async (frame: unknown) => {
      for (const listener of listeners) listener({ data: frame });
      const event = frame as { channel?: string; payload?: unknown };
      if (event.channel === "work://message") rpc.receive(event.payload);
      return post(frame);
    };
    await bridge.sendMessageFromView({ type: "work/start" });
    expect(spawnServer.mock.calls[0][0].path).toBe(binary);
    await rpc.request("initialize", { clientInfo: { name: "ragon_vscode", version: "1", title: null }, capabilities: null });
    await rpc.initialized();
    const { thread } = await rpc.request("thread/start", {});
    await rpc.request("turn/start", { threadId: thread.id, input: [{ type: "text", text: "update note", text_elements: [] }] });
    await vi.waitFor(() => expect(completed).toHaveBeenCalledWith({ method: "item/completed", params: {
      item: { type: "fileChange", changes: [{ path: "note.txt", kind: { type: "update" }, diff: patch }] },
    } }));
    expect(fs.readFileSync(file, "utf8")).toBe("after\n");
    surface.dispose();
  } finally {
    deactivate();
    fs.rmSync(dir, {recursive:true, force:true});
  }
});

test("a fragmented oversized line refuses the stream without delivering its tail", async () => {
  const { PassThrough } = await import("node:stream");
  const { MAX_FRAME_BYTES, readLines } = await import("../../../desktop/shared/server");
  const stream = new PassThrough();
  const deliver = vi.fn();
  const refuse = vi.fn();
  readLines(stream, deliver, refuse);
  stream.write(Buffer.alloc(MAX_FRAME_BYTES, 97));
  stream.end(Buffer.from("b\n{}\n"));
  expect(refuse).toHaveBeenCalledOnce();
  expect(deliver).not.toHaveBeenCalled();
});

test("oversized panel frames are refused before dispatch", async () => {
  const options = isolated();
  activate(context, options);
  const view = openSurface(false);
  view.webview.receive({ ragonRequest: 1, message: { type: "work/start", extra: "x".repeat(1024 * 1024) } });
  await vi.waitFor(() => expect(view.webview.posted).toContainEqual({ ragonReply: 1, error: "panel request exceeds size limit" }));
  expect(options.spawnServer).not.toHaveBeenCalled();
});

test("overflowing pending approvals refuses the extra frame", async () => {
  const { PolicyFilter } = await import("./policy");
  const policy = new PolicyFilter();
  const request = (id: number) => JSON.stringify({ method: "item/fileChange/requestApproval", id });
  for (let id = 0; id < 256; id++) expect(policy.fromServer(request(id))).toHaveProperty("deliver");
  expect(policy.fromServer(request(256))).toHaveProperty("protocolError");
  expect(policy.pendingRequests()).toHaveLength(256);
});
