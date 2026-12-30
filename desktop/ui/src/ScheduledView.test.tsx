// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";

import { AutomationsPanel } from "./AutomationsPanel";
import { resolveAutomationPermissions } from "./automations";
import { ScheduledView } from "./ScheduledView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterEach(() => {
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
});

// bug #5649
it.fails("Scheduled keeps Automations usable in the browser without Night Shift", async () => {
  window.ragonWindowType = "web";
  const send = vi.fn(async ({ type }: { type: string }) => {
    throw new Error(`the Ragon UI does not send ${type}`);
  });
  window.electronBridge = { sendMessageFromView: send } as unknown as typeof window.electronBridge;
  const fetch = vi.fn(async (path: string) => {
    if (path === "/api/automations") return Response.json({ machine: "fixture", automations: [] });
    if (path === "/api/automations/runs") return Response.json({ runs: [] });
    throw new Error(`Unexpected request: ${path}`);
  });
  vi.stubGlobal("fetch", fetch);
  const notice = vi.fn();
  const host = document.createElement("div");
  const sidebar = document.createElement("div");
  document.body.append(host, sidebar);
  const root = createRoot(host);
  try {
    await act(async () => root.render(
      <ScheduledView projects={["/project"]} defaultProject="/project" seen={null} onSeen={vi.fn()} onClose={vi.fn()}
        sidebar={sidebar} notice={notice}
        automations={<AutomationsPanel projects={["/project"]} defaultProject="/project"
          permissions={async () => resolveAutomationPermissions({})} onOpenRun={vi.fn()} notice={notice} />} />,
    ));
    const control = [...host.querySelectorAll("button")].find((button) => button.textContent === "New automation");
    expect(control).toBeDefined();
    await act(async () => control!.click());
    expect(host.querySelector(".automation-form-card")).not.toBeNull();
    expect(send.mock.calls.map(([message]) => message.type).filter((type) => type.startsWith("night/"))).toEqual([]);
    expect(notice).not.toHaveBeenCalled();
    expect(host.textContent).toContain("Night Shift is available in the desktop app.");
    expect(host.textContent + sidebar.textContent).not.toMatch(/New task|Run now|Nothing is queued/);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    sidebar.remove();
  }
});
