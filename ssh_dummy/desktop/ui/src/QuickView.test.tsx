// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { QuickView, quickKey, recentQuestions } from "./QuickView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Sent = { type: string; prompt?: string; thread?: string };
let host: HTMLDivElement;
let root: Root;
let sent: Sent[];

function setBridge(recent: unknown, fail = false): void {
  const send = vi.fn((message: Sent) => {
    sent.push(message);
    if (fail && message.type === "quick/ask") return Promise.reject(new Error("offline"));
    return Promise.resolve(message.type === "quick/recent" ? recent : undefined);
  });
  (window as unknown as { electronBridge?: unknown }).electronBridge = { sendMessageFromView: send };
}

async function mount(): Promise<void> {
  await act(async () => { root.render(<QuickView />); });
}

function field(): HTMLTextAreaElement {
  return host.querySelector("textarea") as HTMLTextAreaElement;
}

async function type(value: string): Promise<void> {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
  await act(async () => {
    setter?.call(field(), value);
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function press(key: string, shiftKey = false): Promise<void> {
  await act(async () => { field().dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true })); });
}

beforeEach(() => {
  sent = [];
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete (window as unknown as { electronBridge?: unknown }).electronBridge;
  document.documentElement.classList.remove("quick-page");
});

describe("quickKey", () => {
  it("maps Enter, Shift+Enter, Escape and composition", () => {
    expect(quickKey({ key: "Enter", shiftKey: false })).toBe("send");
    expect(quickKey({ key: "Enter", shiftKey: true })).toBeNull();
    expect(quickKey({ key: "Escape", shiftKey: false })).toBe("hide");
    expect(quickKey({ key: "Enter", shiftKey: false, isComposing: true })).toBeNull();
    expect(quickKey({ key: "a", shiftKey: false })).toBeNull();
  });
});

describe("recentQuestions", () => {
  it("drops malformed entries and keeps at most five", () => {
    expect(recentQuestions("nope")).toEqual([]);
    const good = Array.from({ length: 7 }, (_, i) => ({ id: `t${i}`, title: `Topic ${i}` }));
    expect(recentQuestions([null, { id: 1, title: "x" }, { id: "a" }, ...good])).toEqual(good.slice(0, 5));
  });
});

describe("QuickView", () => {
  it("renders the box, hint and no list without recent questions", async () => {
    setBridge([]);
    await mount();
    expect(field().placeholder).toBe("Ask Ragon…");
    expect(host.querySelector(".quick-hint")?.textContent).toContain("Enter asks it");
    expect(host.querySelector("nav")).toBeNull();
    expect(document.documentElement.classList.contains("quick-page")).toBe(true);
    expect(sent).toEqual([{ type: "quick/recent" }]);
  });

  it("lists recent questions and opens one on click", async () => {
    setBridge([{ id: "t1", title: "First topic" }, { id: "t2", title: "Second topic" }]);
    await mount();
    const buttons = host.querySelectorAll("nav button");
    expect(Array.from(buttons).map((b) => b.textContent)).toEqual(["First topic", "Second topic"]);
    await act(async () => { (buttons[1] as HTMLButtonElement).click(); });
    expect(sent.at(-1)).toEqual({ type: "quick/open", thread: "t2" });
  });

  it("sends a trimmed question on Enter and clears the box", async () => {
    setBridge([]);
    await mount();
    await type("  what is next?  ");
    await press("Enter");
    expect(sent.at(-1)).toEqual({ type: "quick/ask", prompt: "what is next?" });
    expect(field().value).toBe("");
  });

  it("ignores Enter on blank text and Shift+Enter", async () => {
    setBridge([]);
    await mount();
    await press("Enter");
    await type("draft");
    await press("Enter", true);
    expect(sent.filter((m) => m.type === "quick/ask")).toEqual([]);
    expect(field().value).toBe("draft");
  });

  it("restores the question when sending fails", async () => {
    setBridge([], true);
    await mount();
    await type("keep me");
    await press("Enter");
    expect(field().value).toBe("keep me");
  });

  it("hides on Escape", async () => {
    setBridge([]);
    await mount();
    await press("Escape");
    expect(sent.at(-1)).toEqual({ type: "quick/hide" });
  });
});
