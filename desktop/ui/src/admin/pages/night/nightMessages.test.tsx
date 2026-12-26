// @vitest-environment happy-dom
// What the Night Shift page says after each of its buttons, over the app's own transport; only the node is stood in for.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";

import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY, typeInto } from "../fakeNode.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it("names what was done after the hours are set, after Pause and after Resume (#4019)", async () => {
  const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
  const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
  let schedule = { enabled: true, window: "22:00-06:00", pausedUntil: undefined as string | undefined, queue: [], finished: [], reports: [] };
  const fake = fakeNode({
    risks: { "night.status": "read", "night.enable": "change", "night.pause": "change", "night.resume": "change" },
    read: () => structuredClone(schedule),
    act(action, inputs) {
      schedule = action === "night.enable" ? { ...schedule, window: String(inputs.window) }
        : { ...schedule, pausedUntil: action === "night.pause" ? "tomorrow 06:00" : undefined };
      return { summary: "" };
    },
  });
  const transport = await connectAdmin(fake.send, true);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  await act(async () => root.render(<AdminPage area="night" {...{ node, session, transport }} openJob={() => {}} />));
  const button = (name: string) => [...host.querySelectorAll("button")].find(each => each.textContent === name);
  const says = async (label: string, message: string) => {
    await act(async () => { button(label)!.click(); });
    await vi.waitFor(async () => {
      await act(async () => {});
      expect(host.querySelector('section[aria-label="Night Shift"] > [role="status"]')?.textContent).toBe(message);
    });
  };
  await vi.waitFor(async () => { await act(async () => {}); expect(button("Set hours")).toBeTruthy(); });
  await typeInto(host.querySelector<HTMLInputElement>('input[name="window"]')!, "21:00-04:00");
  await says("Set hours", "The hours are set.");
  await says("Pause", "Night Shift is paused.");
  await vi.waitFor(async () => { await act(async () => {}); expect(button("Resume")).toBeTruthy(); });
  await says("Resume", "Night Shift is resumed.");
  expect(fake.received.map(each => each.action)).toEqual(["night.enable", "night.pause", "night.resume"]);
  await act(async () => root.unmount());
  host.remove();
});
