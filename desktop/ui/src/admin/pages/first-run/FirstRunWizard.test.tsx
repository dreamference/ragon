import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { AdminTransport, NodeInfo, Session } from "../../transport";
import { firstRunText as t } from "./english";
import { FirstRunOffer, FirstRunReopen, FirstRunWizard } from "./FirstRunWizard";
import { FIRST_RUN_STEPS, storageKey, type FirstRunState, type Store } from "./firstRun";

const node: NodeInfo = { id: "n1", name: "Node One", state: "online" };
const session = (over: Partial<Session> = {}): Session =>
  ({ reachable: true, accounts: true, local: true, signedIn: true, user: "admin1", role: "admin", apiKey: false, ...over });
const transport = { nodes: [node], primary: "p1", catalogue: () => [] } as unknown as AdminTransport;
const memory = (state?: FirstRunState): Store => {
  const data = new Map<string, string>();
  if (state) data.set(storageKey("p1"), JSON.stringify(state));
  return { getItem: key => data.get(key) ?? null, setItem: (key, value) => { data.set(key, value); } };
};
const noop = (): void => undefined;
const wizard = (store: Store | null, s: Session = session()): string =>
  render(h(FirstRunWizard, { node, session: s, transport, store, openJob: noop, openArea: noop, close: noop }));
const at = (step: number): FirstRunState => ({ step, marks: {}, finished: false });
const stepIndex = (id: string): number => FIRST_RUN_STEPS.findIndex(def => def.id === id);

describe("FirstRunWizard", () => {
  it("starts at the first step with every step listed and open", () => {
    const html = wizard(memory());
    expect(html).toContain(t.title);
    expect(html).toContain(t.progress(1, FIRST_RUN_STEPS.length));
    expect(html).toContain('aria-current="step"');
    expect(html).toContain(t.hints.account);
    expect(html.split(t.open).length - 1).toBe(FIRST_RUN_STEPS.length);
  });

  it("hides Back on the first step and shows Skip, Continue and Skip setup", () => {
    const html = wizard(memory());
    expect(html).not.toContain("first-run.back");
    for (const control of ["skip", "next", "dismiss"]) expect(html).toContain(`first-run.${control}`);
    expect(html).not.toContain("first-run.finish");
  });

  it("shows the signed-in account, or the refusal and the node command", () => {
    expect(wizard(null)).toContain("admin1");
    const refused = wizard(null, session({ accounts: false, local: false }));
    expect(refused).toContain('role="alert"');
    const atNode = wizard(null, session({ accounts: false }));
    expect(atNode).toContain(t.accountsOff(node.name));
  });

  it("renders saved marks and the role choice with its primary text", () => {
    const state: FirstRunState = { step: stepIndex("role"), marks: { account: "done", host: "skipped" }, finished: false };
    const html = wizard(memory(state));
    expect(html).toContain(t.done);
    expect(html).toContain(t.skipped);
    expect(html).toContain("first-run.back");
    expect(html).toContain("first-run.role.secondary");
    expect(html).toContain(t.primaryNow(node.name));
  });

  it("offers a missing step the do-later hint", () => {
    const html = wizard(memory(at(stepIndex("model"))));
    expect(html).toContain(t.missing);
  });

  it("ends with Finish and lists steps left for later with open buttons", () => {
    const state: FirstRunState = { step: stepIndex("check"), marks: { host: "skipped" }, finished: false };
    const html = wizard(memory(state));
    expect(html).toContain("first-run.finish");
    expect(html).not.toContain("first-run.next");
    expect(html).toContain(t.laterTitle);
    expect(html).toContain("first-run.open.host");
    const done: FirstRunState = { step: stepIndex("check"), finished: false,
      marks: { account: "done", host: "done", model: "done", role: "done", remote: "done", bridge: "done" } };
    expect(wizard(memory(done))).toContain(t.allDone);
  });
});

describe("FirstRunOffer and FirstRunReopen", () => {
  it("renders the offer with Start and Not now", () => {
    const html = render(h(FirstRunOffer, { node, store: null, primary: "p1", start: noop, later: noop }));
    expect(html).toContain(t.offer(node.name));
    expect(html).toContain("first-run.start");
    expect(html).toContain("first-run.later");
  });

  it("renders the reopen button", () => {
    const html = render(h(FirstRunReopen, { store: null, primary: "p1", open: noop }));
    expect(html).toContain("first-run.reopen");
    expect(html).toContain(t.reopen);
  });
});
