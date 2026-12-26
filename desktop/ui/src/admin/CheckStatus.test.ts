// @vitest-environment happy-dom
import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { vi } from "vitest";
import { CheckStatus, updateCheck, type CheckedValue } from "./CheckStatus";
import { checkText } from "./english";
import { serverControlPort } from "./pages/server/ServerPage";
import { AdminPage } from "./AdminShell";
import { mockPrimary, type AdminTransport, type NodeInfo, type Session } from "./transport";

const checkMarkup = (check: CheckedValue<unknown>) => renderToStaticMarkup(
  h(CheckStatus, { check, id: "server-summary", retry: () => {}, stale: true }),
);

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("Admin check status", () => {
  it("reports an initial attempt, and stamps only a successful read", () => {
    const start = updateCheck({ phase: "idle" }, { kind: "start", mode: "background" });
    expect(checkMarkup(start)).toContain(checkText.pending);
    expect(checkMarkup(start)).toContain(checkText.never);
    const complete = updateCheck(start, { kind: "accepted", value: { port: 3100 }, at: 1000 });
    expect(checkMarkup(complete)).toContain('dateTime="1970-01-01T00:00:01.000Z"');
    expect(checkMarkup(complete)).toContain(checkText.complete);
  });

  it("keeps a successful Server check and port steady through a background poll", () => {
    const complete: CheckedValue<Record<string, unknown>> = {
      phase: "complete", value: { port: 3100 }, lastSuccess: 1000,
    };
    const refreshing = updateCheck(complete, { kind: "start", mode: "background" });
    expect(refreshing).toBe(complete);
    expect(checkMarkup(refreshing)).not.toContain(checkText.stale);
    expect(serverControlPort(refreshing)).toBe(3100);
    const refreshed = updateCheck(refreshing, { kind: "accepted", value: { port: 3200 }, at: 2000 });
    expect(refreshed.lastSuccess).toBe(2000);
    expect(serverControlPort(refreshed)).toBe(3200);
  });

  it("keeps an unsuccessful Server poll failed without resurrecting its stale port", () => {
    const complete: CheckedValue<Record<string, unknown>> = {
      phase: "complete", value: { port: 3100 }, lastSuccess: 1000,
    };
    const failed = updateCheck(complete, { kind: "failed" });
    const polling = updateCheck(failed, { kind: "start", mode: "background" });
    expect(polling).toBe(failed);
    expect(checkMarkup(polling)).toMatch(/role="alert"/);
    expect(checkMarkup(polling)).toContain(checkText.stale);
    expect(checkMarkup(polling)).toContain('data-admin-control="retry-server-summary"');
    expect(checkMarkup(polling)).toContain('dateTime="1970-01-01T00:00:01.000Z"');
    expect(serverControlPort(polling)).toBeUndefined();

    const retry = updateCheck(polling, { kind: "start", mode: "interactive" });
    expect(checkMarkup(retry)).toContain(checkText.pending);
    expect(checkMarkup(retry)).not.toContain(checkText.stale);
    expect(retry.lastSuccess).toBe(1000);
    expect(serverControlPort(retry)).toBeUndefined();
    expect(serverControlPort(updateCheck(retry, { kind: "accepted", value: { port: 3200 }, at: 2000 }))).toBe(3200);
  });

  it("re-checks the server after the administrator clicks retry on a failed check", async () => {
    const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "admin1", role: "admin", apiKey: false };
    const node: NodeInfo = { id: "primary", name: "Primary", state: "online" };
    let statusFails = true;
    const read = vi.fn(async (_node: string, action: string, args: Record<string, string | number | boolean>) => {
      if (action === "server.logs") return { events: ["start"] };
      if (action === "status") {
        if (statusFails) throw new Error("down");
        return { port: 8000, health: "ok", sessions: 0, holders: [],
          tokens_per_sec: 0, mem_available_bytes: 24 * 2 ** 30, kv_pages_free: 256, kv_pages_total: 1024, queue: 0 };
      }
      return mockPrimary().read(node.id, action, args);
    });
    const transport: AdminTransport = { ...mockPrimary(), nodes: [node], primary: "primary", read };
    const host = document.createElement("div");
    document.body.append(host);
    const root: Root = createRoot(host);
    try {
      const page = h(AdminPage, {
        area: "server", node, session: admin, transport, openJob: () => {},
      });
      await act(async () => { root.render(page); });
      const check = () => host.querySelector('[data-admin-check="server-summary"]')!;
      const retryButton = () => host.querySelector<HTMLButtonElement>('[data-admin-control="retry-server-summary"]')!;
      await act(async () => { await Promise.resolve(); });
      expect(check().getAttribute("data-admin-state")).toBe("failed");
      expect(check().querySelector('p[role="alert"]')!.textContent).toBe(checkText.failed);
      const initial = read.mock.calls.length;
      statusFails = false;
      await act(async () => { retryButton().click(); await Promise.resolve(); });
      expect(read.mock.calls.length).toBeGreaterThan(initial);
      const retried = read.mock.calls.slice(initial);
      expect(retried.every(([target, action]) => target === "primary" && action === "status")).toBe(true);
      expect(check().getAttribute("data-admin-state")).toBe("complete");
      expect(check().querySelector('p[role="status"]')!.textContent).toBe(checkText.complete);
    } finally {
      await act(async () => root.unmount());
      host.remove();
    }
  });
});
