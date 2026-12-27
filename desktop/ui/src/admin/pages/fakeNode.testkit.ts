// A stand-in for the node's admin endpoint, the far end of `connectAdmin`: the page under test uses the real
// transport, and every message that leaves it lands here, is recorded, and is answered from a small state
// the test owns. Only the machine on the other side is replaced.
import { act } from "react";
import { expect } from "vitest";
import type { connectAdmin } from "../production";

type AdminMessage = Parameters<Parameters<typeof connectAdmin>[0]>[0];

export type Risk = "read" | "change" | "risky" | "danger";
export interface Received { action: string; inputs: Record<string, unknown>; stepUp?: string }
export interface Outcome { summary: string; once?: Record<string, string>; ok?: boolean; greyed?: boolean; reason?: string }

export const PRIMARY = "11111111-1111-4111-8111-111111111111";

export function fakeNode(options: {
  risks: Record<string, Risk>;
  /** The fields of a read; undefined answers "not available". */
  read(action: string, inputs: Record<string, unknown>): unknown;
  /** The change an action makes to the test's state; the answer the node gives. */
  act(action: string, inputs: Record<string, unknown>): Outcome;
}) {
  const received: Received[] = [];
  /** Every read ("read:id") and every change that ran ("do:id"), in order. */
  const events: string[] = [];
  const reply = (body: unknown) => ({ status: 200, body });
  const send = async (message: AdminMessage) => {
    const m = message as Record<string, unknown>;
    if (m.type === "admin/nodes") return reply({ primary: PRIMARY, nodes: [{ id: PRIMARY, name: "Primary", state: "online" }] });
    if (m.type === "admin/catalogue") {
      return reply({ actions: Object.fromEntries(Object.entries(options.risks).map(([id, risk]) => [id, { risk }])) });
    }
    if (m.type === "admin/pick") return reply({ items: [] });
    if (m.type === "admin/stepUp") return reply({ token: `proof-${String(m.password)}` });
    if (m.type !== "admin/run") throw new Error(`unexpected message ${String(m.type)}`);
    const action = String(m.action);
    const inputs = (m.inputs ?? {}) as Record<string, unknown>;
    if (options.risks[action] === "read") {
      events.push(`read:${action}`);
      const fields = options.read(action, inputs);
      return fields === undefined ? reply({ ok: false }) : reply({ ok: true, result: { ok: true, fields } });
    }
    const stepUp = typeof m.stepUp === "string" ? m.stepUp : undefined;
    if (options.risks[action] === "danger" && !stepUp) return { status: 428, body: { stepUp: "required", risk: "danger" } };
    received.push({ action, inputs, ...(stepUp && { stepUp }) });
    events.push(`do:${action}`);
    const outcome = options.act(action, inputs);
    // The web server repeats the node's own `ok` on the outside, so a refused change is `ok: false` twice.
    const ok = outcome.ok ?? true;
    return reply({ ok, result: { ...outcome, ok } });
  };
  return { send, received, events };
}

/** Types into a controlled input the way a person does, so the page's onChange runs. */
export async function typeInto(el: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

/** Waits, without a fixed delay, until a change ran on the node after `before` and the page re-read `reread` after it. */
export async function settled(node: { events: string[] }, before: number, reread: string) {
  for (let turn = 0; turn < 400; turn++) {
    const ran = node.events.findIndex((event, at) => at >= before && event.startsWith("do:"));
    if (ran >= 0 && node.events.slice(ran).includes(`read:${reread}`)) {
      await act(async () => undefined);
      return;
    }
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
  }
  throw new Error(`no change followed by read:${reread}; events since the press: ${node.events.slice(before).join(", ") || "none"}`);
}

/** The confirmation dialog of a dangerous action: the password, the node's name where it is asked, then the confirming button. */
export async function confirmDialog(node: { events: string[] }, nodeName: string, reread: string) {
  const before = node.events.length;
  const dialog = document.body.querySelector("dialog, [role=dialog]");
  expect(dialog, "the confirmation dialog did not open").toBeTruthy();
  const password = dialog!.querySelector<HTMLInputElement>("input[type=password]");
  if (password) await typeInto(password, "pw");
  const named = dialog!.querySelector<HTMLInputElement>("[data-testid=confirm-node-name]");
  if (named) await typeInto(named, nodeName);
  const buttons = dialog!.querySelectorAll<HTMLButtonElement>(".dialog-buttons button");
  await act(async () => buttons[buttons.length - 1].click());
  await settled(node, before, reread);
}
