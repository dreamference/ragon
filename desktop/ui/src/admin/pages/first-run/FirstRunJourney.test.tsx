// @vitest-environment happy-dom
// First-run setup through the whole Admin shell: the real offer, wizard, Settings entry, handlers and
// browser storage, with only the node behind the transport stood in for. A "restart" unmounts the
// page and mounts a new one over the same storage, as a reload does.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { AdminShell } from "../../AdminShell";
import { areas } from "../../english";
import { adminLocation, navigateAdmin, readAdminRoute } from "../../navigation";
import { mockPrimary, type Session } from "../../transport";
import { firstRunText as t } from "./english";
import { browserStore, FIRST_RUN_STEPS, loadState } from "./firstRun";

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
const currentRows = (): string[] =>
  [...host.querySelectorAll('.admin-first-run-steps li[aria-current="step"]')].map(node => node.textContent ?? "");
const saved = () => loadState(browserStore(), transport.primary);
const offered = (): boolean => control("first-run.start") !== null;
const wizardOpen = (): boolean => host.querySelector(".admin-first-run") !== null;
const total = FIRST_RUN_STEPS.length;
const primaryName = transport.nodes.find(node => node.id === transport.primary)!.name;

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  open();
});
afterEach(() => close());

/** Presses Continue until `there`, at most once a step: a loop without an end hangs vitest (#3992). */
function nextUntil(there: () => boolean): void {
  for (let pressed = 0; pressed < total && !there(); pressed += 1) press("first-run.next");
  expect(there(), "Continue no longer advances").toBe(true);
}

describe("first-run setup through the Admin shell", () => {
  it("fails, and does not hang, when Continue stops advancing (#3992)", () => {
    press("first-run.start");
    host.addEventListener("click", (event) => event.stopPropagation(), true);
    expect(() => nextUntil(() => !control("first-run.next"))).toThrow("Continue no longer advances");
  });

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

    nextUntil(() => !control("first-run.next"));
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

  it("goes Back one step at a time to the first, keeping every mark and the resume point", () => {
    press("first-run.start");
    expect(control("first-run.back")).toBeNull(); // nothing before the first step
    // Odd steps are postponed, even ones continued, so a lost or changed mark shows.
    FIRST_RUN_STEPS.slice(0, -1).forEach((_, index) => press(index % 2 ? "first-run.skip" : "first-run.next"));
    const marks = saved()!.marks;
    expect(Object.keys(marks)).toHaveLength(total - 1);
    expect(marks.account).toBe("done");
    expect(marks.host).toBe("skipped");
    const rows = stepRows();

    for (let index = total - 2; index >= 0; index -= 1) {
      press("first-run.back");
      const { id } = FIRST_RUN_STEPS[index];
      expect(progress()).toBe(t.progress(index + 1, total));
      expect(host.querySelector(".admin-first-run h2")?.textContent).toContain(t.steps[id]);
      expect(host.querySelector(".admin-first-run")?.textContent).toContain(t.hints[id]);
      expect(currentRows()).toEqual([rows[index]]);
      expect(stepRows()).toEqual(rows);
      expect(saved()).toEqual({ step: index, marks, finished: false });
    }
    expect(control("first-run.back")).toBeNull();

    press("first-run.next");
    press("first-run.next");
    press("first-run.back");
    restart();
    press("first-run.start");
    expect(progress()).toBe(t.progress(2, total)); // Back is where a restart resumes
  });

  it("shows how to go on for the role that is chosen, and only for that one", () => {
    press("first-run.start");
    nextUntil(() => FIRST_RUN_STEPS[saved()?.step ?? 0].id === "role");
    const radio = (name: string) => control(`first-run.role.${name}`) as HTMLInputElement;
    const body = () => host.querySelector(".admin-first-run")!.textContent!;
    const primaryText = t.primaryNow(primaryName);
    const expectRole = (role: "primary" | "secondary") => {
      expect(radio("primary").checked).toBe(role === "primary");
      expect(radio("secondary").checked).toBe(role === "secondary");
      expect(body().includes(primaryText)).toBe(role === "primary");
      expect(body().includes(t.secondaryHow)).toBe(role === "secondary");
    };
    expect(radio("primary").closest("label")!.textContent).toBe(t.primaryChoice);
    expect(radio("secondary").closest("label")!.textContent).toBe(t.secondaryChoice);
    expectRole("primary");
    press("first-run.role.secondary");
    expectRole("secondary");
    press("first-run.role.primary");
    expectRole("primary");
  });

  // Written out here: read from the wizard's own table, a wrong area there would move the expectation with it.
  const later = [
    { id: "account", area: "accounts" },
    { id: "host", area: "host" },
    { id: "model", area: "models" },
    { id: "role", area: "nodes" },
    { id: "remote", area: "remote" },
    { id: "bridge", area: "messengers" },
  ] as const;
  it.each(later)("opens $area from the final check for the postponed $id step and ends setup", async ({ id, area }) => {
    press("first-run.start");
    later.forEach(() => press("first-run.skip"));
    const openers = [...host.querySelectorAll<HTMLElement>('[data-admin-control^="first-run.open."]')];
    expect(openers.map(button => button.dataset.adminControl)).toEqual(later.map(step => `first-run.open.${step.area}`));
    const opener = control(`first-run.open.${area}`)!;
    expect(opener.textContent).toBe(t.openArea(areas[area]));
    expect(opener.closest("li")!.textContent).toContain(t.steps[id]);

    await act(async () => opener.click());
    expect(wizardOpen()).toBe(false);
    expect(readAdminRoute(adminLocation())).toEqual({ area, target: transport.primary });
    expect(control(`area-${area}`)?.getAttribute("aria-current")).toBe("page");
    expect(host.querySelector("main h1")?.textContent).toBe(`${areas[area]} on ${primaryName}`);
    expect(saved()?.finished).toBe(true);
    expect(saved()?.marks.check).toBe("done");
    expect(saved()?.marks[id]).toBe("skipped"); // opening the area does not do the step

    restart();
    expect(offered()).toBe(false);
  });
});
