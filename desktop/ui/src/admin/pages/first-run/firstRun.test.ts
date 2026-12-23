import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { AdminLayout } from "../../AdminShell";
import { mockPrimary } from "../../transport";
import { FirstRunWizard } from "./FirstRunWizard";
import {
  accountStep, advance, continueMark, dismiss, finish, FIRST_RUN_STEPS, freshState, goBack, leftForLater, loadState, reopen,
  saveState, shouldOffer, stepActions, storageKey, wizardShown, type FirstRunState, type Store,
} from "./firstRun";

const admin = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-admin", role: "admin", apiKey: false } as const;
const ownerAtNode = { reachable: true, accounts: false, local: true, signedIn: false, user: null, role: null, apiKey: false } as const;
const ownerFromLan = { ...ownerAtNode, local: false } as const;

function memoryStore(seed: Record<string, string> = {}): Store & { data: Map<string, string> } {
  const data = new Map(Object.entries(seed));
  return { data, getItem: key => data.get(key) ?? null, setItem: (key, value) => { data.set(key, value); } };
}
const at = (id: string, extra: Partial<FirstRunState> = {}): FirstRunState =>
  ({ ...freshState(), step: FIRST_RUN_STEPS.findIndex(step => step.id === id), ...extra });
function page(state: FirstRunState | null, session: typeof admin | typeof ownerAtNode | typeof ownerFromLan = admin) {
  const transport = mockPrimary();
  const store = memoryStore();
  if (state) saveState(store, transport.primary, state);
  const node = transport.nodes.find(item => item.id === transport.primary)!;
  return render(h(FirstRunWizard, { node, session, transport, store, openJob: () => {}, openArea: () => {}, close: () => {} }));
}

describe("C12a first-run wizard: steps (RQ-33.1)", () => {
  it("has the seven steps of answer 33 in order, remote access and the phone bridge optional", () => {
    expect(FIRST_RUN_STEPS.map(step => step.id)).toEqual(["account", "host", "model", "role", "remote", "bridge", "check"]);
    expect(FIRST_RUN_STEPS.filter(step => step.optional).map(step => step.id)).toEqual(["remote", "bridge"]);
  });

  it("account: an admin who reached Admin is told the first account exists and is offered the second step", () => {
    expect(accountStep(admin)).toEqual({ kind: "exists", user: "sample-admin" });
    const html = page(at("account"));
    expect(html).toContain("The first admin account is sample-admin");
    expect(html).toContain("Step 1 of 7");
  });

  it("account: with accounts off, someone at the node gets the command; the LAN or overlay is refused (T15)", () => {
    expect(accountStep(ownerAtNode)).toEqual({ kind: "atNode" });
    expect(page(at("account"), ownerAtNode)).toContain("ragon-admin node user add &lt;name&gt;");
    expect(accountStep(ownerFromLan)).toEqual({ kind: "refused" });
    expect(accountStep({ ...admin, signedIn: false, user: null })).toEqual({ kind: "refused" });
    const account = FIRST_RUN_STEPS[0];
    const transport = mockPrimary();
    expect(continueMark(transport, transport.primary, account, ownerAtNode)).toBe("skipped");
    expect(continueMark(transport, transport.primary, account, ownerFromLan)).toBe("skipped");
    expect(continueMark(transport, transport.primary, account, admin)).toBe("done");
    const refused = page(at("account"), ownerFromLan);
    expect(refused).toContain("role=\"alert\"");
    expect(refused).toContain("made only at the node itself");
    expect(refused).not.toContain("ragon-admin node user add");
  });

  it("host: runs the host checks and setup through the node's catalogue actions", () => {
    const transport = mockPrimary();
    const step = FIRST_RUN_STEPS[1];
    expect(stepActions(transport, transport.primary, step).actions.map(action => action.id)).toEqual(["host.check", "host.setup"]);
    const html = page(at("host"));
    expect(html).toContain("Host safety checks");
    expect(html).toContain("Do this later in Host.");
  });

  it("model, remote, bridge: a node without the action says so and points at the area", () => {
    const transport = mockPrimary();
    for (const id of ["model", "remote", "bridge"] as const) {
      const step = FIRST_RUN_STEPS.find(item => item.id === id)!;
      expect(stepActions(transport, transport.primary, step).missing).toBe(true);
    }
    expect(page(at("model"))).toContain("This node does not offer this step yet. Do this later in Models.");
    for (const id of ["model", "remote", "bridge"] as const) {
      const step = FIRST_RUN_STEPS.find(item => item.id === id)!;
      expect(continueMark(transport, transport.primary, step, admin)).toBe("skipped");
    }
    const continued = ["account", "host", "model", "role", "remote", "bridge"].reduce(
      state => advance(state, continueMark(transport, transport.primary, FIRST_RUN_STEPS[state.step], admin)), freshState());
    expect(leftForLater(continued).map(step => step.id)).toEqual(["model", "remote", "bridge"]);
    expect(page(at("remote"))).toContain("Remote access (Optional)");
    expect(page(at("bridge"))).toContain("Do this later in Messengers.");
  });

  it("role: primary by default, and the secondary choice explains the join code", () => {
    const html = page(at("role"));
    expect(html).toContain("data-admin-control=\"first-run.role.primary\"");
    expect(html).toContain("is the primary now");
    expect(html).toContain("data-admin-control=\"first-run.role.secondary\"");
  });

  it("check: runs the summary and lists what was left for later with a way to its area", () => {
    const state = at("check", { marks: { account: "done", host: "skipped", model: "done" } });
    const html = page(state);
    expect(html).toContain("Left for later");
    expect(html).toContain("data-admin-control=\"first-run.open.host\"");
    expect(html).not.toContain("data-admin-control=\"first-run.open.models\"");
    expect(html).toContain("data-admin-control=\"first-run.finish\"");
    expect(html).not.toContain("data-admin-control=\"first-run.skip\"");
    expect(leftForLater(state).map(step => step.id)).toEqual(["host", "role", "remote", "bridge"]);
  });
});

describe("C12a first-run wizard: skip and resume", () => {
  it("every step can be skipped, continued or gone back from", () => {
    let state = freshState();
    state = advance(state, "skipped");
    expect(state).toMatchObject({ step: 1, marks: { account: "skipped" } });
    state = advance(state, "done");
    expect(state).toMatchObject({ step: 2, marks: { host: "done" } });
    state = goBack(state);
    expect(state.step).toBe(1);
    for (let i = 0; i < 10; i++) state = advance(state, "skipped");
    expect(state.step).toBe(FIRST_RUN_STEPS.length - 1);
    expect(finish(state)).toMatchObject({ finished: true, marks: { check: "done" } });
  });

  it("resumes where it was left, per primary, and ignores a malformed record", () => {
    const store = memoryStore();
    saveState(store, "primary-a", at("model", { marks: { account: "done" } }));
    expect(loadState(store, "primary-a")).toMatchObject({ step: 2, marks: { account: "done" }, finished: false });
    expect(loadState(store, "primary-b")).toBeNull();
    expect(page(at("model"))).toContain("Step 3 of 7");
    for (const bad of ["{", "null", "{\"step\":99,\"marks\":{},\"finished\":false}", "{\"step\":1,\"marks\":{\"x\":\"done\"},\"finished\":\"no\"}"]) {
      expect(loadState(memoryStore({ [storageKey("p")]: bad }), "p")).toBeNull();
    }
    expect(loadState(memoryStore({ [storageKey("p")]: "{\"step\":1,\"marks\":{\"host\":\"done\",\"evil\":\"done\"},\"finished\":false}" }), "p")!.marks)
      .toEqual({ host: "done" });
  });

  it("is offered until finished or skipped, never in the preview or without storage", () => {
    const store = memoryStore();
    expect(shouldOffer(store, "p", false)).toBe(true);
    expect(shouldOffer(store, "p", true)).toBe(false);
    expect(shouldOffer(null, "p", false)).toBe(false);
    saveState(store, "p", dismiss(at("host", { marks: { account: "done" } })));
    expect(shouldOffer(store, "p", false)).toBe(false);
    expect(loadState(store, "p")!.marks).toEqual({ account: "done" });
  });

  it("reopens from Settings at the first step not done", () => {
    expect(reopen(null)).toMatchObject({ step: 0, finished: false });
    expect(reopen(dismiss(at("model", { marks: { account: "done", host: "done", model: "skipped" } }))))
      .toMatchObject({ step: 2, finished: false });
  });
});

describe("C12a first-run wizard: in the shell", () => {
  const holder = globalThis as { localStorage?: Store };
  afterEach(() => { delete holder.localStorage; });

  it("offers setup on the Dashboard of a primary never set up, without replacing the Dashboard", () => {
    const transport = { ...mockPrimary(), preview: false };
    holder.localStorage = memoryStore();
    const fresh = render(h(AdminLayout, { session: admin, transport, modes: null, phone: false }));
    expect(fresh).toContain("has not been through first-run setup yet");
    expect(fresh).toContain("data-admin-control=\"first-run.start\"");
    expect(fresh).toContain("<h1>Fleet overview</h1>");
    expect(fresh).not.toContain("Step 1 of 7");
    const elsewhere = render(h(AdminLayout, { session: admin, transport, modes: null, phone: false, initialArea: "host" }));
    expect(elsewhere).not.toContain("first-run.start");
    holder.localStorage = memoryStore({ [storageKey(transport.primary)]: JSON.stringify(dismiss(freshState())) });
    const skipped = render(h(AdminLayout, { session: admin, transport, modes: null, phone: false }));
    expect(skipped).not.toContain("first-run.start");
    expect(skipped).toContain("<h1>Fleet overview</h1>");
  });

  it("never offers in the sample preview (the hosts e2e and demo captures)", () => {
    holder.localStorage = memoryStore();
    const html = render(h(AdminLayout, { session: admin, transport: mockPrimary(), modes: null, phone: false }));
    expect(html).not.toContain("first-run.start");
  });

  it("shows the wizard only in the area it was opened from, so choosing another area closes it", () => {
    expect(wizardShown(null, "dashboard", "p", "p")).toBe(false);
    expect(wizardShown("dashboard", "dashboard", "p", "p")).toBe(true);
    expect(wizardShown("dashboard", "host", "p", "p")).toBe(false);
    expect(wizardShown("settings", "settings", "p", "p")).toBe(true);
  });

  it("closes when another node is picked, so its jobs and the node picker stay on the primary", () => {
    expect(wizardShown("dashboard", "dashboard", "member", "p")).toBe(false);
  });

  it("offers to run it again from Settings", () => {
    const transport = { ...mockPrimary(), preview: false };
    holder.localStorage = memoryStore({ [storageKey(transport.primary)]: JSON.stringify(finish(freshState())) });
    const html = render(h(AdminLayout, { session: admin, transport, modes: null, phone: false, initialArea: "settings" }));
    expect(html).toContain("data-admin-control=\"first-run.reopen\"");
  });
});
