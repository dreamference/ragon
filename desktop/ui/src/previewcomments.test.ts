// @vitest-environment happy-dom
// The preview tab's comments on an area, several sent together, and its address history (DESKTOP §16 B29).
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PreviewEvent } from "./bridge";
import { HISTORY_KEPT, PreviewTab, addressOf, commentLine, remembered, type PreviewTabProps } from "./PreviewTab";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("preview comments and history (DESKTOP §16 B29)", () => {
  it("names an element by its selector and text, and an area by its size and place", () => {
    expect(commentLine({ selector: "h1", text: "The hero", url: "http://localhost:5173/" }, " Bigger "))
      .toBe('On the page http://localhost:5173/, the element `h1` ("The hero"): Bigger');
    expect(commentLine({ selector: "main > section", text: "", url: "http://localhost:5173/", area: { x: 10, y: 20, width: 300, height: 120 } }, "Too much space"))
      .toBe("On the page http://localhost:5173/, the area of 300 × 120 px at (10, 20), around `main > section`: Too much space");
  });

  it("keeps the tab's addresses newest first, each once, capped", () => {
    expect(remembered(["b", "a"], "a")).toEqual(["a", "b"]);
    const long = Array.from({ length: HISTORY_KEPT }, (_, index) => `u${index}`);
    expect(remembered(long, "new")).toHaveLength(HISTORY_KEPT);
    expect(remembered(long, "new")[0]).toBe("new");
  });
});

describe("the address bar, read as the app reads it (preview-rules.ts addressOf)", () => {
  it("gives a LAN name, a link-local or Tailscale address http, a site https", () => {
    expect(addressOf("nas.lan:5000")).toBe("http://nas.lan:5000");
    expect(addressOf("printer.home.arpa")).toBe("http://printer.home.arpa");
    expect(addressOf("169.254.1.2/setup")).toBe("http://169.254.1.2/setup");
    expect(addressOf("100.101.102.103:8080")).toBe("http://100.101.102.103:8080");
    expect(addressOf("192.168.1.20")).toBe("http://192.168.1.20");
    expect(addressOf("example.com")).toBe("https://example.com");
    expect(addressOf("8.8.8.8")).toBe("https://8.8.8.8");
  });

  it("reads a Windows path as a file", () => {
    expect(addressOf("C:\\site\\index.html")).toBe("file:///C:/site/index.html");
    expect(addressOf("/home/u/site/index.html")).toBe("file:///home/u/site/index.html");
  });
});

/** A message the window sent the main process, as the preload hands it over (`sendMessageFromView`). */
type Message = { type: string; [field: string]: unknown };

// The tab in the app's window, with the main process stood in for by its preload: the stand-in keeps
// what the window sent and answers an opened page with its state (desktop/electron/src/preview.ts).
describe("PreviewTab, as the user drives it (tracker #3627 #3515)", () => {
  const ID = "pv-1";
  const HOME = "http://localhost:5173/";
  let host: HTMLDivElement;
  let root: Root;
  /** What the window asked the main process, in order. */
  let sent: Message[];
  /** Puts the page's clipboard back as the test found it; nothing to do until one stands in for it. */
  let restoreClipboard = () => {};

  beforeEach(() => {
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    sent = [];
    // happy-dom lays nothing out, so the tab's watcher of its own size has nothing to tell it.
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    window.ragonWindowType = "electron";
    window.electronBridge = {
      sendMessageFromView: async (message: Message) => {
        sent.push(message);
        if (message.type === "preview/open" || message.type === "preview/navigate") {
          queueMicrotask(() => news({ id: ID, kind: "state", url: message.url as string }));
        }
        return null;
      },
    } as unknown as typeof window.electronBridge;
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    delete window.electronBridge;
    delete window.ragonWindowType;
    restoreClipboard();
    restoreClipboard = () => {};
    vi.unstubAllGlobals();
  });

  /** The main process's news of the tab, as it posts it (bridge.ts `preview.listen`). */
  function news(event: PreviewEvent): void {
    window.dispatchEvent(new MessageEvent("message", { data: { channel: "preview://event", payload: event } }));
  }

  async function show(overrides: Partial<PreviewTabProps> = {}): Promise<PreviewTabProps> {
    const props: PreviewTabProps = {
      id: ID,
      url: HOME,
      thread: null,
      cwd: "/home/u/site",
      visible: true,
      layoutKey: "split",
      devTools: false,
      onTitle: vi.fn(),
      onAlways: vi.fn(),
      onComment: vi.fn(),
      onShortcut: vi.fn(),
      notice: vi.fn(),
      ...overrides,
    };
    await act(async () => root.render(createElement(PreviewTab, props)));
    return props;
  }

  /** The page the tab shows now, as the main process reports it. */
  function showing(url: string, more: Omit<Partial<PreviewEvent>, "id" | "kind" | "url"> = {}): void {
    act(() => news({ id: ID, kind: "state", url, ...more }));
  }

  const box = () => host.querySelector<HTMLInputElement>('input[aria-label="Address"]')!;
  /** The addresses the address box offers: the `value` of each option in the datalist its `list` names. */
  function offered(): string[] {
    const list = document.getElementById(box().getAttribute("list") ?? "");
    return Array.from(list?.querySelectorAll("option") ?? []).map((option) => option.getAttribute("value") ?? "");
  }

  /** What the window asked the main process of one kind, such as `"preview/go"`. */
  const asked = (type: string) => sent.filter((message) => message.type === type);
  /** Everything the window asked the main process, only the placing of the view over the page's body left out. */
  const requests = () => sent.filter((message) => message.type !== "preview/place");

  /** Types `text` into `input` the way a keyboard (or a picked suggestion) does, so React sees the change. */
  function type(input: HTMLInputElement, text: string): void {
    act(() => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set?.call(input, text);
      input.dispatchEvent(new window.Event("input", { bubbles: true }));
    });
  }

  /** A key pressed while the previewed page has the window's focus: the tab hears it on `window`. */
  async function press(key: string, modifiers: Pick<KeyboardEventInit, "altKey" | "ctrlKey" | "shiftKey">): Promise<KeyboardEvent> {
    const event = new KeyboardEvent("keydown", { key, cancelable: true, ...modifiers });
    await act(async () => { window.dispatchEvent(event); });
    return event;
  }

  /** Stands in for the system clipboard, which the page reaches only through `navigator.clipboard`. */
  function clipboard() {
    const before = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true, writable: true });
    restoreClipboard = () => {
      if (before) Object.defineProperty(navigator, "clipboard", before);
      else Reflect.deleteProperty(navigator, "clipboard");
    };
    return writeText;
  }

  /** Enter in the address box submits its form. */
  const enter = async () => {
    await act(async () => { host.querySelector("form.address")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
  };

  it("answers the browser's keys while the tab is in front: back, forward, both reloads, copy address (#3627)", async () => {
    const props = await show();
    const writeText = clipboard();
    showing(`${HOME}guide`, { title: "Guide", canGoBack: true });

    expect((await press("ArrowLeft", { altKey: true })).defaultPrevented).toBe(true);
    await press("ArrowRight", { altKey: true });
    expect(asked("preview/go")).toEqual([
      { type: "preview/go", id: ID, step: "back" },
      { type: "preview/go", id: ID, step: "forward" },
    ]);

    await press("r", { ctrlKey: true });
    await press("R", { ctrlKey: true, shiftKey: true });
    expect(asked("preview/reload")).toEqual([
      { type: "preview/reload", id: ID, fresh: false },
      { type: "preview/reload", id: ID, fresh: true },
    ]);

    await press("C", { ctrlKey: true, shiftKey: true });
    expect(writeText.mock.calls).toEqual([[`${HOME}guide`]]);

    // An arrow without Alt is the page's own key, and a tab that is not in front hears none of them.
    expect((await press("ArrowLeft", {})).defaultPrevented).toBe(false);
    await act(async () => root.render(createElement(PreviewTab, { ...props, visible: false })));
    await press("ArrowLeft", { altKey: true });
    await press("r", { ctrlKey: true });
    await press("C", { ctrlKey: true, shiftKey: true });

    expect(requests()).toEqual([
      { type: "preview/open", id: ID, url: HOME, thread: null, cwd: "/home/u/site" },
      { type: "preview/go", id: ID, step: "back" },
      { type: "preview/go", id: ID, step: "forward" },
      { type: "preview/reload", id: ID, fresh: false },
      { type: "preview/reload", id: ID, fresh: true },
    ]);
    expect(writeText).toHaveBeenCalledTimes(1);
  });

  it("offers the addresses this tab has shown, newest first, from the list its address box names (#3515)", async () => {
    await show();
    expect(box().getAttribute("list")).toBe(`preview-history-${ID}`);
    expect(offered()).toEqual([HOME]);

    showing(`${HOME}guide`, { title: "Guide", canGoBack: true });
    showing(`${HOME}guide/setup`, { title: "Setup", canGoBack: true });
    expect(offered()).toEqual([`${HOME}guide/setup`, `${HOME}guide`, HOME]);
    expect(box().value).toBe(`${HOME}guide/setup`);

    // Shown again, an address goes back to the front and is not offered twice.
    showing(`${HOME}guide`, { title: "Guide", canGoBack: false, canGoForward: true });
    expect(offered()).toEqual([`${HOME}guide`, `${HOME}guide/setup`, HOME]);
  });

  it("takes a suggestion picked in the address box to the request the app gets, which then heads the list (#3515)", async () => {
    await show();
    showing(`${HOME}guide`, { title: "Guide", canGoBack: true });
    showing(`${HOME}guide/setup`, { title: "Setup", canGoBack: true });
    expect(offered()).toEqual([`${HOME}guide/setup`, `${HOME}guide`, HOME]);

    // The user clicks the box, takes the page before this one from its suggestions, and presses Enter.
    act(() => box().focus());
    type(box(), offered()[1]);
    await enter();

    expect(requests()).toEqual([
      { type: "preview/open", id: ID, url: HOME, thread: null, cwd: "/home/u/site" },
      { type: "preview/navigate", id: ID, url: `${HOME}guide`, thread: null, cwd: "/home/u/site" },
    ]);
    expect(box().value).toBe(`${HOME}guide`);
    expect(offered()).toEqual([`${HOME}guide`, `${HOME}guide/setup`, HOME]);
  });
});
