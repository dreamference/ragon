import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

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
const page = vi.hoisted(() => ({ url: "", preferences: {} as Record<string, unknown>, events: {} as Record<string, (...args: unknown[]) => void>, log: [] as string[], ask: null as null | (() => unknown), cleared: 0, back: false, never: false, ending: false, crashed: false, process: 4242 }));

const RENDERER = 4242;
/** A killed renderer is gone a moment later; a load before that ends the app. */
function rendererGone() {
  Object.assign(page, { ending: false, crashed: true });
  page.log.push("gone");
  page.events["render-process-gone"]?.({}, { reason: "killed" });
}
function alive() {
  if (page.ending) page.log.push("the app crashed");
  page.crashed = false;
}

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
      isCrashed: () => page.crashed,
      getOSProcessId: () => page.process,
      close() { page.log.push("close"); },
      loadURL: async (url: string) => { alive(); page.log.push(`load ${url}`); page.url = url; if (page.never) await new Promise(() => {}); },
      reload() { alive(); this.reloads += 1; page.log.push("reload"); },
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

import { AIR_GAP_PAC, AIR_GAP_PROXY, Previews, type PreviewSettings } from "./preview";

beforeEach(() => {
  vi.spyOn(process, "kill").mockImplementation((pid, signal) => {
    if (pid !== RENDERER || signal !== "SIGKILL" || page.ending || page.crashed) throw new Error("not the open page's renderer");
    page.ending = true;
    page.log.push("end");
    setTimeout(rendererGone, 0);
    return true;
  });
});

afterEach(() => {
  expect(page.log).not.toContain("the app crashed");
  vi.restoreAllMocks();
  Object.assign(cdp, { attached: false, silent: false, sent: [], waiting: [], hold: null, on: {} });
  Object.assign(page, { url: "", events: {}, log: [], ask: null, cleared: 0, back: false, never: false, ending: false, crashed: false, process: RENDERER });
  vi.useRealTimers();
});

/** A preview tab on its page, and what a test looks at: its view, what it told the window, and a level to change. */
async function opened(
  level: { on: boolean },
  url = "http://localhost:5173/",
  sites: PreviewSettings["sites"] = { "example.com": "allow" },
) {
  const events: Array<{ kind: string; reason?: string; url?: string; canGoBack?: boolean }> = [];
  let view: { webContents: { reloads: number } } | null = null;
  const previews = new Previews((_window, event) => events.push(event), () => ({ sites, devTools: false }), async () => level.on);
  const window = { contentView: { addChildView: (added: typeof view) => { view = added; }, removeChildView: () => {} }, on: () => {}, isDestroyed: () => false };
  const opening = previews.open(window as never, "tab", url, "thread-1");
  return { previews, events, opening, contents: () => view!.webContents };
}
const scripts = () => cdp.sent.filter((command) => command.method === "Page.addScriptToEvaluateOnNewDocument");

const asked = (url: string) => new Promise<boolean>((resolve) => rules.beforeRequest!({ url, webContentsId: 7 }, ({ cancel }) => resolve(cancel)));

describe("preview navigation approval", () => {
  it.fails.each(["once", "always"])("opens the requested address after approval (%s) (#5943)", async (approval) => {
    const sites: PreviewSettings["sites"] = {};
    const { previews, events, opening } = await opened({ on: false }, undefined, sites);
    await opening;
    const url = "https://example.com/docs?mode=reading";
    await previews.navigate("tab", url, "thread-1");
    expect(events.at(-1)).toMatchObject({ kind: "ask", site: "example.com" });
    expect(page.log).not.toContain(`load ${url}`);

    if (approval === "once") await previews.allowOnce("tab", "example.com");
    else {
      sites["example.com"] = "allow";
      await previews.reload("tab");
    }

    expect(page.log.at(-1)).toBe(`load ${url}`);
  });

  it.fails("opens the approved link from the current page (#5943)", async () => {
    const { previews, events, opening } = await opened({ on: false }, undefined, {});
    await opening;
    const url = "https://example.com/linked";
    const preventDefault = vi.fn();
    page.events["will-navigate"]?.({ url, preventDefault });
    expect(preventDefault).toHaveBeenCalledOnce();
    expect(events.at(-1)).toMatchObject({ kind: "ask", site: "example.com" });

    await previews.allowOnce("tab", "example.com");

    expect(page.log.at(-1)).toBe(`load ${url}`);
  });
});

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
    // The open page is ended, with a connection it may have made, once the next one cannot make any.
    expect(page.log.slice(-3)).toEqual(["end", "gone", "reload"]);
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
    expect(page.log.slice(-3)).toEqual(["end", "gone", "reload"]);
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

  /** A tab whose level answers come when a test gives them, in any order. */
  async function answered() {
    const answers: Array<(on: boolean) => void> = [];
    const previews = new Previews(() => {}, () => ({ sites: { "example.com": "allow" }, devTools: false }), () => new Promise((resolve) => { answers.push(resolve); }));
    const window = { contentView: { addChildView: () => {}, removeChildView: () => {} }, on: () => {}, isDestroyed: () => false };
    const settle = async () => { for (let turn = 0; turn < 5; turn += 1) await new Promise((resolve) => setTimeout(resolve, 0)); };
    /** Answers every question asked so far, the newest first, and the ones asked after them. */
    const answer = async (level: (question: number) => boolean) => {
      for (let done = 0; done < answers.length;) {
        const from = done;
        done = answers.length;
        for (let question = done - 1; question >= from; question -= 1) answers[question](level(question));
        await settle();
      }
    };
    const opening = previews.open(window as never, "tab", "http://localhost:5173/", "thread-1");
    await settle();
    answers[0](false);
    await opening;
    return { previews, answers, answer, settle };
  }

  it("does not come back when an older question is answered off after a newer one was answered on", async () => {
    const { previews, answers, answer, settle } = await answered();
    // The timer asks; before its answer (off) comes the user turns the level on, which asks again.
    const timer = previews.recheck();
    await settle();
    const turned = previews.recheck();
    await settle();
    await answer((question) => question >= 2);
    await Promise.all([timer, turned]);
    expect(answers).toHaveLength(3);
    expect(cdp.attached).toBe(true);
    expect(page.ask!()).toBe(true);
    expect(await asked("https://example.com/")).toBe(true);
    expect(page.log.at(-1)).toBe("reload");
  });

  it("asks for a navigation in its turn: the last address asked for is the one that stays, decided at its own level", async () => {
    const { previews, answer, settle } = await answered();
    const first = previews.navigate("tab", "https://example.com/", "thread-1", "/open");
    const second = previews.navigate("tab", "http://localhost:5173/second", "thread-2", "/sealed");
    const timer = previews.recheck();
    await settle();
    await answer((question) => question >= 2);
    await Promise.all([first, second, timer]);
    expect(page.log.filter((line) => line.startsWith("load "))).toEqual(["load http://localhost:5173/", "load https://example.com/", "load http://localhost:5173/second"]);
    expect(page.log.indexOf("Page.addScriptToEvaluateOnNewDocument")).toBeLessThan(page.log.indexOf("load http://localhost:5173/second"));
    expect(cdp.attached).toBe(true);
  });

  it("does not wait for a page that never ends loading before it follows the level", async () => {
    const { previews, answer, settle } = await answered();
    page.never = true;
    void previews.navigate("tab", "https://example.com/", "thread-1");
    await settle();
    await answer(() => false);
    const turned = previews.recheck();
    await settle();
    await answer((question) => question >= 2);
    await turned;
    expect(cdp.attached).toBe(true);
    expect(page.log.at(-1)).toBe("reload");
  });

  it("ends the open page before the next address loads when a navigation turns the level on, and only then", async () => {
    const level = { on: false };
    const { previews, opening } = await opened(level);
    await opening;
    await previews.navigate("tab", "http://localhost:5173/off", "thread-1");
    expect(page.log.filter((line) => line === "end").length).toBe(0);
    level.on = true;
    page.never = true;
    void previews.navigate("tab", "http://localhost:5173/slow", "thread-1");
    await vi.waitFor(() => expect(page.log.at(-1)).toContain("slow"));
    expect(page.log.slice(-3)).toEqual(["end", "gone", "load http://localhost:5173/slow"]);
    page.never = false;
    await previews.navigate("tab", "http://localhost:5173/on", "thread-1");
    expect(page.log.filter((line) => line === "end").length).toBe(1);
  });

  it("signals no process when the page has none", async () => {
    const level = { on: false };
    const { previews, opening, contents } = await opened(level);
    await opening;
    page.process = 0;
    level.on = true;
    await previews.recheck();
    expect(process.kill).not.toHaveBeenCalled();
    expect(contents().reloads).toBe(1);
  });

  it("leaves nothing behind when the tab closes while its level is asked", async () => {
    const { previews, answer, settle } = await answered();
    const going = previews.navigate("tab", "http://localhost:5173/late", "thread-1");
    await settle();
    previews.close("tab");
    await answer(() => false);
    await going;
    expect(page.log).not.toContain("load http://localhost:5173/late");
  });

  it("keeps the page from loading when it cannot be taken away", async () => {
    vi.useFakeTimers();
    cdp.silent = true;
    const { previews, events, opening } = await opened({ on: true });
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
    expect(page.log.filter((line) => line === "end").length).toBeGreaterThan(0);
  });

  it("is taken again, and the page loaded again, when the debugger is detached by something else", async () => {
    const { opening, contents } = await opened({ on: true });
    await opening;
    cdp.attached = false;
    cdp.on.detach({}, "target closed");
    await vi.waitFor(() => expect(contents().reloads).toBe(1));
    expect(scripts()).toHaveLength(2);
    expect(page.log.slice(-3)).toEqual(["end", "gone", "reload"]);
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
