// @vitest-environment happy-dom
// First-run setup through the whole Admin shell: the real offer, wizard, Settings entry, handlers and
// browser storage, with only the node behind the transport stood in for. A "restart" unmounts the
// page and mounts a new one over the same storage, as a reload does.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { AdminShell } from "../../AdminShell";
import { navigateAdmin } from "../../navigation";
import { mockPrimary, type Session } from "../../transport";
import { firstRunText as t } from "./english";
import { FIRST_RUN_STEPS } from "./firstRun";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "admin1", role: "admin", apiKey: false };
// The mock primary, without its preview mark: a preview never offers setup.
const transport = { ...mockPrimary(), preview: false };

let host: HTMLDivElement;
let root: Root;

function open(): void {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  act(() => root.render(h(AdminShell, { session, transport, modes: null })));
}
function close(): void {
  act(() => root.unmount());
  host.remove();
}
function restart(): void {
  close();
  window.history.replaceState(null, "", "/");
  open();
}

const control = (name: string): HTMLElement | null => host.querySelector(`[data-admin-control="${name}"]`);
function press(name: string): void {
  const element = control(name);
  expect(element, `control ${name}`).not.toBeNull();
  act(() => element!.click());
}
const progress = (): string | undefined =>
  [...host.querySelectorAll(".admin-first-run [role=status]")].map(node => node.textContent ?? "")[0];
const stepRows = (): string[] => [...host.querySelectorAll(".admin-first-run-steps li")].map(node => node.textContent ?? "");
const offered = (): boolean => control("first-run.start") !== null;
const wizardOpen = (): boolean => host.querySelector(".admin-first-run") !== null;
const total = FIRST_RUN_STEPS.length;

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  open();
});
afterEach(() => close());

describe("first-run setup through the Admin shell", () => {
  it("resumes a postponed setup after a restart, finishes, and stops offering it", () => {
    expect(offered()).toBe(true);
    press("first-run.start");
    press("first-run.next"); // account: done
    press("first-run.skip"); // host: postponed
    expect(progress()).toBe(t.progress(3, total));

    restart();
    expect(offered()).toBe(true); // postponed, not finished: still offered
    press("first-run.start");
    expect(progress()).toBe(t.progress(3, total));
    expect(stepRows()[0]).toContain(t.done);
    expect(stepRows()[1]).toContain(t.skipped);

    while (control("first-run.next")) press("first-run.next");
    press("first-run.finish");
    expect(wizardOpen()).toBe(false);
    expect(offered()).toBe(false);

    restart();
    expect(offered()).toBe(false);
    expect(wizardOpen()).toBe(false);
  });

  it("keeps Not now after a restart and reopens from Settings at the first step not done", () => {
    press("first-run.start");
    press("first-run.next"); // account: done
    press("first-run.skip"); // host: skipped
    press("first-run.dismiss"); // Skip setup
    expect(wizardOpen()).toBe(false);

    restart();
    expect(offered()).toBe(false);
    act(() => navigateAdmin({ area: "settings" }));
    press("first-run.reopen");
    expect(wizardOpen()).toBe(true);
    expect(progress()).toBe(t.progress(2, total));
    expect(stepRows()[0]).toContain(t.done);
  });

  it("does not offer setup again after Not now on the offer", () => {
    press("first-run.later");
    expect(offered()).toBe(false);
    restart();
    expect(offered()).toBe(false);
  });
});
