// @vitest-environment happy-dom
// One row per running request on the Admin Server page (releaseSwitches.ts SERVER_REQUEST_ROWS).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { mockPrimary, type Session } from "../../transport";
import { ServerPage } from "./ServerPage";

const switches = vi.hoisted(() => ({ rows: false }));
vi.mock("../../../releaseSwitches", () => ({
  NEXT_PROMPT_IN_STATUS: false,
  SERVER_REQUEST_COUNTS: false,
  get SERVER_REQUEST_ROWS() { return switches.rows; },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const good = { id: "r1", read_done: 50, read_total: 200, cached: 100, generated: 7, wait_ms: 2500, reason: "memory" };
const session: Session = { reachable: true, accounts: true, local: true, signedIn: true, user: "sample", role: "admin", apiKey: false };

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  switches.rows = true;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

async function show(status: Record<string, unknown>): Promise<string> {
  const transport = {
    ...mockPrimary(),
    read: async (_node: string, action: string) => action === "status" ? { port: 4200, health: "ok", ...status } : { events: [] },
  };
  await act(async () => root.render(<ServerPage node={transport.nodes[0]!} session={session} transport={transport} openJob={() => {}} />));
  return host.textContent ?? "";
}

/** The page without React's running ids and the time of the check, which differ from one mount to the next. */
const page = () => host.innerHTML.replace(/_r_\w+?_/g, "_id_").replace(/<time.*?<\/time>/g, "<time>");
const rows = () => Array.from(host.querySelectorAll('ul[aria-label="Live requests"] > li'), row => row.textContent);

describe("live requests on the Server page", () => {
  it("ships off", async () => {
    const shipped = await vi.importActual<typeof import("../../../releaseSwitches")>("../../../releaseSwitches");
    expect(shipped.SERVER_REQUEST_ROWS).toBe(false);
  });

  it("leaves the page as it was while the switch is off, whatever the node sends", async () => {
    switches.rows = false;
    await show({ sessions: 2, running: 1, queue: 1 });
    const before = page();
    expect(before).not.toContain("Live requests");
    act(() => root.unmount());
    root = createRoot(host);
    await show({ sessions: 2, running: 1, queue: 1, requests: [good] });
    expect(page()).toBe(before);
  });

  it("shows what each request read, reused, wrote and waited for", async () => {
    const running = { id: "r2", read_done: 1200, read_total: 1200, cached: 0, generated: 31 };
    expect(await show({ running: 1, queue: 1, requests: [good, running] })).toContain("1 active, 1 waiting");
    expect(rows()).toEqual([
      "r1: read 50 of 200 (25%), cached 100, generated 7, waited 2.5 s, waiting for memory",
      "r2: read 1,200 of 1,200 (100%), cached 0, generated 31",
    ]);
  });

  it("drops malformed rows and keeps the good ones", async () => {
    await show({ requests: [
      null, 5, [], { ...good, id: "bad id" }, { ...good, id: "x".repeat(33) }, { ...good, read_done: 300 }, { ...good, cached: 201 },
      { ...good, wait_ms: -1 }, { ...good, generated: 1.5 }, { ...good, read_total: "200" }, { ...good, generated: undefined },
      { ...good, reason: 3 }, { ...good, id: "kept" }, { ...good, id: "kept" },
    ] });
    expect(rows()).toHaveLength(1);
    expect(rows()[0]).toMatch(/^kept: /);
  });

  it("names a reason it does not know as waiting", async () => {
    await show({ requests: [{ ...good, reason: "constructor" }, { ...good, id: "r2", reason: "queue" }] });
    expect(rows()[0]).toMatch(/waited 2\.5 s, waiting$/);
    expect(rows()[1]).toMatch(/waited 2\.5 s, in the queue$/);
  });

  it("shows 64 rows at most and says so", async () => {
    const many = (n: number) => [{ id: "bad id" }, ...Array.from({ length: n }, (_, i) => ({ ...good, id: `r${i}` }))];
    expect(await show({ requests: many(64) })).not.toContain("Only the first");
    expect(rows()).toHaveLength(64);
    act(() => root.unmount());
    root = createRoot(host);
    expect(await show({ requests: many(200) })).toContain("Only the first 64 requests are shown.");
    expect(rows()).toHaveLength(64);
    expect(rows()[63]).toMatch(/^r63: /);
  });

  it("shows the counts and a note for a node without the list", async () => {
    const text = await show({ running: 3, queue: 2 });
    expect(text).toContain("3 active, 2 waiting");
    expect(text).toContain("This node reports counts only, not one row per request.");
    expect(host.querySelector('ul[aria-label="Live requests"]')).toBeNull();
  });

  it("says when nothing runs, and when the node gives no counts either", async () => {
    expect(await show({ running: 0, queue: 0, requests: [] })).toContain("No requests right now.");
    act(() => root.unmount());
    root = createRoot(host);
    await show({});
    const heading = Array.from(host.querySelectorAll("h3")).find(title => title.textContent === "Live requests");
    expect(heading?.nextElementSibling?.textContent).toBe("Unavailable");
  });
});
