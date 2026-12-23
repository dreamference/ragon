// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { mockPrimary, type Action, type AdminTransport, type NodeInfo, type Result, type Session } from "../../transport";
import { StoragePage } from "./StoragePage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const GB = 1e9;
const node = (id: string): NodeInfo => ({ id, name: id, state: "online" });
const session = { accounts: false } as unknown as Session;
const usage = (models: number): Result => ({ summary: "ok", fields: {
  kinds: { models, caches: 1, logs: 1, indexes: 1, sessions: 1 }, freeBytes: 5 * GB, totalBytes: 1000 * GB } } as Result);

describe("storage page node switch", () => {
  afterEach(() => { document.body.innerHTML = ""; });
  it("drops the clean-up result of the previous node and keeps the new node's usage", async () => {
    const base = mockPrimary();
    let release: () => void = () => {};
    const gate = new Promise<void>(resolve => { release = resolve; });
    const transport: AdminTransport = {
      ...base,
      catalogue: id => [...base.catalogue(id), { id: "storage.clean", area: "storage", label: "Clean up", risk: "change", inputs: {},
        effect: () => "Clean", command: () => "x" } as Action],
      async run(request) {
        if (request.action === "storage.usage") return usage(request.node === "A" ? 111 * GB : 222 * GB);
        await gate;
        return { summary: "freed from A" } as Result;
      },
    };
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const render = (id: string) => act(async () => root.render(<StoragePage node={node(id)} session={session} transport={transport} />));
    await render("A");
    expect(host.textContent).toContain("111.0 GB");
    const click = (label: string) => act(async () => {
      [...host.querySelectorAll("button")].find(b => b.textContent === label)!.click();
    });
    await click("Clear caches");
    await act(async () => { host.querySelector<HTMLButtonElement>(".dialog-buttons button.primary")!.click(); });
    await render("B");
    expect(host.textContent).toContain("222.0 GB");
    await act(async () => { release(); await gate; });
    expect(host.textContent).not.toContain("freed from A");
    expect(host.textContent).toContain("222.0 GB");
    expect(host.textContent).not.toContain("111.0 GB");
    root.unmount();
  });

  it("reports a finished clean-up as done when only the usage re-read fails", async () => {
    const base = mockPrimary();
    let reads = 0;
    const transport: AdminTransport = {
      ...base,
      catalogue: id => [...base.catalogue(id), { id: "storage.clean", area: "storage", label: "Clean up", risk: "change", inputs: {},
        effect: () => "Clean", command: () => "x" } as Action],
      async run(request) {
        if (request.action === "storage.usage") { if (++reads > 1) throw new Error("offline"); return usage(111 * GB); }
        return { summary: "freed 1 GB" } as Result;
      },
    };
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    await act(async () => root.render(<StoragePage node={node("A")} session={session} transport={transport} />));
    await act(async () => { [...host.querySelectorAll("button")].find(b => b.textContent === "Clear caches")!.click(); });
    await act(async () => { host.querySelector<HTMLButtonElement>(".dialog-buttons button.primary")!.click(); });
    expect(host.textContent).toContain("freed 1 GB");
    root.unmount();
  });
});
