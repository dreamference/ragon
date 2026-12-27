// @vitest-environment happy-dom
// The app's own tooltip in place of the system's (ruling 12-21/6, tracker #79).
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { installTitleTips } from "./titletips";

let remove = () => {};
const over = (element: Element) => element.dispatchEvent(new Event("pointerover", { bubbles: true }));
const tip = () => document.querySelector(".title-tip");
const wait = () => vi.advanceTimersByTime(400);

beforeEach(() => {
  vi.useFakeTimers();
  document.body.innerHTML = '<button id="a" title="Hide sidebar"><svg></svg></button><button id="b" title="Two\nlines">Name</button><p id="c">text</p><button id="d" title="Copy" aria-label="copied"></button>';
  remove = installTitleTips(document);
});
afterEach(() => { remove(); vi.useRealTimers(); });
const get = (id: string) => document.getElementById(id)!;

describe("a title's own tooltip", () => {
  it("shows after a moment, holds the title away meanwhile and gives it back", () => {
    over(get("a").firstElementChild!);
    expect(tip()).toBeNull();
    expect(get("a").getAttribute("title")).toBe("");
    wait();
    expect(tip()!.textContent).toBe("Hide sidebar");
    over(get("c"));
    expect(tip()).toBeNull();
    expect(get("a").getAttribute("title")).toBe("Hide sidebar");
  });

  it("keeps the name of a button whose only name is its title, and nobody else's", () => {
    over(get("a"));
    expect(get("a").getAttribute("aria-label")).toBe("Hide sidebar");
    over(get("b"));
    expect(get("a").hasAttribute("aria-label")).toBe(false);
    expect(get("b").hasAttribute("aria-label")).toBe(false);
    expect(get("b").getAttribute("aria-description")).toBe("Two\nlines");
    over(get("d"));
    expect(get("d").getAttribute("aria-label")).toBe("copied");
    over(get("c"));
    expect(get("d").getAttribute("aria-label")).toBe("copied");
    expect(get("b").hasAttribute("aria-description")).toBe(false);
  });

  it("goes with a click and with a key, and stays away while the pointer rests there", () => {
    over(get("a")); wait();
    get("a").dispatchEvent(new Event("pointerdown", { bubbles: true }));
    expect(tip()).toBeNull();
    over(get("a")); wait();
    expect(tip()).toBeNull();
    over(get("c")); over(get("a")); wait();
    expect(tip()).not.toBeNull();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(tip()).toBeNull();
  });

  it("follows a title that changes under the pointer", async () => {
    over(get("a")); wait();
    get("a").setAttribute("title", "Show sidebar");
    await vi.advanceTimersByTimeAsync(0);
    expect(tip()!.textContent).toBe("Show sidebar");
    expect(get("a").getAttribute("title")).toBe("");
    over(get("c"));
    expect(get("a").getAttribute("title")).toBe("Show sidebar");
  });

  it("does not come back once the app took the title away under the pointer", async () => {
    over(get("a")); over(get("b")); wait();
    expect(tip()!.textContent).toBe("Two\nlines");
    get("b").removeAttribute("title");
    await vi.advanceTimersByTimeAsync(0);
    expect(tip()).toBeNull();
    expect(get("b").hasAttribute("aria-description")).toBe(false);
    over(get("c"));
    expect(get("b").hasAttribute("title")).toBe(false);
    over(get("b")); wait();
    expect(tip()).toBeNull();
  });

  it("does not come back when the pointer leaves in the same moment, nor when the app emptied the title", async () => {
    over(get("a"));
    get("a").removeAttribute("title");
    over(get("b"));
    expect(get("a").hasAttribute("title")).toBe(false);
    get("b").setAttribute("title", "");
    over(get("c"));
    expect(get("b").getAttribute("title")).toBe("");
  });

  it("follows a title the app gives back under the pointer, and leaves the app's own name alone", async () => {
    over(get("a")); wait();
    get("a").removeAttribute("title");
    get("a").setAttribute("aria-label", "Sidebar");
    await vi.advanceTimersByTimeAsync(0);
    expect(tip()).toBeNull();
    expect(get("a").getAttribute("aria-label")).toBe("Sidebar");
    get("a").setAttribute("title", "Show sidebar");
    await vi.advanceTimersByTimeAsync(0);
    expect(get("a").getAttribute("title")).toBe("");
    expect(get("a").getAttribute("aria-description")).toBe("Show sidebar");
    expect(tip()!.textContent).toBe("Show sidebar");
    over(get("c"));
    expect(get("a").getAttribute("title")).toBe("Show sidebar");
    expect(get("a").getAttribute("aria-label")).toBe("Sidebar");
    expect(get("a").hasAttribute("aria-description")).toBe(false);
  });

  const settle = () => vi.advanceTimersByTimeAsync(0);

  it("shows a title the app gives back before the first moment was over, after a moment of its own", async () => {
    over(get("a"));
    await vi.advanceTimersByTimeAsync(300);
    get("a").removeAttribute("title");
    await settle();
    await vi.advanceTimersByTimeAsync(1000);
    expect(tip()).toBeNull();
    get("a").setAttribute("title", "Show sidebar");
    await settle();
    await vi.advanceTimersByTimeAsync(399);
    expect(tip()).toBeNull();
    await vi.advanceTimersByTimeAsync(1);
    expect(tip()!.textContent).toBe("Show sidebar");
    over(get("c"));
    expect(get("a").getAttribute("title")).toBe("Show sidebar");
  });

  it.each([["before it was up", 300], ["while it was up", 400]])("remembers a title taken away %s though the app empties and removes it in two steps", async (_when, after) => {
    over(get("a"));
    await vi.advanceTimersByTimeAsync(after);
    get("a").setAttribute("title", "");
    await settle();
    get("a").removeAttribute("title");
    await settle();
    expect(tip()).toBeNull();
    get("a").setAttribute("title", "Show sidebar");
    await settle();
    wait();
    expect(tip()!.textContent).toBe("Show sidebar");
  });

  it.each([
    ["a click", () => get("a").dispatchEvent(new Event("pointerdown", { bubbles: true }))],
    ["a key", () => document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))],
    ["a scroll", () => document.dispatchEvent(new Event("scroll"))],
  ])("stays away after %s, whatever the app then does to the title", async (_name, dismissal) => {
    for (const after of [300, 400]) {
      for (const taken of ["before", "after"]) {
        over(get("a"));
        await vi.advanceTimersByTimeAsync(after);
        const take = async () => { get("a").removeAttribute("title"); await settle(); };
        if (taken === "before") await take();
        dismissal();
        if (taken === "after") await take();
        get("a").setAttribute("title", "Show sidebar");
        await settle();
        wait();
        expect(tip()).toBeNull();
        over(get("c"));
        expect(get("a").getAttribute("title")).toBe("Show sidebar");
      }
    }
  });

  it.each([
    ["the window", () => document.documentElement.dispatchEvent(new Event("pointerleave"))],
    ["the element for one without a title", () => over(get("c"))],
    ["the element for one with a title", () => over(get("b"))],
  ])("is gone when the pointer leaves %s in the moment the app gives the title back", async (_name, leave) => {
    for (const after of [300, 400]) {
      over(get("a"));
      await vi.advanceTimersByTimeAsync(after);
      get("a").removeAttribute("title");
      await settle();
      get("a").setAttribute("title", "Show sidebar");
      leave();
      expect(tip()).toBeNull();
      expect(get("a").getAttribute("title")).toBe("Show sidebar");
      expect(get("a").getAttribute("aria-label")).toBeNull();
      await settle();
      wait();
      expect([...document.querySelectorAll(".title-tip")].map((each) => each.textContent)).toEqual(get("b").getAttribute("title") === "" ? ["Two\nlines"] : []);
      over(get("c"));
      expect(tip()).toBeNull();
    }
  });

  it("stays while the pointer moves inside its element", () => {
    over(get("a")); wait();
    const shown = tip();
    over(get("a").firstElementChild!); over(get("a"));
    expect(tip()).toBe(shown);
  });

  it("shows on a focus the Tab key made, not on one a click or the app made", () => {
    get("a").dispatchEvent(new FocusEvent("focusin", { bubbles: true })); wait();
    expect(tip()).toBeNull();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
    get("a").dispatchEvent(new FocusEvent("focusin", { bubbles: true })); wait();
    expect(tip()!.textContent).toBe("Hide sidebar");
    get("a").dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
    expect(tip()).toBeNull();
    expect(get("a").getAttribute("title")).toBe("Hide sidebar");
  });

  it("does not show for a button that went meanwhile", () => {
    over(get("a")); get("a").remove(); wait();
    expect(tip()).toBeNull();
  });
});
