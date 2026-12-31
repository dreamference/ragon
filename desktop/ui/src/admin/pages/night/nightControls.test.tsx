// @vitest-environment happy-dom
// The hours form and the Pause and Resume button on the real Night Shift page over the app's own transport; only
// the node is stood in for, with a schedule its own changes move.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { NightPage } from "./NightPage";
import { night as en } from "./english";
import { mockNight } from "./api";
import { fakeNode, PRIMARY, settled, typeInto } from "../fakeNode.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;

let host: HTMLDivElement;
let root: Root;
let schedule: { enabled: boolean; window: string; pausedUntil?: string; queue: object[]; finished: object[]; reports: string[] };
let refuse: boolean;
/** The hours the node keeps in place of the ones sent to it. */
let stored: string | undefined;
let fake: ReturnType<typeof fakeNode>;

const field = () => host.querySelector<HTMLInputElement>('input[name="window"]')!;
const buttons = () => [...host.querySelectorAll<HTMLButtonElement>("button[data-admin-control^='night']")].map(each => each.textContent);
/** What the page says of the shift: its first line that is not a message. */
const state = () => [...host.querySelectorAll('section[aria-label="Night Shift"] > p:not([role])')][0]!.textContent!.trim();
const named = (name: string) => {
  const found = [...host.querySelectorAll("button")].filter(each => each.textContent === name);
  expect(found, `button ${name}`).toHaveLength(1);
  return found[0];
};
/** Presses a button and waits for the change it makes and for the page to read the schedule after it. */
async function change(name: string): Promise<void> {
  const before = fake.events.length;
  await act(async () => named(name).click());
  await settled(fake, before, "night.status");
}

async function show(offers = ["night.enable", "night.pause", "night.resume"]): Promise<void> {
  fake = fakeNode({
    risks: Object.fromEntries([["night.status", "read"], ...offers.map(action => [action, "change"])]),
    read: action => action === "night.status" ? structuredClone(schedule) : undefined,
    act(action, inputs) {
      if (refuse) return { summary: "", ok: false };
      if (action === "night.enable") schedule = { ...schedule, enabled: true, window: stored ?? String(inputs.window) };
      else if (action === "night.pause") schedule = { ...schedule, pausedUntil: "tomorrow 06:00" };
      else schedule = { ...schedule, pausedUntil: undefined };
      return { summary: "" };
    },
  });
  const transport = await connectAdmin(fake.send, true);
  await act(async () => root.render(<AdminPage area="night" {...{ node, session, transport }} openJob={() => {}} />));
  await vi.waitFor(async () => { await act(async () => {}); expect(host.querySelector('section[aria-label="Night Shift"]')).not.toBeNull(); });
}

beforeEach(() => {
  schedule = { enabled: false, window: "22:00-06:00", queue: [], finished: [], reports: [] };
  refuse = false;
  stored = undefined;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

describe("the hours of the Night Shift (#3426)", () => {
  it("turns the shift on with the hours typed, then changes them", async () => {
    await show();
    expect(state()).toBe("Night Shift is off.");
    expect(field().value).toBe("22:00-06:00");

    await typeInto(field(), "23:30-05:15");
    await change("Enable with these hours");
    expect(fake.received).toEqual([{ action: "night.enable", inputs: { window: "23:30-05:15" } }]);
    expect(state()).toBe("Night Shift is on.");
    expect(field().value).toBe("23:30-05:15");

    // The node keeps other hours than the typed ones, so the field can only have them from its answer (#4038).
    stored = "21:00-03:00";
    await typeInto(field(), "21:00-04:00");
    await change("Set hours");
    expect(fake.received.slice(1)).toEqual([{ action: "night.enable", inputs: { window: "21:00-04:00" } }]);
    expect(field().value).toBe("21:00-03:00");
  });

  it.each(["25:00-06:00", "22:00", ""])("sends nothing for hours that are none: %j", async hours => {
    await show();
    await typeInto(field(), hours);
    await act(async () => named("Enable with these hours").click());
    // Past the browser's own check of the field, the page still refuses them.
    await act(async () => { field().form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    expect(fake.received).toEqual([]);
    expect(host.querySelector('section[aria-label="Night Shift"] [role="status"]')?.textContent).toBe("Use the form 22:00-06:00.");
    expect(state()).toBe("Night Shift is off.");
  });

  // Without the right to set them the hours are plain text, which the page has only from the node's answer.
  it("shows the hours of the schedule it reads again after a change", async () => {
    await show(["night.pause", "night.resume"]);
    const hours = () => [...host.querySelectorAll('section[aria-label="Night Shift"] > h2')].find(each => each.textContent === "Hours")!.nextElementSibling!;
    expect(field()).toBeNull();
    expect(hours().textContent).toBe("22:00-06:00");
    schedule = { ...schedule, window: "20:00-04:00" };
    await change("Pause");
    expect(hours().textContent).toBe("20:00-04:00");
  });

  it("shows in the field the hours the node kept, not the typed ones", async () => {
    await show();
    stored = "23:30-05:00";
    await typeInto(field(), "23:30-05:15");
    await change("Enable with these hours");
    expect(fake.received).toEqual([{ action: "night.enable", inputs: { window: "23:30-05:15" } }]);
    expect(state()).toBe("Night Shift is on.");
    expect(field().value).toBe("23:30-05:00");
  });

  it("shows in the field the hours changed elsewhere, once read again", async () => {
    await show();
    schedule = { ...schedule, window: "20:00-04:00" };
    await change("Pause");
    expect(field().value).toBe("20:00-04:00");
  });

  it("leaves hours that are typed and not sent, when the schedule is read again", async () => {
    await show();
    await typeInto(field(), "01:00-02:00");
    schedule = { ...schedule, window: "20:00-04:00" };
    await change("Pause");
    expect(field().value).toBe("01:00-02:00");
  });

  it("says so when the node refuses, and the shift stays off", async () => {
    refuse = true;
    await show();
    await act(async () => named("Enable with these hours").click());
    await vi.waitFor(async () => {
      await act(async () => {});
      expect(host.querySelector('section[aria-label="Night Shift"] [role="status"]')?.textContent).toBe("That did not work.");
    });
    expect(state()).toBe("Night Shift is off.");
  });
});

describe("Pause and Resume of the Night Shift (#3428)", () => {
  it("pauses for a night, shows until when, and resumes", async () => {
    schedule.enabled = true;
    await show();
    expect(buttons()).toEqual(["Set hours", "Pause"]);
    await change("Pause");
    expect(fake.received).toEqual([{ action: "night.pause", inputs: { for: "8h" } }]);
    expect(state()).toBe("Night Shift is on. Paused until tomorrow 06:00.");
    expect(buttons()).toEqual(["Set hours", "Resume"]);

    await change("Resume");
    expect(fake.received.slice(1)).toEqual([{ action: "night.resume", inputs: {} }]);
    expect(state()).toBe("Night Shift is on.");
    expect(buttons()).toEqual(["Set hours", "Pause"]);
  });
});

describe("a pause that runs out on an open page (#6567)", () => {
  // The node names a pause only while it is in force, so the read after its end has none.
  const forgetEndedPause = () => Object.defineProperty(schedule, "pausedUntil", {
    enumerable: true, configurable: true, get: () => Date.now() < end ? new Date(end).toISOString() : undefined });
  let end = 0;
  const until = async (name: string) => {
    for (let turn = 0; turn < 100 && !buttons().includes(name); turn += 1) {
      await act(async () => { await new Promise(resolve => setTimeout(resolve, 100)); });
    }
  };

  it("expired_pause_switches_back_to_pause (#6567)", async () => {
    end = Date.now() + 1500;
    schedule.enabled = true;
    forgetEndedPause();
    await show();
    expect(buttons()).toContain("Resume");
    await until("Pause");
    expect(buttons()).toContain("Pause");
    expect(buttons()).not.toContain("Resume");
  }, 20_000);
});

describe("a read at a pause's end that fails (#6567)", () => {
  afterEach(() => { vi.useRealTimers(); });

  it("asks again after a failed read, and then offers Pause (#6567)", async () => {
    vi.useFakeTimers();
    let paused = true, fail = 0;
    schedule.enabled = true;
    Object.defineProperty(schedule, "pausedUntil", { enumerable: true, configurable: true,
      get: () => paused ? new Date(Date.now() + 1000).toISOString() : undefined });
    await show();
    fake.events.length = 0;
    expect(buttons()).toContain("Resume");
    paused = false;
    const kept = schedule;
    // The node does not answer the first two reads.
    fail = 2;
    Object.defineProperty(kept, "queue", { enumerable: true, configurable: true, get: () => {
      if (fail > 0) { fail -= 1; throw new Error("no answer"); }
      return [];
    } });
    await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
    expect(fail).toBe(0);
    expect(buttons()).toContain("Pause");
    expect(buttons()).not.toContain("Resume");
    expect(host.querySelector('section[aria-label="Night Shift"] [role="status"]')).toBeNull();
    // Once read, nothing more is asked.
    expect(fake.events.filter(event => event === "read:night.status")).toHaveLength(3);
  });

  it("asks no more once the page is closed between two tries (#6567)", async () => {
    vi.useFakeTimers();
    let fail = false;
    schedule.enabled = true;
    schedule.pausedUntil = new Date(Date.now() + 1000).toISOString();
    await show();
    const queue: object[] = [];
    Object.defineProperty(schedule, "queue", { enumerable: true, configurable: true,
      get: () => { if (fail) throw new Error("no answer"); return queue; } });
    fail = true;
    fake.events.length = 0;
    await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    expect(fake.events).toEqual(["read:night.status"]);
    await act(async () => root.unmount());
    await act(async () => { await vi.advanceTimersByTimeAsync(300_000); });
    expect(fake.events).toEqual(["read:night.status"]);
  });
});

describe("a read at a pause's end that is not answered (#6567)", () => {
  afterEach(() => { vi.useRealTimers(); });

  /** The page over a node paused for a second; `reply` says how the read number `read` after the first answers. */
  async function paused(reply: (read: number) => Promise<void>) {
    vi.useFakeTimers();
    const api = mockNight({ enabled: true, pausedUntil: new Date(Date.now() + 1000).toISOString() });
    const real = api.status.bind(api);
    const counted = { reads: 0 };
    api.status = async () => {
      const read = counted.reads++;
      const taken = structuredClone(await real());
      if (read === 0) return taken;
      await reply(read);
      return { ...taken, pausedUntil: undefined };
    };
    await act(async () => root.render(<NightPage api={api} node="Primary" nodeId={PRIMARY} />));
    const pass = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
    await pass(0);
    expect(buttons()).toContain("Resume");
    return { counted, pass };
  }

  it("says that a read failed until a later one answers (#6567)", async () => {
    const said = () => [...host.querySelectorAll('[role="status"]')].map(each => each.textContent);
    const { pass } = await paused(read => read === 1 ? Promise.reject(new Error("no answer")) : Promise.resolve());
    await pass(2_000);
    expect(said()).toEqual([en.failed]);
    await pass(10_000);
    expect(said()).toEqual([]);
    expect(buttons()).toContain("Pause");
  });

  it("asks again when a read never answers (#6567)", async () => {
    const { pass } = await paused(read => read === 1 ? new Promise<void>(() => {}) : Promise.resolve());
    await pass(10 * 60_000);
    expect(buttons()).toContain("Pause");
    expect(buttons()).not.toContain("Resume");
  });

  it("shows a node that is slow to answer every time (#6567)", async () => {
    const { pass } = await paused(() => new Promise<void>(resolve => setTimeout(resolve, 200_000)));
    await pass(30 * 60_000);
    expect(buttons()).toContain("Pause");
    expect(buttons()).not.toContain("Resume");
  });

  it("asks no more once the page is closed while a read is unanswered (#6567)", async () => {
    const { counted, pass } = await paused(() => new Promise<void>(() => {}));
    await pass(2_000);
    expect(counted.reads).toBe(2);
    await act(async () => root.unmount());
    await pass(60 * 60_000);
    expect(counted.reads).toBe(2);
  });

  it("waits no more than some minutes for a read, however many went unanswered before (#6567)", async () => {
    const { pass } = await paused(read => read <= 8 ? new Promise<void>(() => {}) : Promise.resolve());
    await pass(45 * 60_000);
    expect(buttons()).toContain("Pause");
  });
});
