// @vitest-environment happy-dom
// Unit tests for ImportPanel: detect states, ticking, starting an import, progress/completion and history.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ImportPanel } from "./ImportPanel";
import type { ExternalAgentConfigMigrationItem } from "./protocol/v2/ExternalAgentConfigMigrationItem";
import type { RpcClient } from "./rpc";
import type { Listen } from "./turns";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type Listener = Parameters<Listen>[0];
type Note = Parameters<Listener>[0];

let host: HTMLDivElement;
let root: Root;
let listeners: Listener[];
const notice = vi.fn();
const onImported = vi.fn();

const skills: ExternalAgentConfigMigrationItem = { itemType: "SKILLS", description: "Two skills", cwd: null, details: null };
const plugins: ExternalAgentConfigMigrationItem = { itemType: "PLUGINS", description: "One plugin", cwd: "/work/sample", details: null };

beforeEach(() => {
  listeners = [];
  notice.mockReset();
  onImported.mockReset();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

type Handler = (params: unknown) => unknown;
function fakeClient(handlers: Record<string, Handler>): { client: RpcClient; request: ReturnType<typeof vi.fn> } {
  const request = vi.fn(async (method: string, params: unknown) => handlers[method]?.(params));
  return { client: { request } as unknown as RpcClient, request };
}
const listen: Listen = (listener) => {
  listeners.push(listener);
  return () => { listeners = listeners.filter((entry) => entry !== listener); };
};
async function mount(client: RpcClient, cwd: string | null = null): Promise<void> {
  await act(async () => {
    root.render(<ImportPanel client={client} listen={listen} cwd={cwd} notice={notice} onImported={onImported} />);
  });
}
async function emit(note: unknown): Promise<void> {
  await act(async () => { listeners.forEach((listener) => listener(note as Note)); });
}
function button(label: string): HTMLButtonElement {
  const found = [...host.querySelectorAll("button")].find((entry) => entry.textContent === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
}
const boxes = (): HTMLInputElement[] => [...host.querySelectorAll<HTMLInputElement>("input[type=checkbox]")];

describe("ImportPanel", () => {
  it("shows the home-only empty message, and the project one when a cwd is given", async () => {
    const { client } = fakeClient({ "externalAgentConfig/detect": () => ({ items: [] }) });
    await mount(client);
    expect(host.textContent).toContain("Nothing to import was found in your home folder.");
    await mount(client, "/work/sample");
    expect(host.textContent).toContain("in your home folder or this project");
  });

  it("lists items, ticking all but plugins, with the plugin caveat and scope", async () => {
    const { client, request } = fakeClient({ "externalAgentConfig/detect": () => ({ items: [skills, plugins] }) });
    await mount(client, "/work/sample");
    expect(request).toHaveBeenCalledWith("externalAgentConfig/detect", { includeHome: true, cwds: ["/work/sample"] });
    expect(boxes().map((box) => box.checked)).toEqual([true, false]);
    expect(host.textContent).toContain("for every project");
    expect(host.textContent).toContain("for sample");
    expect(host.textContent).toContain("One plugin Fetched from their marketplaces");
  });

  it("draws each item as a setting row with a switch, its paths short and whole in the tooltip (tracker #977)", async () => {
    const long = "Migrate skills from /srv/people/sample/.other/skills to /srv/people/sample/.ragon/skills";
    const { client } = fakeClient({ "externalAgentConfig/detect": () => ({ items: [{ ...skills, description: long }] }) });
    await mount(client);
    expect(boxes()[0].matches(".import-items .setting-row input.switch")).toBe(true);
    expect(boxes()[0].getAttribute("aria-label")).toBe("Skills for every project");
    expect(host.querySelector(".setting-note")?.textContent).toBe("Migrate skills from .other/skills to .ragon/skills");
    expect(host.querySelector(".setting-note [title]")?.getAttribute("title")).toBe(long);
  });

  it("reports a failed detect through notice and shows the empty state", async () => {
    const { client } = fakeClient({ "externalAgentConfig/detect": () => { throw new Error("offline"); } });
    await mount(client);
    expect(notice).toHaveBeenCalledTimes(1);
    expect(host.textContent).toContain("Nothing to import");
  });

  it("toggles ticks and disables Import when nothing is ticked", async () => {
    const { client } = fakeClient({ "externalAgentConfig/detect": () => ({ items: [skills] }) });
    await mount(client);
    expect(button("Import the ticked items").disabled).toBe(false);
    await act(async () => { boxes()[0].click(); });
    expect(boxes()[0].checked).toBe(false);
    expect(button("Import the ticked items").disabled).toBe(true);
  });

  it("imports the ticked items, shows progress, then results and refreshes on completion", async () => {
    const { client, request } = fakeClient({
      "externalAgentConfig/detect": () => ({ items: [skills] }),
      "externalAgentConfig/import": () => ({ importId: "imp-1" }),
    });
    await mount(client);
    await act(async () => { button("Import the ticked items").click(); });
    expect(request).toHaveBeenCalledWith("externalAgentConfig/import", { migrationItems: [skills], providerId: "ragon_desktop" });
    expect(button("Importing…").disabled).toBe(true);
    const result = { itemType: "SKILLS", successes: [{}, {}], failures: [] };
    await emit({ method: "externalAgentConfig/import/progress", params: { importId: "other", itemTypeResults: [] } });
    expect(host.querySelector(".import-results")).toBeNull();
    await emit({ method: "externalAgentConfig/import/completed", params: { importId: "imp-1", itemTypeResults: [result] } });
    expect(host.querySelector(".import-results")?.textContent).toBe("Skills: 2 imported");
    expect(onImported).toHaveBeenCalledTimes(1);
    expect(button("Import the ticked items").disabled).toBe(false);
    expect(request.mock.calls.filter(([method]) => method === "externalAgentConfig/detect")).toHaveLength(2);
  });

  it("reports a failed import through notice and renders at most ten history lines", async () => {
    const entry = (n: number) => ({ importId: `h${n}`, completedAtMs: "1700000000000", successes: [{}], failures: n === 0 ? [{}] : [] });
    const { client } = fakeClient({
      "externalAgentConfig/detect": () => ({ items: [skills] }),
      "externalAgentConfig/import": () => { throw new Error("refused"); },
      "externalAgentConfig/import/readHistories": () => ({ data: Array.from({ length: 12 }, (_, n) => entry(n)) }),
    });
    await mount(client);
    expect(host.querySelectorAll(".import-history li")).toHaveLength(10);
    expect(host.querySelector(".import-history li")?.textContent).toContain("1 imported, 1 failed");
    const when = new Date(1700000000000);
    expect(host.querySelector(".import-history time")?.textContent).toBe(when.toLocaleDateString(undefined, { dateStyle: "medium" }));
    expect(host.querySelector(".import-history time")?.getAttribute("title")).toBe(when.toLocaleString());
    await act(async () => { button("Import the ticked items").click(); });
    expect(notice).toHaveBeenCalledTimes(1);
    expect(button("Look again").disabled).toBe(false);
  });
});
