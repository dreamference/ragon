// @vitest-environment happy-dom
// The setup wizard's last step over the app's own transport; only the node is stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY, type Risk } from "../fakeNode.testkit";
import { FIRST_RUN_STEPS, freshState } from "./firstRun";
import { FirstRunWizard } from "./FirstRunWizard";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

const forms = () => [...host.querySelectorAll("[data-admin-action]")].map(form => form.getAttribute("data-admin-action"));
const risks: Record<string, Risk> = { "dashboard.summary": "read", "host.check": "read" };

async function showLastStep(offered: Record<string, Risk>) {
  const fake = fakeNode({ risks: offered, read: () => ({ serverUp: true }), act: () => ({ summary: "" }) });
  const transport = await connectAdmin(fake.send, true);
  const saved = JSON.stringify({ ...freshState(), step: FIRST_RUN_STEPS.findIndex(step => step.id === "check") });
  const store = { getItem: () => saved, setItem: () => {} };
  await act(async () => root.render(<FirstRunWizard {...{ node, session, transport, store }}
    openJob={() => {}} openArea={() => {}} close={() => {}} />));
  return fake;
}

it("the final check asks the node for its summary and for the host check", async () => {
  const fake = await showLastStep(risks);
  expect(forms()).toEqual(["dashboard.summary", "host.check"]);
  fake.events.length = 0;
  for (const action of ["dashboard.summary", "host.check"]) {
    await act(async () => { host.querySelector<HTMLButtonElement>(`[data-admin-action="${action}"] button`)!.click(); });
    await vi.waitFor(async () => { await act(async () => {}); expect(fake.events).toContain(`read:${action}`); });
  }
  expect(fake.events).toEqual(["read:dashboard.summary", "read:host.check"]);
});

it("the final check offers only what the node lists", async () => {
  await showLastStep({ "host.check": "read" });
  expect(forms()).toEqual(["host.check"]);
});
