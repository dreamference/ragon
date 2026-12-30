// @vitest-environment happy-dom
// Tracker #6092: a double click or a second Enter on "Move the primary" sends one move, and the page
// keeps following that one.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it } from "vitest";

import type { NodeInfo } from "../../../transport";
import { MovePage } from "./MovePage";
import type { MoveTransport } from "./moveFlow";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const nodes: NodeInfo[] = [
  { id: "n-old", name: "old", state: "online" },
  { id: "n-new", name: "new", state: "online" },
];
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

const control = <T extends HTMLElement>(name: string) => host.querySelector<T>(`[data-admin-control="nodes.${name}"]`)!;
const submit = () => act(async () => {
  host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
});

/** The page at its password step. */
async function atPassword(transport: MoveTransport) {
  await act(async () => root.render(<MovePage nodes={nodes} primary="n-old" transport={transport} />));
  await act(async () => {
    const target = control<HTMLSelectElement>("move-target");
    target.value = "n-new";
    target.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => control("move-start").click());
  host.querySelector<HTMLInputElement>("input[name=password]")!.value = "sample";
}

it.fails("#6092 sends one move when the password form is submitted twice", async () => {
  let sent = 0;
  const proofs: ((token: string) => void)[] = [];
  await atPassword({
    stepUp: () => new Promise(resolve => proofs.push(resolve)),
    call: async () => {
      sent += 1;
      if (sent > 1) throw new Error("busy");
      return { summary: "started", job: "job1" };
    },
    job: async () => ({ state: "running" }),
  });
  await submit();
  const locked = control<HTMLButtonElement>("move-confirm").disabled;
  await submit();
  await act(async () => proofs.forEach(give => give("token")));
  expect(host.textContent).not.toContain("The primary did not accept the request.");
  expect(host.textContent).toContain("Moving the primary to new");
  expect([sent, proofs.length, locked]).toEqual([1, 1, true]);
});

it("can be sent again after a refused password", async () => {
  let tries = 0;
  const transport: MoveTransport = {
    stepUp: async () => { tries += 1; if (tries === 1) throw new Error("wrong"); return "token"; },
    call: async () => ({ summary: "started", job: "job1" }),
    job: async () => ({ state: "running" }),
  };
  await atPassword(transport);
  await submit();
  expect(host.textContent).toContain("The primary did not accept the request.");
  await act(async () => control("move-back").click());
  await atPassword(transport);
  await submit();
  expect(host.textContent).toContain("Moving the primary to new");
});
