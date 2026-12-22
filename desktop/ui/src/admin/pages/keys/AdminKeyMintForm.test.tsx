// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { en } from "../../english";
import { mockPrimary, type AdminTransport } from "../../transport";
import { AdminKeyMintForm } from "./AdminKeyMintForm";
import { keysText as text } from "./english";
import { adminKeyMintAction } from "./keys";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it("retries a step-up challenge and keeps the minted value when inventory refresh rejects", async () => {
  const mock = mockPrimary();
  const run = vi.fn<AdminTransport["run"]>()
    .mockResolvedValueOnce({ stepUp: "required", risk: "danger" })
    .mockResolvedValueOnce({ summary: "", once: { key: "sample-once-value" } });
  const onMint = vi.fn(async () => { throw new Error("Inventory unavailable"); });
  const transport = { ...mock, run, stepUp: async () => "sample-proof" };
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const input = (selector: string, value: string) => {
    const field = host.querySelector<HTMLInputElement>(selector)!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  };
  try {
    await act(async () => root.render(
      <AdminKeyMintForm action={adminKeyMintAction} node={mock.nodes[0]} transport={transport} onMint={onMint} />,
    ));
    await act(async () => {
      input('[data-ask-id="admin.key.mint.name"]', "audit");
      input('[data-ask-id="admin.key.mint.expires"]', "7d");
      const actions = host.querySelector<HTMLSelectElement>("select[multiple]")!;
      actions.options[0].selected = true;
      actions.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await act(async () => {
      host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    const confirm = async () => {
      await act(async () => input('input[type="password"]', "sample-password"));
      await act(async () => { host.querySelector<HTMLButtonElement>(".dialog-buttons .danger-button")!.click(); });
    };
    await confirm();
    expect(run).toHaveBeenCalledOnce();
    expect(onMint).not.toHaveBeenCalled();
    expect(host.querySelector('dialog [role="status"]')?.textContent).toBe(en.stepNeeded);
    expect(host.querySelector('dialog [role="alert"]')?.textContent).toBe(en.stepRefused);
    expect(host.querySelector<HTMLInputElement>('input[type="password"]')?.value).toBe("");

    await confirm();
    expect(run).toHaveBeenCalledTimes(2);
    expect(onMint).toHaveBeenCalledOnce();
    expect(host.querySelector("output")?.textContent).toBe("sample-once-value");
    expect(host.querySelector('[role="status"]')?.textContent).toBe(text.mintCreated);
    expect(host.querySelector('[role="alert"]')).toBeNull();
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
