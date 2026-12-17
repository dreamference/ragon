import { describe, expect, it } from "vitest";
import { connectAdmin } from "./production";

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
        ? { primary: "n1", nodes: [{ id: "n1", name: "One" }] }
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
