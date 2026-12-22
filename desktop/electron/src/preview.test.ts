import { afterEach, describe, expect, it, vi } from "vitest";

// The preview session's request rules, as Electron would call them: one handler for every request.
const proxies = vi.hoisted(() => ({ set: [] as Array<{ mode: string; pacScript?: string }>, closed: 0 }));
const rules = vi.hoisted(() => ({ beforeRequest: null as null | ((details: { url: string; webContentsId?: number; resourceType?: string; frame?: { origin: string } | null }, callback: (answer: { cancel: boolean }) => void) => void) }));

// The page's debugger, as Electron would drive it: what it was sent, whether it answers, whether it is attached.
const cdp = vi.hoisted(() => ({
  attached: false,
  silent: false,
  sent: [] as Array<{ method: string; params: Record<string, unknown>; sessionId?: string }>,
  waiting: [] as Array<() => void>,
  hold: null as null | string,
  on: {} as Record<string, (...args: unknown[]) => void>,
}));
const page = vi.hoisted(() => ({ url: "", preferences: {} as Record<string, unknown>, events: {} as Record<string, (...args: unknown[]) => void>, log: [] as string[], ask: null as null | (() => unknown), cleared: 0, back: false }));

vi.mock("electron", () => {
  const ses = {
    setPermissionRequestHandler: () => {},
    setPermissionCheckHandler: () => {},
    setSpellCheckerEnabled: () => {},
    setProxy: async (config: { mode: string; pacScript?: string }) => { proxies.set.push(config); },
    closeAllConnections: async () => { proxies.closed += 1; },
    on: () => {},
    webRequest: {
      onBeforeRequest: (_filter: unknown, handler: typeof rules.beforeRequest) => { rules.beforeRequest = handler; },
      onHeadersReceived: () => {},
    },
  };
  class WebContentsView {
    constructor(options: { webPreferences: Record<string, unknown> }) { page.preferences = options.webPreferences; }
    webContents = {
      id: 7,
      reloads: 0,
      policies: [] as string[],
      setWebRTCIPHandlingPolicy(policy: string) { this.policies.push(policy); },
      on: (name: string, handler: (...args: unknown[]) => void) => { const before = page.events[name]; page.events[name] = (...args) => { before?.(...args); handler(...args); }; },
      ipc: { on: (_channel: string, handler: (event: { returnValue: unknown }) => void) => { page.ask = () => { const event = { returnValue: undefined as unknown }; handler(event); return event.returnValue; }; } },
      debugger: {
        isAttached: () => cdp.attached,
        attach: () => { cdp.attached = true; },
        detach: () => { cdp.attached = false; cdp.on.detach?.({}, "released"); },
        on: (name: string, handler: (...args: unknown[]) => void) => { cdp.on[name] = handler; },
        sendCommand: (method: string, params: Record<string, unknown>, sessionId?: string) => {
          cdp.sent.push({ method, params, sessionId });
          page.log.push(`${method}${sessionId ? `@${sessionId}` : ""}`);
          if (cdp.silent) return new Promise(() => {});
          if (cdp.hold === method) return new Promise<void>((resolve) => { cdp.waiting.push(resolve); });
          return Promise.resolve({});
        },
      },
      setWindowOpenHandler: () => {},
      isDestroyed: () => false,
      isCrashed: () => false,
      crashes: 0,
      forcefullyCrashRenderer() { this.crashes += 1; },
      loadURL: async (url: string) => { page.log.push(`load ${url}`); page.url = url; },
      reload() { this.reloads += 1; page.log.push("reload"); },
      getURL: () => page.url,
      getTitle: () => "",
      isLoading: () => false,
      navigationHistory: { canGoBack: () => page.back, canGoForward: () => false, clear: () => { page.cleared += 1; } },
    };
    setVisible() {}
    setBounds() {}
  }
  return { BrowserWindow: class {}, WebContentsView, session: { fromPartition: () => ses } };
});

import { AIR_GAP_PAC, AIR_GAP_PROXY, Previews } from "./preview";

afterEach(() => {
  Object.assign(cdp, { attached: false, silent: false, sent: [], waiting: [], hold: null, on: {} });
  Object.assign(page, { url: "", events: {}, log: [], ask: null, cleared: 0, back: false });
  vi.useRealTimers();
});

/** A preview tab on its page, and what a test looks at: its view, what it told the window, and a level to change. */
async function opened(level: { on: boolean }, url = "http://localhost:5173/") {
  const events: Array<{ kind: string; reason?: string; url?: string; canGoBack?: boolean }> = [];
  let view: { webContents: { reloads: number; crashes: number } } | null = null;
  const previews = new Previews((_window, event) => events.push(event), () => ({ sites: { "example.com": "allow" }, devTools: false }), async () => level.on);
  const window = { contentView: { addChildView: (added: typeof view) => { view = added; }, removeChildView: () => {} }, on: () => {}, isDestroyed: () => false };
  const opening = previews.open(window as never, "tab", url, "thread-1");
  return { previews, events, opening, contents: () => view!.webContents };
}
const scripts = () => cdp.sent.filter((command) => command.method === "Page.addScriptToEvaluateOnNewDocument");

const asked = (url: string) => new Promise<boolean>((resolve) => rules.beforeRequest!({ url, webContentsId: 7 }, ({ cancel }) => resolve(cancel)));

describe("a preview at /airgapped", () => {
  it("refuses a page's own fetches, sockets and images once the thread turns on, not only its next navigation", async () => {
    let on = false;
    const previews = new Previews(() => {}, () => ({ sites: { "example.com": "allow" }, devTools: false }), async () => on);
    let view: { webContents: { reloads: number } } | null = null;
    const window = { contentView: { addChildView: (added: typeof view) => { view = added; } }, on: () => {}, isDestroyed: () => false };
    await previews.open(window as never, "tab", "http://localhost:5173/", "thread-1");
    expect(await asked("https://example.com/api")).toBe(false);
    on = true;
    await previews.recheck();
    // What the page already had open closes: it loads again, at on.
    expect(view!.webContents.reloads).toBe(1);
    expect(await asked("https://example.com/api")).toBe(true);
    expect(await asked("wss://example.com/socket")).toBe(true);
    expect(await asked("http://localhost:5173/app.js")).toBe(false);
  });
});

describe("a preview and WebRTC", () => {
  it("keeps a page's peer connections off UDP, which no request rule sees", async () => {
    const previews = new Previews(() => {}, () => ({ sites: {}, devTools: false }), async () => true);
    let view: { webContents: { policies: string[] } } | null = null;
    const window = { contentView: { addChildView: (added: typeof view) => { view = added; } }, on: () => {}, isDestroyed: () => false };
    await previews.open(window as never, "rtc", "http://localhost:5173/", "thread-1");
    expect(view!.webContents.policies).toEqual(["disable_non_proxied_udp"]);
  });
});

describe("WebRTC in a preview page at /airgapped", () => {
  it("is taken from every document before the page loads at on", async () => {
    const { opening } = await opened({ on: true });
    await opening;
    // A renderer first (the script lives in it), then the script, then the page.
    expect(page.log[0]).toBe("load about:blank");
    expect(page.log.at(-1)).toBe("load http://localhost:5173/");
    expect(page.log.indexOf("Page.addScriptToEvaluateOnNewDocument")).toBeGreaterThan(0);
    const [script] = scripts();
    expect(script.params.runImmediately).toBe(true);
    const context = { RTCPeerConnection: 1, webkitRTCPeerConnection: 1, fetch: 1 };
    new Function("globalThis", String(script.params.source))(context);
    expect(context).toEqual({ fetch: 1 });
    // The preload's question, for the frames that script comes too late for.
    expect(page.ask!()).toBe(true);
    expect(cdp.sent.some((command) => command.method === "Page.enable")).toBe(true);
  });

  it("is taken by the preload too, in every frame, with the page's sandbox kept", async () => {
    // A sandboxed srcdoc frame is not held at its start: without the preload it leaks in some runs.
    const { opening } = await opened({ on: true });
    await opening;
    expect(page.preferences).toMatchObject({ nodeIntegrationInSubFrames: true, nodeIntegration: false, sandbox: true, contextIsolation: true });
    expect(String(page.preferences.preload)).toMatch(/preview-preload\.cjs$/);
  });

  it("is held back from a frame in another process until the frame has the script", async () => {
    const { opening } = await opened({ on: true });
    await opening;
    expect(cdp.sent.find((command) => command.method === "Target.setAutoAttach")!.params).toMatchObject({ autoAttach: true, waitForDebuggerOnStart: true, flatten: true });
    cdp.hold = "Page.addScriptToEvaluateOnNewDocument";
    cdp.on.message({}, "Target.attachedToTarget", { sessionId: "frame-1" });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(page.log).toContain("Page.addScriptToEvaluateOnNewDocument@frame-1");
    expect(page.log).not.toContain("Runtime.runIfWaitingForDebugger@frame-1");
    cdp.waiting.forEach((answer) => answer());
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(page.log.at(-1)).toBe("Runtime.runIfWaitingForDebugger@frame-1");
  });

  it("stays at off, and goes when the level turns on with the page open, before the page loads again", async () => {
    const level = { on: false };
    const { previews, opening, contents } = await opened(level);
    await opening;
    expect(cdp.sent).toEqual([]);
    expect(page.ask!()).toBe(false);
    expect(page.log).toEqual(["load http://localhost:5173/"]);
    level.on = true;
    await previews.recheck();
    expect(scripts()).toHaveLength(1);
    expect(page.log.at(-1)).toBe("reload");
    expect(page.ask!()).toBe(true);
    // The page may not refuse to be left.
    const leave = { preventDefault: vi.fn() };
    page.events["will-prevent-unload"](leave);
    expect(leave.preventDefault).toHaveBeenCalledOnce();
    level.on = false;
    await previews.recheck();
    expect(cdp.attached).toBe(false);
    expect(page.ask!()).toBe(false);
    page.events["will-prevent-unload"](leave);
    expect(leave.preventDefault).toHaveBeenCalledOnce();
    expect(contents().reloads).toBe(1);
  });

  it("goes when a navigation finds the level at on, also when that address is refused", async () => {
    const level = { on: false };
    const { previews, opening, contents } = await opened(level);
    await opening;
    level.on = true;
    await previews.navigate("tab", "https://example.com/", "thread-1");
    expect(scripts()).toHaveLength(1);
    expect(page.log).not.toContain("load https://example.com/");
    expect(contents().reloads).toBe(1);
  });

  it("goes at a project's own level, asked for the chat and its folder, on opening and on each navigation", async () => {
    const chats: unknown[] = [];
    const previews = new Previews(() => {}, () => ({ sites: {}, devTools: false }), async (thread, cwd) => { chats.push([thread, cwd]); return cwd === "/sealed"; });
    const window = { contentView: { addChildView: () => {}, removeChildView: () => {} }, on: () => {}, isDestroyed: () => false };
    await previews.open(window as never, "tab", "http://localhost:5173/", "thread-1", "/open");
    expect(scripts()).toHaveLength(0);
    await previews.navigate("tab", "http://localhost:5173/", "thread-2", "/sealed");
    expect(scripts()).toHaveLength(1);
    expect(chats[0]).toEqual(["thread-1", "/open"]);
    expect(chats.at(-1)).toEqual(["thread-2", "/sealed"]);
  });

  it("keeps the page from loading when it cannot be taken away", async () => {
    vi.useFakeTimers();
    cdp.silent = true;
    const { previews, events, opening, contents } = await opened({ on: true });
    await vi.advanceTimersByTimeAsync(12_000);
    await opening;
    expect(page.log).not.toContain("load http://localhost:5173/");
    expect(await asked("http://localhost:5173/")).toBe(true);
    expect(events.some((event) => event.kind === "blocked" && /WebRTC/.test(event.reason ?? ""))).toBe(true);
    expect(cdp.attached).toBe(false);
    // The next try works again.
    cdp.silent = false;
    await previews.navigate("tab", "http://localhost:5173/", "thread-1");
    expect(page.log.at(-1)).toBe("load http://localhost:5173/");
    expect(await asked("http://localhost:5173/")).toBe(false);
    expect(contents().crashes).toBeGreaterThan(0);
  });

  it("is taken again, and the page loaded again, when the debugger is detached by something else", async () => {
    const { opening, contents } = await opened({ on: true });
    await opening;
    cdp.attached = false;
    cdp.on.detach({}, "target closed");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(scripts()).toHaveLength(2);
    expect(contents().reloads).toBe(1);
  });

  it("leaves no empty page in the tab's history", async () => {
    page.back = true;
    const { events, opening } = await opened({ on: true });
    await opening;
    page.events["did-start-loading"]();
    expect(events.at(-1)!.canGoBack).toBe(false);
    page.events["did-navigate"]({}, "http://localhost:5173/");
    expect(page.cleared).toBe(1);
    page.events["did-stop-loading"]();
    expect(events.at(-1)!.canGoBack).toBe(true);
    page.events["did-navigate"]({}, "http://localhost:5173/next");
    expect(page.cleared).toBe(1);
  });
});

describe("an internet page and this machine", () => {
  it("refuses a page's own requests from the internet to this machine or the LAN, not the tab's navigations", async () => {
    const previews = new Previews(() => {}, () => ({ sites: { "example.com": "allow" }, devTools: false }), async () => false);
    const window = { contentView: { addChildView: () => {} }, on: () => {}, isDestroyed: () => false };
    await previews.open(window as never, "lna", "http://localhost:5173/", null);
    const from = (url: string, resourceType: string, origin: string | null) =>
      new Promise<boolean>((resolve) => rules.beforeRequest!({ url, webContentsId: 7, resourceType, frame: origin === null ? null : { origin } }, ({ cancel }) => resolve(cancel)));
    expect(await from("http://127.0.0.1:8000/v1/models", "xhr", "https://example.com")).toBe(true);
    expect(await from("ws://localhost:18000/", "webSocket", "https://example.com")).toBe(true);
    expect(await from("http://192.168.1.1/admin", "subFrame", "https://example.com")).toBe(true);
    // An opaque frame (sandboxed, data:) counts as the tab's page, here this machine's.
    expect(await from("http://127.0.0.1:8000/v1/models", "xhr", "null")).toBe(false);
    expect(await from("http://127.0.0.1:8000/v1/models", "xhr", "http://localhost:5173")).toBe(false);
    expect(await from("http://127.0.0.1:8000/v1/models", "script", null)).toBe(false);
    // The tab itself may still go there: a navigation the user sees.
    expect(await from("http://localhost:5173/", "mainFrame", "https://example.com")).toBe(false);
    expect(await from("https://example.com/api", "xhr", "https://example.com")).toBe(false);
  });
});

describe("a preview's proxy at /airgapped", () => {
  it("is dead for everything but this machine while any tab is at on, and the system's again when none is", async () => {
    proxies.set.length = 0;
    proxies.closed = 0;
    let on = true;
    const previews = new Previews(() => {}, () => ({ sites: {}, devTools: false }), async () => on);
    const window = { contentView: { addChildView: () => {} }, on: () => {}, isDestroyed: () => false };
    await previews.open(window as never, "proxy", "http://localhost:5173/", "thread-1");
    expect(proxies.set.map((config) => config.mode)).toEqual(["pac_script"]);
    expect(proxies.closed).toBe(1);
    on = false;
    await previews.recheck();
    expect(proxies.set.map((config) => config.mode)).toEqual(["pac_script", "system"]);
    expect(proxies.closed).toBe(1);
  });

  it("has a script that lets loopback through and fails everything else", () => {
    const find = new Function("shExpMatch", "isInNet", `${AIR_GAP_PAC}; return FindProxyForURL;`)(() => false, () => false) as (url: string, host: string) => string;
    expect(find("http://localhost:5173/", "localhost")).toBe("DIRECT");
    expect(find("http://127.0.0.1:5173/", "127.0.0.1")).toBe("DIRECT");
    expect(() => find("https://example.com/", "example.com")).toThrow();
    expect(AIR_GAP_PROXY.pacScript.startsWith("data:application/x-ns-proxy-autoconfig,")).toBe(true);
  });
});
