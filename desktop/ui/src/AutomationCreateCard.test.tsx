// @vitest-environment happy-dom
// Unit tests for AutomationCreateCard: invalid request, summary rendering, confirm and decline.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AutomationCreateCard, type AutomationCreateCardProps } from "./AutomationCreateCard";
import * as bridge from "./bridge";

vi.mock("./bridge", () => ({ automations: { request: vi.fn(), notRunHere: vi.fn() } }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const request = vi.mocked(bridge.automations.request);
const validArgs = { mode: "create", name: "Nightly check", prompt: "Summarize the build.", rrule: "FREQ=DAILY;BYHOUR=2;BYMINUTE=0" };

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  request.mockReset();
  vi.mocked(bridge.automations.notRunHere).mockReset().mockResolvedValue(null);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function renderCard(args: unknown, onAnswer: (r: unknown) => void = vi.fn(), extra: Partial<AutomationCreateCardProps> = {}) {
  const props: AutomationCreateCardProps = {
    params: { threadId: "thread-1", arguments: args },
    defaultCwd: "/work/project",
    airgappedOn: false,
    userConfig: null,
    requirements: null,
    onAnswer,
    ...extra,
  };
  act(() => root.render(<AutomationCreateCard {...props} />));
}

function button(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((b) => b.textContent?.includes(label));
  if (!found) throw new Error(`no button ${label}`);
  return found;
}

describe("AutomationCreateCard", () => {
  it("shows an invalid request and dismisses with a failure reply", () => {
    const onAnswer = vi.fn();
    renderCard("not an object", onAnswer);
    expect(host.textContent).toContain("Invalid automation request");
    expect(host.querySelector(".warn")?.textContent).toContain("JSON object");
    act(() => button("Dismiss").click());
    expect(onAnswer).toHaveBeenCalledWith(expect.objectContaining({ success: false }));
  });

  it("rejects a non-create operation", () => {
    renderCard({ mode: "view" });
    expect(host.textContent).toContain("unexpected automation operation");
  });

  // Bug #2655: the same promise as on the Scheduled page.
  it("shows no permission before the configuration and the requirements are known", () => {
    for (const extra of [{ requirements: undefined, userConfig: {} }, { requirements: null, userConfig: null }]) {
      renderCard(validArgs, vi.fn(), extra);
      expect(host.textContent).toContain("Permissions: not known yet");
      expect(host.textContent).not.toContain("never");
    }
    renderCard(validArgs, vi.fn(), { requirements: null, userConfig: {} });
    expect(host.textContent).toContain("approval never");
  });

  it("renders the name, schedule, projects and prompt", () => {
    renderCard(validArgs);
    expect(host.textContent).toContain("Create scheduled automation?");
    expect(host.textContent).toContain("Nightly check");
    expect(host.querySelector("code")?.textContent).toContain("FREQ=DAILY");
    expect(host.textContent).toContain("Projects: /work/project");
    expect(host.querySelector("pre")?.textContent).toBe("Summarize the build.");
    expect(host.textContent).toContain("Permissions:");
  });

  it("declines with a failure reply and never calls the bridge", () => {
    const onAnswer = vi.fn();
    renderCard(validArgs, onAnswer);
    act(() => button("Decline").click());
    expect(onAnswer).toHaveBeenCalledWith(expect.objectContaining({ success: false }));
    expect(request).not.toHaveBeenCalled();
  });

  it("offers no save where nothing would run it, and tells the agent why (#1296)", async () => {
    vi.mocked(bridge.automations.notRunHere).mockResolvedValue("Scheduled automations run on Linux only.");
    const onAnswer = vi.fn();
    renderCard(validArgs, onAnswer);
    await act(async () => {});
    expect(host.querySelector("[role=alert]")?.textContent).toContain("run on Linux only");
    expect([...host.querySelectorAll("button")].map((entry) => entry.textContent)).toEqual(["Dismiss"]);
    act(() => button("Dismiss").click());
    expect(JSON.stringify(onAnswer.mock.calls)).toContain("not saved. Scheduled automations run on Linux only.");
    expect(onAnswer).toHaveBeenCalledWith(expect.objectContaining({ success: false }));
    expect(request).not.toHaveBeenCalled();
  });

  it("confirms by posting the request and answering with success", async () => {
    request.mockResolvedValue({ id: "auto-1" });
    const onAnswer = vi.fn();
    renderCard(validArgs, onAnswer);
    await act(async () => button("Create automation").click());
    expect(request).toHaveBeenCalledTimes(1);
    expect(onAnswer).toHaveBeenCalledWith(expect.objectContaining({ success: true }));
  });

  it("shows the error and re-enables the buttons when the request fails", async () => {
    request.mockRejectedValue(new Error("write refused"));
    const onAnswer = vi.fn();
    renderCard(validArgs, onAnswer);
    await act(async () => button("Create automation").click());
    expect(host.querySelector("[role=alert]")?.textContent).toBe("write refused");
    expect(button("Create automation").disabled).toBe(false);
    expect(onAnswer).not.toHaveBeenCalled();
  });
});
