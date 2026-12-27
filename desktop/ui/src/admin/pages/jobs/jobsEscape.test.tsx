// @vitest-environment happy-dom
// Escape in the job drawer (tracker 3612), through the Admin shell and the app's own transport; the node is the stand-in.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { loadAdminLocale } from "../../../i18n";
import { AdminLayout } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const JOB = "0123456789abcdef";
const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "ana", role: "admin", apiKey: false };

describe("Escape in the job drawer", () => {
  let root: Root | undefined;
  beforeAll(() => loadAdminLocale("en"));
  afterEach(() => {
    act(() => root?.unmount());
    document.body.innerHTML = "";
    window.history.replaceState(null, "", window.location.pathname);
  });

  const find = (id: string) => document.body.querySelector<HTMLElement>(`[data-admin-control="${id}"]`);
  const click = (id: string) => act(async () => { find(id)!.click(); });
  const escape = () => act(async () => {
    find("job-log")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });

  async function openFailedJob() {
    const sent: string[] = [];
    const transport = await connectAdmin(async message => {
      sent.push(String(message.type));
      const operation = { id: JOB, node: "primary", action: "services.restart", inputs: {}, state: "failed",
        submittedAt: "2026-12-16T09:00:00Z", startedAt: "2026-12-16T09:00:01Z", endedAt: "2026-12-16T09:00:02Z" };
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
      if (message.type === "admin/catalogue") return { status: 200, body: { messages: { "admin/v1/operations": {} }, actions: { "services.restart": { risk: "risky" } } } };
      if (message.type === "admin/v1/operations") return { status: 200, body: { items: [operation], nextPageToken: null } };
      if (message.type === "admin/v1/operation") return { status: 200, body: operation };
      if (message.type === "admin/v1/operationLog") return { status: 200, body: { items: [], nextPageToken: null } };
      return { status: 404, body: {} };
    }, true);
    const host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    await act(async () => { root!.render(h(AdminLayout, { session, transport, modes: null, phone: false, initialArea: "jobs" })); });
    await vi.waitFor(() => expect(find(`job-open-${JOB}`)).not.toBeNull());
    await click(`job-open-${JOB}`);
    await vi.waitFor(() => expect(find("job-retry")).not.toBeNull());
    return sent;
  }

  it("closes the drawer", async () => {
    await openFailedJob();
    await escape();
    expect(find("job-drawer-close")).toBeNull();
  });

  it("leaves the drawer while a retry waits for its confirmation", async () => {
    const sent = await openFailedJob();
    await click("job-retry");
    expect(document.body.querySelectorAll("dialog")).toHaveLength(2);
    await escape();
    expect(find("job-drawer-close")).not.toBeNull();
    expect(document.body.querySelectorAll("dialog")).toHaveLength(2);
    expect(sent).not.toContain("admin/run");
  });
});
