// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { PetPreview, PetView, mood, moodText } from "./PetView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Pet = NonNullable<Parameters<typeof mood>[0]>;
const base: Pet = { working: 0, waiting: 0, finished: 0, size: "medium", image: null };
const blockedNeed: NonNullable<Pet["needs"]> = [{ id: "t1", title: "Sample chat", why: "blocked" }];

describe("mood", () => {
  it("picks the first state that applies", () => {
    expect(mood(null)).toBe("resting");
    expect(mood(base)).toBe("resting");
    expect(mood({ ...base, finished: 1 })).toBe("done");
    expect(mood({ ...base, finished: 1, working: 1 })).toBe("working");
    expect(mood({ ...base, working: 1, needs: blockedNeed })).toBe("blocked");
    expect(mood({ ...base, working: 1, waiting: 1, needs: blockedNeed })).toBe("waiting");
  });
});

describe("moodText", () => {
  it("describes each state", () => {
    expect(moodText(null)).toBe("Resting.");
    expect(moodText(base)).toBe("Resting: nothing is running.");
    expect(moodText({ ...base, waiting: 1 })).toBe("A chat is waiting for you.");
    expect(moodText({ ...base, waiting: 3 })).toBe("3 threads are waiting for you.");
    expect(moodText({ ...base, working: 2, needs: blockedNeed })).toBe("One chat is blocked, 2 threads working.");
    expect(moodText({ ...base, finished: 2 })).toBe("2 turns finished.");
  });
});

describe("PetView", () => {
  let host: HTMLDivElement;
  let root: Root;
  let sent: Record<string, unknown>[];

  beforeEach(() => {
    sent = [];
    const bridge = {
      sendMessageFromView: (message: Record<string, unknown>): Promise<unknown> => {
        sent.push(message);
        return Promise.resolve(message.type === "pet/state" ? { ...base, waiting: 1, needs: blockedNeed } : undefined);
      },
    };
    (window as unknown as { electronBridge: typeof bridge }).electronBridge = bridge;
    host = document.createElement("div");
    document.body.appendChild(host);
    root = createRoot(host);
  });
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    delete (window as unknown as { electronBridge?: unknown }).electronBridge;
  });

  async function mount(): Promise<void> {
    await act(async () => { root.render(<PetView />); });
  }
  function body(): HTMLButtonElement {
    return host.querySelector<HTMLButtonElement>(".pet-body")!;
  }
  async function click(): Promise<void> {
    await act(async () => {
      body().dispatchEvent(new Event("pointerup", { bubbles: true }));
    });
  }

  it("renders the state from the bridge with a badge", async () => {
    await mount();
    expect(body().getAttribute("aria-label")).toBe("Ragon pet: A chat is waiting for you, one chat is blocked.");
    expect(body().className).toContain("mood-waiting");
    expect(host.querySelector(".pet-badge")?.textContent).toBe("!");
    expect(sent[0]).toEqual({ type: "pet/state" });
  });

  it("opens the bubble on click, lists needs, and hides it again", async () => {
    await mount();
    await click();
    expect(host.querySelector('[role="dialog"]')).not.toBeNull();
    expect(host.querySelector(".pet-need")?.textContent).toBe("Blocked");
    expect(sent).toContainEqual({ type: "pet/expand", open: true });
    await act(async () => {
      host.querySelector<HTMLButtonElement>(".pet-needs button")!.click();
    });
    expect(sent).toContainEqual({ type: "pet/thread", thread: "t1" });
    expect(host.querySelector('[role="dialog"]')).toBeNull();
  });

  it("sends the Open and Hide actions", async () => {
    await mount();
    await click();
    const labels = Array.from(host.querySelectorAll<HTMLButtonElement>(".pet-actions button"));
    await act(async () => { labels[1].click(); });
    expect(sent).toContainEqual({ type: "pet/hide" });
    await act(async () => { labels[0].click(); });
    expect(sent).toContainEqual({ type: "pet/open" });
  });
});

describe("PetPreview", () => {
  it("draws the companion at rest in a card, or the picture the app has of the user's own (tracker #977)", async () => {
    const box = document.body.appendChild(document.createElement("div"));
    const root = createRoot(box);
    window.electronBridge = { sendMessageFromView: async () => ({ ...base, image: "data:image/png;base64,AA==" }) } as unknown as typeof window.electronBridge;
    await act(async () => root.render(<PetPreview size="large" image={null} />));
    expect(box.querySelector(".pet-preview.size-large .mood-resting svg.pet-mark")).not.toBeNull();
    expect(box.querySelector("img")).toBeNull();
    await act(async () => root.render(<PetPreview size="large" image="/pictures/cat.png" />));
    expect(box.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,AA==");
    await act(async () => root.unmount());
    box.remove();
    delete window.electronBridge;
  });
});
