// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { ExtensionsView } from "./ExtensionsView";
import { RpcClient } from "./rpc";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SIGN_IN = "https://accounts.example.com/auth?app=gmail&state=s1";
const LANDED = "http://localhost:8767/?state=s1&code=4/0Ab";
const noop = () => {};
let host: HTMLElement;
let close = async () => {};

/** The Apps tab over a list with one App, as `app/list` names it. */
async function show(airgapped = false) {
  const asked: string[] = [];
  const notices: string[] = [];
  const client = new RpcClient({
    async send(message: unknown) {
      const { id, method } = message as { id: number; method: string };
      asked.push(method);
      const data = [{ id: "ragon_gmail", name: "Gmail", description: "Mail", isAccessible: false, isEnabled: true }];
      client.receive({ id, result: method === "app/list" ? { data } : {} });
    },
  });
  host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  close = async () => { await act(async () => root.unmount()); host.remove(); };
  await act(async () => {
    root.render(<ExtensionsView client={client} listen={() => noop} cwd={null} tab="apps" thread={null} airgapped={airgapped}
      setTab={noop} onClose={noop} notice={(text: unknown) => notices.push(String(text))} />);
  });
  return { lists: () => asked.filter((method) => method === "app/list").length, notices };
}

const connect = () => host.querySelector<HTMLButtonElement>('button[aria-label="Connect Gmail"]');
const press = (button: HTMLButtonElement) => act(async () => { button.click(); });
async function paste(text: string) {
  const field = host.querySelector<HTMLInputElement>('input[aria-label="Address after signing in to Gmail"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await press(host.querySelector<HTMLButtonElement>('button[type="submit"]')!);
}

beforeEach(() => { document.documentElement.dataset.publicSession = "1"; });
afterEach(async () => {
  await close();
  delete document.documentElement.dataset.publicSession;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("bug #4795: an App is connected by pasting back the address the sign-in ended at", async () => {
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  const calls: [string, RequestInit | undefined][] = [];
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    calls.push([path, init]);
    return Response.json(path.startsWith("/api/apps/connect") ? { url: SIGN_IN } : { status: "ok" });
  });
  const page = await show();
  const before = page.lists();
  await press(connect()!);
  expect(open).toHaveBeenCalledWith(SIGN_IN, "_blank", "noopener,noreferrer");
  expect(host.textContent).toContain("does not open");
  await paste(` ${LANDED} `);
  expect(calls.map(([path, init]) => [path, init?.method])).toEqual([["/api/apps/connect?app=gmail", "POST"], ["/api/apps/complete", "POST"]]);
  expect(JSON.parse(String(calls[1][1]?.body))).toEqual({ app: "gmail", pasted: LANDED });
  expect(page.notices).toEqual(["Gmail is connected."]);
  expect(page.lists()).toBe(before + 1);
  expect(host.querySelector("form")).toBeNull();
});

it("shows why the node refused, and keeps the field for another try", async () => {
  vi.spyOn(window, "open").mockReturnValue(null);
  vi.stubGlobal("fetch", async (path: string) => path.startsWith("/api/apps/connect")
    ? Response.json({ url: SIGN_IN }) : Response.json({ error: "Not started here." }, { status: 400 }));
  const page = await show();
  await press(connect()!);
  await paste(LANDED);
  expect(host.querySelector('[role="alert"]')?.textContent).toBe("Not started here.");
  expect(host.querySelector("form")).not.toBeNull();
  expect(page.notices).toEqual([]);
});

it("opens no address that is not https", async () => {
  const open = vi.spyOn(window, "open").mockReturnValue(null);
  vi.stubGlobal("fetch", async () => Response.json({ url: "javascript:alert(1)" }));
  await show();
  await press(connect()!);
  expect(open).not.toHaveBeenCalled();
  expect(host.querySelector("form")).toBeNull();
});

it("offers nothing outside the public page, and nothing to press with the air gap on", async () => {
  await show(true);
  expect(connect()?.disabled).toBe(true);
  await close();
  delete document.documentElement.dataset.publicSession;
  await show();
  expect(host.textContent).toContain("Gmail");
  expect(connect()).toBeNull();
});
