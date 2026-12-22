// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SyncedView, useSynced } from "./SyncedView";
import type { SyncStatus, SyncedThread } from "./sync";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const never = () => new Promise<Response>(() => {});
const reply = (body: unknown, status = 200) => Promise.resolve(new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } }));

const thread = (over: Partial<SyncedThread>): SyncedThread => ({
  thread: "t1", owner: "laptop", owner_name: "Laptop", title: "Fix the build", archived: false, cwd: "/home/u/proj", source: null,
  created: 1, updated: 100, fork_of: null, ...over,
});
const status = (scope: "control" | "watch"): SyncStatus => ({
  enabled: true, cursor: 7, this_device: "desk", caller: { device: "desk", agent: false, scope }, devices: [],
});

let calls: { url: string; init?: RequestInit }[];
let threads: SyncedThread[];

/** A stand-in hub: the long polls (manifest, live after the first read) never answer. */
function install(sync: { enabled: boolean; status?: SyncStatus | null }): void {
  calls = [];
  vi.stubGlobal("fetch", (input: string, init?: RequestInit) => {
    calls.push({ url: input, init });
    if (input === "/api/sync") return reply({ enabled: sync.enabled });
    if (input === "/api/sync/status") return sync.status ? reply(sync.status) : reply({ error: "off" }, 404);
    if (input === "/api/sync/threads") return reply({ cursor: 7, this_device: "desk", threads });
    if (input.startsWith("/api/sync/threads/") && input.endsWith("/meta")) return reply({});
    if (input.startsWith("/api/sync/threads/") && input.endsWith("/delete")) return reply({});
    if (input.startsWith("/api/sync/threads/")) return reply({ thread: threads[0], items: [{ kind: "user", text: "hello there" }] });
    if (input.startsWith("/api/sync/live/")) {
      return input.includes("after=0&wait=0")
        ? reply({ events: [], next: 1, online: true, running: false, owner: "laptop", owner_name: "Laptop", last_seen: 0, pending: [], queued: [], models: [], reset: false })
        : never();
    }
    return never();
  });
}

describe("SyncedView and useSynced", () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    threads = [thread({}), thread({ thread: "t2", title: "Old chat", archived: true }), thread({ thread: "t3", owner: "desk", owner_name: "Desk", title: "Mine" })];
    host = document.createElement("div");
    document.body.appendChild(host);
    root = createRoot(host);
  });
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  const buttonNamed = (text: string) => [...host.querySelectorAll("button")].find((button) => button.textContent === text);
  const mountView = async (scope: "control" | "watch") => {
    await act(async () => { root.render(<SyncedView status={status(scope)} onClose={() => {}} onChanged={() => {}} notice={() => {}} />); });
  };

  function Probe(props: { enabled: boolean; out: { current: ReturnType<typeof useSynced> | null } }) {
    props.out.current = useSynced(props.enabled);
    return null;
  }

  it("useSynced asks nothing while disabled", async () => {
    install({ enabled: true, status: status("control") });
    const out = { current: null as ReturnType<typeof useSynced> | null };
    await act(async () => { root.render(<Probe enabled={false} out={out} />); });
    expect(calls).toEqual([]);
    expect(out.current?.status).toBeNull();
  });

  it("useSynced never requests /api/sync/status when the hub is off", async () => {
    install({ enabled: false });
    const out = { current: null as ReturnType<typeof useSynced> | null };
    await act(async () => { root.render(<Probe enabled={true} out={out} />); });
    expect(calls.map((call) => call.url)).toEqual(["/api/sync"]);
    expect(out.current?.status).toBeNull();
    expect(out.current?.count).toBe(0);
  });

  it("useSynced reads the status and counts the unarchived threads of other devices", async () => {
    install({ enabled: true, status: status("control") });
    const out = { current: null as ReturnType<typeof useSynced> | null };
    await act(async () => { root.render(<Probe enabled={true} out={out} />); });
    expect(out.current?.status?.cursor).toBe(7);
    expect(out.current?.count).toBe(1);
  });

  it("lists other devices' chats only, archived ones behind the checkbox", async () => {
    install({ enabled: true });
    await mountView("control");
    expect(host.textContent).toContain("On Laptop");
    expect(host.textContent).toContain("Fix the build");
    expect(host.textContent).not.toContain("Old chat");
    expect(host.textContent).not.toContain("Mine");
    await act(async () => { host.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click(); });
    expect(host.textContent).toContain("Old chat");
    expect(host.textContent).not.toContain("Fix the build");
    expect(buttonNamed("Unarchive")).toBeDefined();
  });

  it("a watch-only device sees no Archive or Delete", async () => {
    install({ enabled: true });
    await mountView("watch");
    expect(host.textContent).toContain("Fix the build");
    expect(buttonNamed("Archive")).toBeUndefined();
    expect(buttonNamed("Delete")).toBeUndefined();
    expect(host.textContent).toContain("may watch them, not answer or change them");
  });

  it("Archive posts the flag; Delete asks first and posts only when confirmed", async () => {
    install({ enabled: true });
    await mountView("control");
    await act(async () => { buttonNamed("Archive")!.click(); });
    const archive = calls.find((call) => call.url.endsWith("/meta"))!;
    expect(archive.url).toBe("/api/sync/threads/t1/meta");
    expect(JSON.parse(String(archive.init?.body))).toEqual({ archived: true });

    const confirm = vi.fn(() => false);
    vi.stubGlobal("confirm", confirm);
    window.confirm = confirm;
    await act(async () => { buttonNamed("Delete")!.click(); });
    expect(confirm).toHaveBeenCalledOnce();
    expect(calls.some((call) => call.url.endsWith("/delete"))).toBe(false);
    confirm.mockReturnValue(true as never);
    await act(async () => { buttonNamed("Delete")!.click(); });
    expect(calls.some((call) => call.url === "/api/sync/threads/t1/delete")).toBe(true);
  });

  it("opens a chat to read it, shows the owner banner, and closes it on a second click", async () => {
    install({ enabled: true });
    await mountView("control");
    const title = buttonNamed("Fix the build")!;
    await act(async () => { title.click(); });
    expect(title.getAttribute("aria-expanded")).toBe("true");
    expect(host.textContent).toContain("hello there");
    expect(host.querySelector('textarea[aria-label="Message to Laptop"]')).not.toBeNull();
    await act(async () => { title.click(); });
    expect(host.textContent).not.toContain("hello there");
  });

  it("the Send button needs words, and a watch device has no composer", async () => {
    install({ enabled: true });
    await mountView("control");
    await act(async () => { buttonNamed("Fix the build")!.click(); });
    expect(buttonNamed("Send")!.disabled).toBe(true);
    act(() => root.unmount());
    root = createRoot(host);
    install({ enabled: true });
    await mountView("watch");
    await act(async () => { buttonNamed("Fix the build")!.click(); });
    expect(host.querySelector("textarea")).toBeNull();
    expect(buttonNamed("Send")).toBeUndefined();
  });
});
