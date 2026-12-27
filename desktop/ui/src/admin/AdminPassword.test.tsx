// @vitest-environment happy-dom
// Admin's password prompt belongs to the node, account and session it was opened for (their opaque
// `binding`): the password goes back with that value, and another value starts an empty prompt.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AdminSignInAnswer } from "../account";
import { AdminConnecting } from "./AdminShell";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLElement;
const signIn = vi.fn<(password: string, binding: string) => Promise<AdminSignInAnswer>>();
const retry = vi.fn();
const show = (binding: string, account = "ada", node = "box") => act(async () =>
  root.render(<AdminConnecting failed modes={null} retry={retry} state={{ wants: "password", binding, account, node }} signIn={signIn} />));
const box = () => host.querySelector<HTMLInputElement>('[data-admin-control="admin-password"]')!;
const type = (text: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(box(), text);
  box().dispatchEvent(new Event("input", { bubbles: true }));
});
const submit = () => act(async () => {
  host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
});

beforeEach(() => {
  signIn.mockReset();
  retry.mockReset();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

it("sends the password with the value it was asked under", async () => {
  signIn.mockResolvedValue({ ok: true });
  await show("asked-1");
  await type("fixture-password");
  await submit();
  expect(signIn.mock.calls).toEqual([["fixture-password", "asked-1"]]);
  expect(retry).toHaveBeenCalledTimes(1);
});

it("shows the account and node the password goes to", async () => {
  const shown = () => ["account", "node"].map(field => host.querySelector(`form [data-admin-field="${field}"]`)?.textContent);
  await show("asked-1");
  expect(shown()).toEqual(["ada", "box"]);
  await show("asked-2", "bob", "studio");
  expect(shown()).toEqual(["bob", "studio"]);
});

it("keeps what is typed while the value stays, and starts empty for another", async () => {
  await show("asked-1");
  await type("fixture-password");
  await show("asked-1");
  expect(box().value).toBe("fixture-password");
  await show("asked-2");
  expect(box().value).toBe("");
});

it("says a wrong password was not accepted, and holds the button while the server checks none", async () => {
  vi.useFakeTimers();
  try {
    signIn.mockResolvedValue({ ok: false, reason: "password", seconds: 2 });
    await show("asked-1");
    await type("wrong");
    await submit();
    const button = host.querySelector<HTMLButtonElement>('[data-admin-control="admin-password-submit"]')!;
    expect(host.querySelector('[data-admin-control="admin-password-error"]')!.textContent).toBe("The password was not accepted.");
    expect(button.disabled).toBe(true);
    await type("fixture-password");
    await submit();
    expect(signIn).toHaveBeenCalledTimes(1);
    await act(async () => vi.advanceTimersByTime(2000));
    expect(button.disabled).toBe(false);
    signIn.mockResolvedValue({ ok: true });
    await submit();
    expect(retry).toHaveBeenCalledTimes(1);
    expect(signIn).toHaveBeenLastCalledWith("fixture-password", "asked-1");
  } finally {
    vi.useRealTimers();
  }
});

it("asks again when main refused because another sign-in is active", async () => {
  signIn.mockResolvedValue({ ok: false, reason: "changed" });
  await show("asked-1");
  await type("fixture-password");
  await submit();
  expect(retry).toHaveBeenCalledTimes(1);
  expect(host.querySelector('[data-admin-control="admin-password-error"]')).toBeNull();
});

it.each([
  ["ECONNREFUSED", "Admin could not connect to the primary. (ECONNREFUSED)"],
  ["HTTP 503", "Admin could not connect to the primary. (HTTP 503)"],
  // Only a code is shown: nothing that could carry an address or a secret.
  ["https://primary.example/?token=fixture", "Admin could not connect to the primary."],
])("shows why the primary was not reached: %s", async (cause, said) => {
  signIn.mockResolvedValue({ ok: false, reason: "unreachable", cause });
  await show("asked-1");
  await type("fixture-password");
  await submit();
  expect(host.querySelector('[data-admin-control="admin-password-error"]')?.textContent).toBe(said);
});
