// @vitest-environment happy-dom
// N4: the SWE-bench smoke button asks for confirmation before anything starts, with no model server around.
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { DeveloperPage } from "./pages/developer/DeveloperPage";
import { mockPrimary, type Session } from "./transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

describe("Developer SWE-bench smoke (N4)", () => {
  it("opens the confirmation on click and starts nothing", async () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const started: unknown[] = [];
    const spy = { ...transport, run: async (...args: unknown[]) => { if ((args[0] as { action: string }).action !== "swe-bench.status") started.push(args); return (transport.run as (...a: unknown[]) => unknown)(...args); } } as typeof transport;
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    await act(async () => { root.render(h(DeveloperPage, { node, session: admin, transport: spy, openJob: () => {} })); });
    host.querySelectorAll("details:not([open]) summary").forEach(s => (s as HTMLElement).click());
    await act(async () => {});
    const button = host.querySelector<HTMLButtonElement>('[data-admin-control="swe-bench.smoke"]');
    expect(button).not.toBeNull();
    await act(async () => { button!.click(); });
    await act(async () => {});
    expect(started).toEqual([]);
    expect(host.querySelector("dialog")).not.toBeNull();
  });
});
