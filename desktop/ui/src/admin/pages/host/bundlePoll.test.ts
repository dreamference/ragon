// @vitest-environment happy-dom
// A support bundle whose status could not be read must not leave "Make a support bundle" disabled for good.
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { mockPrimary, type Action, type AdminTransport, type Result, type Session } from "../../transport";
import { hostText } from "./english";
import { HostPage } from "./HostPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

describe("host support bundle", () => {
  it("lets the administrator start again after the status read failed", async () => {
    const base = mockPrimary();
    const node = base.nodes[0];
    let reads = 0;
    const action = (id: string) => ({ id, area: "host", label: id, risk: "read", inputs: {}, effect: () => id, command: () => id }) as Action;
    const jobStatus = vi.fn<NonNullable<AdminTransport["jobStatus"]>>(async id => {
      reads += 1;
      if (reads > 1) throw new Error("unreadable");
      return { id, node: node.id, state: "running", fileName: null, byteSize: null, downloadOnly: true };
    });
    const fleet: AdminTransport = {
      ...base,
      catalogue: () => [action("host.check"), action("diag.bundle")],
      run: request => Promise.resolve(request.action === "diag.bundle"
        ? { summary: "", job: "job-1" } as Result : { summary: "", fields: { checks: [] } } as Result),
      jobStatus,
    };
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    try {
      await act(async () => { root.render(h(HostPage, { node, session, transport: fleet, openJob: () => {}, saveBundle: () => {} })); });
      const make = () => [...host.querySelectorAll("button")].find(item => item.textContent === hostText.makeBundle)!;
      await act(async () => { make().click(); });
      await act(async () => {
        await vi.waitFor(() => expect(jobStatus.mock.settledResults[1]?.type).toBe("rejected"), { timeout: 10_000 });
      });
      expect(host.textContent).toContain(hostText.bundleFailed);
      expect(make().disabled).toBe(false);
    } finally {
      act(() => root.unmount());
      host.remove();
    }
  }, 15_000);
});
