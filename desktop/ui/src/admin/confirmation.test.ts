import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AdminPreview, Confirmation, StepUpRefused, submit } from "./ActionForm";
import { connectAdmin, webAdminMessage } from "./production";
import { AdminAnswerError, type Action, type AdminTransport, type NodeInfo } from "./transport";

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

  it("says why nothing changed, for each kind of refusal", () => {
    expect(render(h(Confirmation, props))).not.toContain('role="alert"');
    const alert = (extra: object) => /<p role="alert">([^<]*)<\/p>/.exec(render(h(Confirmation, { ...props, ...extra })))?.[1];
    expect(alert({ refused: "proof" })).toBe("Nothing was changed: the password was not accepted. Check it and try again.");
    expect(alert({ refused: "proof", accounts: false }))
      .toBe("Nothing was changed: the node&#x27;s name did not match. If the node was renamed, reload this page and try again.");
    expect(alert({ refused: "locked" })).toBe("Nothing was changed: too many wrong passwords. Try again in ten minutes.");
    expect(alert({ refused: "unavailable" })).toBe("Nothing was changed: your password could not be checked right now. Try again shortly.");
    expect(alert({ refused: "noPassword" })).toContain("has no password to check");
    expect(alert({ refused: "insecureOrigin" })).toContain("plain http");
  });

  it.each([
    [new AdminAnswerError("x", 403), "proof"],
    [new AdminAnswerError("x", 403, true), "noPassword"],
    [new AdminAnswerError("x", 429), "locked"],
    [new AdminAnswerError("x", 503), "unavailable"],
    [new TypeError("Failed to fetch"), "unavailable"],
  ])("never runs the action when the token exchange fails (%s -> %s)", async (failure, reason) => {
    const run = vi.fn();
    const transport = { stepUp: vi.fn().mockRejectedValue(failure), run } as unknown as AdminTransport;
    const request = { node: "primary", action: "node.user.purge", inputs: { name: "kept-person" } };
    const refused = await submit(transport, request, "typed").catch(error => error);
    expect(refused).toBeInstanceOf(StepUpRefused);
    expect(refused.reason).toBe(reason);
    expect(run).not.toHaveBeenCalled();
  });

  it.each([
    ["step_up", 403, "proof"],
    ["node_name", 403, "proof"],
    ["step_up_locked", 429, "locked"],
  ] as const)("reads a run refused with %s after a proof as a %s refusal", async (code, status, reason) => {
    const request = { node: "primary", action: "node.user.purge", inputs: { name: "kept-person" } };
    const refusing = { stepUp: vi.fn().mockResolvedValue("t"), run: vi.fn().mockRejectedValue(new AdminAnswerError("x", status, false, code)) };
    expect((await submit(refusing as unknown as AdminTransport, request, "typed").catch(error => error)).reason).toBe(reason);
  });

  it("leaves a policy or role 403 to a run with a proof as an ordinary failure", async () => {
    const request = { node: "primary", action: "node.user.purge", inputs: { name: "kept-person" } };
    for (const refused of [undefined, "owner_policy"]) {
      const policy = { stepUp: vi.fn().mockResolvedValue("t"), run: vi.fn().mockRejectedValue(new AdminAnswerError("x", 403, false, refused)) };
      expect(await submit(policy as unknown as AdminTransport, request, "typed").catch(error => error)).not.toBeInstanceOf(StepUpRefused);
    }
    const locked = { stepUp: vi.fn().mockResolvedValue("t"), run: vi.fn().mockRejectedValue(new AdminAnswerError("x", 429)) };
    expect(await submit(locked as unknown as AdminTransport, request, "typed").catch(error => error)).not.toBeInstanceOf(StepUpRefused);
    const refusing = { stepUp: vi.fn().mockResolvedValue("t"), run: vi.fn().mockRejectedValue(new AdminAnswerError("x", 403, false, "step_up")) };
    const plain = await submit(refusing as unknown as AdminTransport, request).catch(error => error);
    expect(plain).not.toBeInstanceOf(StepUpRefused);
    const broken = { stepUp: vi.fn().mockResolvedValue("t"), run: vi.fn().mockRejectedValue(new AdminAnswerError("x", 500)) };
    expect(await submit(broken as unknown as AdminTransport, request, "typed").catch(error => error)).not.toBeInstanceOf(StepUpRefused);
  });

  const primaryAnswering = (stepUp: { status: number; body: unknown }, run: { status: number; body: unknown }) => {
    const calls: string[] = [];
    const send = async ({ type }: { type: string }) => {
      calls.push(type);
      if (type === "admin/nodes") return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary" }] } };
      if (type === "admin/catalogue") return { status: 200, body: { actions: { "node.user.purge": { risk: "danger" } } } };
      if (type === "admin/stepUp") return stepUp;
      return run;
    };
    return { calls, send };
  };
  const purgeRequest = { node: "primary", action: "node.user.purge", inputs: { name: "kept-person" } };

  it.each([
    [403, { error: "The password is wrong." }, "proof"],
    [403, { error: "Set a password.", needsPassword: true }, "noPassword"],
    [429, { error: "Too many wrong passwords." }, "locked"],
    [503, { error: "Not ready." }, "unavailable"],
  ])("production transport: a %s step-up answer is a %s refusal and nothing is sent to run", async (status, body, reason) => {
    const primary = primaryAnswering({ status, body }, { status: 200, body: { ok: true, result: { ok: true, summary: "ran" } } });
    const transport = await connectAdmin(primary.send as never, true);
    const refused = await submit(transport, purgeRequest, "typed").catch(error => error);
    expect(refused).toBeInstanceOf(StepUpRefused);
    expect(refused.reason).toBe(reason);
    expect(primary.calls).not.toContain("admin/run");
  });

  it("production transport, accounts off: the primary refusing a stale node name reopens as a refused proof", async () => {
    const primary = primaryAnswering({ status: 404, body: {} }, { status: 403, body: { error: "Type the node's name to confirm.", refused: "node_name" } });
    const transport = await connectAdmin(primary.send as never, false);
    const refused = await submit(transport, purgeRequest, "Old name").catch(error => error);
    expect(refused).toBeInstanceOf(StepUpRefused);
    expect(refused.reason).toBe("proof");
    expect(primary.calls).not.toContain("admin/stepUp");
  });

  it("production transport: an owner-policy 403 to a run after an accepted password is not read as a wrong password", async () => {
    const primary = primaryAnswering({ status: 200, body: { token: "t" } }, { status: 403, body: { error: "The group owner's policy does not allow this." } });
    const transport = await connectAdmin(primary.send as never, true);
    const failed = await submit(transport, purgeRequest, "typed").catch(error => error);
    expect(failed).not.toBeInstanceOf(StepUpRefused);
    expect(failed).toBeInstanceOf(AdminAnswerError);
    expect(primary.calls).toContain("admin/run");
  });

  // The live v1 envelope through the real web transport: the code is in `error.code`, nothing at the top level.
  it.each([
    ["stepUp", 403, "no_password", "noPassword"],
    ["run", 403, "no_password", "noPassword"],
    ["run", 403, "node_name", "proof"],
    ["run", 403, "step_up", "proof"],
    ["run", 429, "step_up_locked", "locked"],
    ["run", 403, "policy_refused", undefined],
  ])("production transport, v1 envelope: a %s answer %s %s is read as %s", async (stage, status, code, reason) => {
    const reply = (at: number, body: unknown) => new Response(JSON.stringify(body), { status: at, headers: { "content-type": "application/json" } });
    const refusedReply = () => reply(status, { error: { code, message: "Refused.", requestId: "r1" } });
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", vi.fn(async (url: string) => {
      if (url.endsWith("/nodes")) return reply(200, { primary: "primary", nodes: [{ id: "primary", name: "Primary" }] });
      if (url.endsWith("/catalogue")) return reply(200, { actions: { "node.user.purge": { risk: "danger" } } });
      if (url.includes("step-up") || url.endsWith("/stepUp")) return stage === "stepUp" ? refusedReply() : reply(200, { token: "t" });
      return refusedReply();
    }));
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      const failed = await submit(transport, purgeRequest, "typed").catch(error => error);
      if (reason) {
        expect(failed).toBeInstanceOf(StepUpRefused);
        expect(failed.reason).toBe(reason);
      } else {
        expect(failed).toBeInstanceOf(AdminAnswerError);
      }
      const asked = vi.mocked(fetch).mock.calls.map(call => String(call[0]));
      expect(asked.some(url => url.startsWith("/api/admin/v1/"))).toBe(true);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("runs with the bound token after an accepted step-up", async () => {
    const run = vi.fn().mockResolvedValue({ summary: "done" });
    const transport = { stepUp: vi.fn().mockResolvedValue("token-1"), run } as unknown as AdminTransport;
    const request = { node: "primary", action: "node.user.purge", inputs: { name: "kept-person" } };
    await expect(submit(transport, request, "proof")).resolves.toEqual({ summary: "done" });
    expect(run).toHaveBeenCalledWith(request, "token-1");
  });
});
