import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AdminPreview, Confirmation, StepUpRefused, submit } from "./ActionForm";
import type { Action, AdminTransport, NodeInfo } from "./transport";

const node: NodeInfo = { id: "primary", name: "Primary", state: "online" };
const purge: Action = {
  id: "node.user.purge", area: "accounts", label: "Delete permanently", risk: "danger", inputs: {},
  effect: target => `Permanently delete kept-person and their kept data now on ${target}'s primary accounts store.`,
  command: () => "ragon-admin node user purge kept-person",
};
const props = { action: purge, inputs: {}, node, accounts: true, confirm() {}, close() {} };
const at = (html: string, text: string) => {
  const index = html.indexOf(text);
  expect(index, text).toBeGreaterThanOrEqual(0);
  return index;
};

describe("destructive confirmation", () => {
  it("reads consequence, target, password, then Cancel beside the named action", () => {
    const html = render(h(Confirmation, { ...props, verb: "Delete kept-person permanently",
      details: h("p", null, "Without this, kept-person can be restored until 2026-01-01 UTC.") }));
    const effect = at(html, "Permanently delete kept-person");
    const deadline = at(html, "restored until 2026-01-01 UTC");
    const password = at(html, "Your account password");
    const row = at(html, 'class="dialog-buttons"');
    const cancel = at(html, ">Cancel</button>");
    const named = at(html, ">Delete kept-person permanently</button>");
    expect(effect < deadline && deadline < password && password < row && row < cancel && cancel < named).toBe(true);
    expect(html).toContain('type="button"');
    expect(html).toContain('class="danger-button" disabled=""');
    expect(html).not.toContain("sample");
  });

  it("describes the dialog by its consequence and labels it by its title", () => {
    const html = render(h(Confirmation, props));
    const described = /aria-describedby="([^"]+)"/.exec(html)?.[1];
    expect(described).toBeTruthy();
    expect(html).toContain(`id="${described}"><p>Permanently delete`);
    expect(html).toContain('aria-label="Delete permanently"');
    expect(html).toContain("<h2>Delete permanently</h2>");
  });

  it("keeps the sample wording for the preview only", () => {
    const preview = render(h(AdminPreview.Provider, { value: true }, h(Confirmation, props)));
    expect(preview).toContain("Enter a sample password");
    expect(preview).not.toContain("Your account password");
  });

  it("asks for the node's name instead of a password with accounts off", () => {
    const html = render(h(Confirmation, { ...props, accounts: false }));
    expect(html).toContain("Type Primary to confirm.");
    expect(html).not.toContain('type="password"');
    expect(html).toContain(">Delete permanently on Primary</button>");
  });

  it("says nothing changed when the typed proof was refused", () => {
    expect(render(h(Confirmation, props))).not.toContain('role="alert"');
    expect(render(h(Confirmation, { ...props, refused: true })))
      .toContain('<p role="alert">Nothing was changed: what you typed was not accepted. Check it and try again.</p>');
  });

  it("never runs the action when the step-up is refused", async () => {
    const run = vi.fn();
    const transport = { stepUp: vi.fn().mockRejectedValue(new Error("403")), run } as unknown as AdminTransport;
    const request = { node: "primary", action: "node.user.purge", inputs: { name: "kept-person" } };
    await expect(submit(transport, request, "wrong")).rejects.toBeInstanceOf(StepUpRefused);
    expect(run).not.toHaveBeenCalled();
  });

  it("runs with the bound token after an accepted step-up", async () => {
    const run = vi.fn().mockResolvedValue({ summary: "done" });
    const transport = { stepUp: vi.fn().mockResolvedValue("token-1"), run } as unknown as AdminTransport;
    const request = { node: "primary", action: "node.user.purge", inputs: { name: "kept-person" } };
    await expect(submit(transport, request, "proof")).resolves.toEqual({ summary: "done" });
    expect(run).toHaveBeenCalledWith(request, "token-1");
  });
});
