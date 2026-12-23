// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { mockPrimary, type Action, type AdminTransport, type NodeInfo, type Result, type Session } from "../../transport";
import { SigninSection } from "./SigninPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const node: NodeInfo = { id: "A", name: "A", state: "online" };
const session = { accounts: false, role: "admin" } as unknown as Session;
const show = { mode: "optional", revision: 1, active: null, staged: null, lastTest: null };
const action = (id: string): Action => ({ id, area: "accounts", label: id, risk: "change", inputs: {}, effect: () => id, command: () => id } as Action);

function setup(run: (reads: number) => Promise<Result>, failShowAfterFirst = false) {
  const base = mockPrimary();
  let shows = 0;
  const transport: AdminTransport = {
    ...base,
    catalogue: id => [...base.catalogue(id), action("node.sso.show"), action("node.sso.approve")],
    async read(_node, id) {
      if (id === "node.sso.show") { if (failShowAfterFirst && ++shows > 1) throw new Error("offline"); return show; }
      throw new Error("absent");
    },
    async run() { return run(0); },
  };
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  return { host, root, transport };
}

async function approve(host: HTMLElement) {
  await act(async () => { [...host.querySelectorAll("button")].find(b => b.textContent === "Approve discovered endpoints" || b.getAttribute("data-ask-id") === "node.sso.approve")!.click(); });
  await act(async () => { host.querySelector<HTMLButtonElement>(".dialog-buttons button.primary")!.click(); });
}

describe("sign-in section answers", () => {
  afterEach(() => { document.body.innerHTML = ""; });
  it("says a refused change did not happen, as an alert", async () => {
    const { host, root, transport } = setup(async () => ({ ok: false, summary: "refused: nothing staged" } as Result));
    await act(async () => root.render(<SigninSection node={node} session={session} transport={transport} openJob={() => {}} />));
    await approve(host);
    const alert = host.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain("refused: nothing staged");
    expect(host.querySelector('[role="status"]')?.textContent ?? "").not.toContain("refused: nothing staged");
    root.unmount();
  });
  it("keeps the done message when only the re-read fails", async () => {
    const { host, root, transport } = setup(async () => ({ summary: "approved" } as Result), true);
    await act(async () => root.render(<SigninSection node={node} session={session} transport={transport} openJob={() => {}} />));
    await approve(host);
    expect(host.textContent).toContain("approved");
    expect(host.querySelector('[role="alert"]')).toBeNull();
    root.unmount();
  });
});
