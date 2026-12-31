// @vitest-environment happy-dom
// Unit tests for ExportDialog: loading state, paging, options, save paths, and close callbacks.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { ExportDialog } from "./ExportDialog";
import type { Thread } from "./protocol/v2/Thread";
import type { RpcClient } from "./rpc";

vi.mock("./bridge", () => ({ host: vi.fn(), saveText: vi.fn() }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const thread = {
  id: "thread-1", environments: null, extra: null, sessionId: "thread-1", forkedFromId: null, parentThreadId: null,
  preview: "preview", ephemeral: false, section: null, sectionEnteredAt: null, projectId: null,
  historyMode: "paginated", modelProvider: "local", model: null, reasoningEffort: null,
  createdAt: 1_792_000_000, updatedAt: 1_792_000_000, recencyAt: null, status: { type: "idle" },
  path: null, cwd: "/workspace/app", cliVersion: "0.9.11", originator: null, source: "cli",
  canAcceptDirectInput: null, threadSource: null, agentNickname: null, agentRole: null,
  gitInfo: null, name: null, daybreakEnabled: null, turns: [],
} as Thread;

let host: HTMLDivElement;
let root: Root;
let request: ReturnType<typeof vi.fn>;
const onClose = vi.fn();
const notice = vi.fn();

async function mount(answer: () => Promise<unknown> = async () => ({ data: [], nextCursor: null })) {
  request = vi.fn(answer);
  const client = { request } as unknown as RpcClient;
  await act(async () => {
    root.render(<ExportDialog client={client} thread={thread} title="Sample Chat" home={null} onClose={onClose} notice={notice} />);
  });
}
const preview = () => host.querySelector("pre")?.textContent ?? "";
const button = (label: string) => [...host.querySelectorAll("button")].find((b) => b.textContent === label || b.getAttribute("aria-label") === label) as HTMLButtonElement;

beforeEach(() => {
  vi.clearAllMocks();
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe("ExportDialog", () => {
  it("bug #5800: Export traps keyboard focus and restores it on Escape", async () => {
    const trigger = document.createElement("button");
    host.before(trigger);
    trigger.focus();
    const behind = vi.fn();
    window.addEventListener("keydown", behind);
    try {
      await mount();
      const first = button("Close");
      const last = host.querySelector<HTMLButtonElement>(".buttons button:last-child")!;
      const press = (key: string, shiftKey = false) => act(() => {
        document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key, shiftKey, bubbles: true, cancelable: true }));
      });
      expect(document.activeElement).toBe(first);
      press("Tab", true);
      expect(document.activeElement).toBe(last);
      press("Tab");
      expect(document.activeElement).toBe(first);
      onClose.mockImplementationOnce(() => root.render(null));
      press("Escape");
      expect(host.querySelector("[role=dialog]")).toBeNull();
      expect(document.activeElement).toBe(trigger);
      expect(behind).not.toHaveBeenCalledWith(expect.objectContaining({ key: "Escape" }));
    } finally {
      window.removeEventListener("keydown", behind);
      trigger.remove();
    }
  });

  it("shows the loading note and a disabled Save until the turns arrive", async () => {
    let release: (value: unknown) => void = () => {};
    await mount(() => new Promise((resolve) => { release = resolve; }));
    expect(preview()).toBe("Reading the chat…");
    expect(button("Save…").disabled).toBe(true);
    await act(async () => release({ data: [], nextCursor: null }));
    expect(preview()).not.toBe("Reading the chat…");
    expect(button("Save…").disabled).toBe(false);
  });

  it("pages through the turns until there is no next cursor", async () => {
    const pages = [{ data: [], nextCursor: "c1" }, { data: [], nextCursor: null }];
    await mount(async () => pages.shift());
    expect(request).toHaveBeenCalledTimes(2);
    expect(request.mock.calls[0][1]).toMatchObject({ threadId: "thread-1", sortDirection: "asc" });
    expect(request.mock.calls[1][1]).toMatchObject({ cursor: "c1" });
  });

  it("reports a load failure through notice and leaves Save disabled", async () => {
    const failure = new Error("boom");
    await mount(async () => { throw failure; });
    expect(notice).toHaveBeenCalledWith(failure);
    expect(button("Save…").disabled).toBe(true);
  });

  it("keeps Save disabled after a transcript page fails, and saves after a retry (#6431)", async () => {
    const pages = [
      async () => ({ data: [], nextCursor: "c1" }),
      async () => { throw new Error("the agent's server is not running"); },
      async () => ({ data: [], nextCursor: null }),
    ];
    await mount(() => pages.shift()!());
    expect(button("Save…").disabled).toBe(true);
    expect(host.querySelector("[role=alert]")?.textContent).toContain("the agent's server is not running");
    await act(async () => button("Try again").click());
    expect(host.querySelector("[role=alert]")).toBeNull();
    expect(button("Save…").disabled).toBe(false);
  });

  it("keeps the keyboard in the dialog while a retry is pending (#6431, #5800)", async () => {
    let attempts = 0;
    await mount(() => (attempts++ === 0 ? Promise.reject(new Error("no answer")) : new Promise(() => {})));
    const retry = button("Try again");
    retry.focus();
    expect(document.activeElement).toBe(retry);
    await act(async () => retry.click());
    expect(preview()).toBe("Reading the chat…");
    expect(document.activeElement).toBe(button("Close"));
    act(() => { document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("renders the default options and switches the format", async () => {
    await mount();
    const boxes = [...host.querySelectorAll<HTMLInputElement>("input[type=checkbox]")];
    expect(boxes.map((b) => b.checked)).toEqual([true, true, true, false, false]);
    const select = host.querySelector("select") as HTMLSelectElement;
    expect(select.value).toBe("markdown");
    await act(async () => {
      select.value = "html";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(preview().toLowerCase()).toContain("<html");
  });

  it("saves through the desktop bridge and shows the saved path", async () => {
    vi.mocked(bridge.host).mockReturnValue("electron");
    vi.mocked(bridge.saveText).mockResolvedValue("/exports/Sample-Chat.md");
    await mount();
    await act(async () => button("Save…").click());
    expect(bridge.saveText).toHaveBeenCalledWith("Sample-Chat.md", preview());
    expect(host.querySelector("[role=status]")?.textContent).toBe("Saved /exports/Sample-Chat.md");
  });

  it("reports a save failure through notice", async () => {
    const failure = new Error("denied");
    vi.mocked(bridge.host).mockReturnValue("electron");
    vi.mocked(bridge.saveText).mockRejectedValue(failure);
    await mount();
    await act(async () => button("Save…").click());
    expect(notice).toHaveBeenCalledWith(failure);
  });

  it("closes from Close buttons and the backdrop but not from inside the dialog", async () => {
    await mount();
    act(() => button("Close").click());
    act(() => (host.querySelector(".dialog-backdrop") as HTMLElement).click());
    expect(onClose).toHaveBeenCalledTimes(2);
    act(() => (host.querySelector("[role=dialog]") as HTMLElement).click());
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});

describe("an answer's pictures (bug #6562)", () => {
  it("the saved HTML holds the answer's picture (bug #6562)", async () => {
    const address = "/images/0123456789abcdef.jpg";
    const gone = "/images/fedcba9876543210.jpg";
    const fetched = vi.fn(async (from: string) => from === address
      ? new Response(new Uint8Array([0xff, 0xd8, 0xff, 0xd9]), { headers: { "content-type": "image/jpeg" } })
      : new Response("", { status: 404 }));
    vi.stubGlobal("fetch", fetched);
    try {
      vi.mocked(bridge.host).mockReturnValue("electron");
      vi.mocked(bridge.saveText).mockResolvedValue("/tmp/chat.html");
      const answer = { type: "agentMessage", id: "m1", text: `![a cat](${address})\n\n![a dog](${gone})` };
      await mount(async () => ({ data: [{ id: "t1", items: [answer] }], nextCursor: null }));
      // Redaction of paths is on by default: the app's own picture address is not a path of the user's.
      expect(preview()).toContain(`![a cat](${address})`);
      const format = host.querySelector<HTMLSelectElement>('select[aria-label="Format"]')!;
      await act(async () => {
        format.value = "html";
        format.dispatchEvent(new Event("change", { bubbles: true }));
      });
      await vi.waitFor(() => expect(button("Save…").disabled).toBe(false));
      await act(async () => button("Save…").click());
      const saved = vi.mocked(bridge.saveText).mock.calls[0][1];
      expect(saved).toContain('<img src="data:image/jpeg;base64,/9j/2Q==" alt="a cat">');
      expect(saved).toContain("[Picture not included: a dog]");
      expect(saved).not.toContain("/images/");
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe("a long chat's export", () => {
  const turn = (page: number) => ({ items: [{ type: "agentMessage", id: `m${page}`, text: `answer ${page}` }] });

  it.fails("reads past fifty pages (bug #6573)", async () => {
    let page = 0;
    await mount(async () => {
      page++;
      return { data: [turn(page)], nextCursor: page < 51 ? `c${page}` : null };
    });
    await vi.waitFor(() => expect(button("Save…").disabled).toBe(false));
    expect(request).toHaveBeenCalledTimes(51);
    expect(preview()).toContain("answer 51");
  });

  it.fails("says the chat could not be read when a cursor comes again (bug #6573)", async () => {
    let page = 0;
    await mount(async () => {
      page++;
      return { data: [turn(page)], nextCursor: "again" };
    });
    await vi.waitFor(() => expect(host.querySelector('[role="alert"]')).not.toBeNull());
    expect(request).toHaveBeenCalledTimes(2);
    expect(button("Save…").disabled).toBe(true);
  });
});
