import { afterEach, describe, expect, it, vi } from "vitest";
import { StepUpRefused, submit } from "./ActionForm";
import { connectAdmin, webAdminMessage } from "./production";

// The acting paths stay covered: these tests run with the app's Ask action switch on (askSwitch.test.ts has it off).
vi.mock("./askSwitch", () => ({ ASK_ACTIONS_IN_APP: true, ASK_IN_APP: true }));

// The node hashes its own serialization of the inputs: sorted keys, every omitted boolean false,
// non-ASCII unescaped (`hash_of` in ragon-rs/web/tests/admin.rs, `canonical_inputs` in rest.rs).
const WIRE = '{"noForge":false,"noWeb":true}';
const NAMED = '{"name":"z\u00fcrich \\"a\\"/b"}';

describe("the step-up inputs hash", () => {
  it("is the SHA-256 of the node's canonical JSON, whatever order the form gave", async () => {
    let sent = "";
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/stepUp") {
        sent = String(message.inputsHash);
        return { status: 200, body: { token: "proof" } };
      }
      return { status: 200, body: message.type === "admin/nodes"
        ? { primary: "n1", askMode: "acting", nodes: [{ id: "n1", name: "One" }] }
        : { actions: {} } };
    }, true);
    const sha = async (text: string) => Array.from(new Uint8Array(
      await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text))), byte => byte.toString(16).padStart(2, "0")).join("");
    await transport.stepUp({ node: "n1", action: "node.enable", inputs: { noWeb: true } }, "sample-proof");
    expect(sent).toBe(await sha(WIRE));
    await transport.stepUp({ node: "n1", action: "node.user.reset", inputs: { name: 'z\u00fcrich "a"/b' } }, "sample-proof");
    expect(sent).toBe(await sha(NAMED));
  });
});

describe("a reviewed Ask request on the web page", () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  it("goes to v1 as reviewed (its node, its key, its ticket) while other account commands go to the primary", async () => {
    const calls: { url: string; headers: Record<string, string>; body: Record<string, unknown> }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      const body = typeof init.body === "string" ? JSON.parse(init.body) as Record<string, unknown> : {};
      calls.push({ url, headers: (init.headers ?? {}) as Record<string, string>, body });
      const reply = url === "/api/admin/nodes"
        ? { primary: "n1", askMode: "acting", nodes: [{ id: "n1", name: "One" }, { id: "n2", name: "Two" }] }
        : url === "/api/admin/catalogue"
          ? { actions: { "node.user.reset": { risk: "danger", inputs: { name: "text" } } } }
          : url.endsWith("/session/step-ups") ? { token: "proof" } : { id: "feedface00000001", state: "queued" };
      return new Response(JSON.stringify(reply), { status: 200, headers: { "content-type": "application/json" } });
    });
    const transport = await connectAdmin(webAdminMessage, true);
    const ask = { ticket: "t-1", idempotencyKey: "00000000-0000-4000-8000-000000000001", confirm: "reset", confirmTarget: "ana" };
    const last = () => calls[calls.length - 1];

    await transport.stepUp({ node: "n2", action: "node.user.reset", inputs: { name: "ana" }, ask }, "sample-proof");
    expect(last().body.node).toBe("n2");
    // The step-up names the review it confirms, so the node audits it as the box's request.
    expect(last().headers["Admin-Review"]).toBe("t-1");
    expect(last().body.ask).toBeUndefined();
    await transport.run({ node: "n2", action: "node.user.reset", inputs: { name: "ana" }, ask }, "proof").catch(() => undefined);
    expect(last().url).toContain("/api/admin/v1/nodes/n2/accounts:reset");
    expect(last().headers["Idempotency-Key"]).toBe(ask.idempotencyKey);
    expect(last().headers["Admin-Review"]).toBe("t-1");
    expect(last().body.confirmPhrase).toBe("reset");

    await transport.stepUp({ node: "n2", action: "node.user.reset", inputs: { name: "ana" } }, "sample-proof");
    expect(last().body.node).toBe("n1");
    expect(last().headers["Admin-Review"]).toBeUndefined();
    await transport.run({ node: "n2", action: "node.user.reset", inputs: { name: "ana" } }, "proof").catch(() => undefined);
    expect(last().url).toContain("/api/admin/v1/nodes/n1/accounts:reset");
    expect(last().headers["Admin-Review"]).toBeUndefined();
  });
});

describe("the step-up on a plain-http LAN origin (Ask row 89, r7 class)", () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  it("refuses visibly, sends no admin/stepUp request and runs nothing when crypto.subtle is missing", async () => {
    // A non-loopback http origin exposes no crypto.subtle; the confirm used to die with a TypeError and read as "try again".
    vi.stubGlobal("crypto", {});
    const sent: string[] = [];
    const transport = await connectAdmin(async message => {
      sent.push(String(message.type));
      return { status: 200, body: message.type === "admin/nodes"
        ? { primary: "n1", askMode: "acting", nodes: [{ id: "n1", name: "One" }] }
        : { actions: { "node.user.reset": { risk: "danger", inputs: { name: "text" } } } } };
    }, true);
    const ask = { ticket: "t-1", idempotencyKey: "00000000-0000-4000-8000-000000000001" };
    const request = { node: "n1", action: "node.user.reset", inputs: { name: "ana" }, ask };
    const error = await submit(transport, request, "sample-proof").catch((e: unknown) => e);
    expect(error).toBeInstanceOf(StepUpRefused);
    expect((error as StepUpRefused).reason).toBe("insecureOrigin");
    expect(sent).not.toContain("admin/stepUp");
    expect(sent).not.toContain("admin/run");
  });
});
