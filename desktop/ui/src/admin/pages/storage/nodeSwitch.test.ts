// @vitest-environment happy-dom
// Switching to another node must not carry the first node's clean-up answer onto the second node's page.
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { mockPrimary, type Action, type AdminTransport, type Result, type Session } from "../../transport";
import { StoragePage } from "./StoragePage";
import { usageKinds } from "./usage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

function transport(): AdminTransport {
  const base = mockPrimary();
  const usage = { ok: true, summary: "", fields: { kinds: Object.fromEntries(usageKinds.map(kind => [kind, 1e9])), freeBytes: 4e11, totalBytes: 1e12 } } as Result;
  return {
    ...base,
    catalogue: node => [...base.catalogue(node), {
      id: "storage.clean", area: "storage", label: "Clean up", risk: "change", inputs: {},
      effect: (target: string) => `Clean on ${target}.`, command: () => "ragon-admin storage clean",
    } as Action],
    run: request => request.action === "storage.usage" ? Promise.resolve(usage)
      : request.action === "storage.clean" ? Promise.resolve({ summary: "Freed 8 GB on the first node." } as Result)
      : base.run(request),
  };
}

describe("storage page node switch", () => {
  it("drops the clean-up answer of the previous node", async () => {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const fleet = transport();
    const first = fleet.nodes[0];
    const second = { ...first, id: "second-node", name: "Second" };
    await act(async () => { root.render(h(StoragePage, { node: first, session, transport: fleet })); });
    await act(async () => { host.querySelector<HTMLButtonElement>("section.admin-storage button")!.click(); });
    const form = document.querySelector("dialog form, [role=dialog] form") as HTMLFormElement;
    await act(async () => { form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    expect(host.textContent).toContain("Freed 8 GB on the first node.");
    await act(async () => { root.render(h(StoragePage, { node: second, session, transport: fleet })); });
    expect(host.textContent).not.toContain("Freed 8 GB on the first node.");
    act(() => root.unmount());
    host.remove();
  });
});
