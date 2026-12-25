import { describe, expect, it } from "vitest";
import { remedies } from "./pages/server/startFailure";
import { connectAdmin } from "./production";

// The inputs of `server.start` on a node from before `maxContext` and `noDraft`. Such a node refuses
// the whole start for any field that is not in this list (`_vet_fields` in dreamference/admin/catalogue.py).
const OLDER_NODE = {
  model: "model?", port: "port?", engine: "pick:server.engines?", noGate: "bool", draftModel: "model?",
  numSpeculativeTokens: "int:1..16?", hfToken: "secret?", apiKey: "secret?", tensorize: "bool",
  dockerImage: "pick:server.images?", diffusionModel: "model?", diffusionPort: "port?", noDiffusion: "bool",
  quantization: "pick:server.quantization?", attentionBackend: "pick:server.attention-backend?",
  kvCacheDtype: "pick:server.kv-cache-dtype?", moeBackend: "pick:server.moe-backend?",
  toolCallParser: "pick:server.tool-call-parser?", reasoningParser: "pick:server.reasoning-parser?",
  guidedDecodingBackend: "pick:server.guided-decoding-backend?", numSchedulerSteps: "int:1..64?",
  maxNumBatchedTokens: "int:256..1048576?", enableAutoToolChoice: "bool",
};

async function started(inputs: Record<string, string | number | boolean>) {
  let sent: Record<string, unknown> = {};
  let hash = "";
  const transport = await connectAdmin(async message => {
    if (message.type === "admin/nodes") {
      return { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "One", state: "online" }] } };
    }
    if (message.type === "admin/catalogue") {
      return { status: 200, body: { actions: { "server.start": { risk: "risky", inputs: OLDER_NODE } } } };
    }
    if (message.type === "admin/stepUp") {
      hash = String(message.inputsHash);
      return { status: 200, body: { token: "proof" } };
    }
    if (message.type === "admin/run") sent = message.inputs as Record<string, unknown>;
    return { status: 200, body: { ok: true, result: { summary: "accepted" } } };
  }, true);
  const token = await transport.stepUp({ node: "n1", action: "server.start", inputs }, "sample-proof");
  await transport.run({ node: "n1", action: "server.start", inputs }, token);
  const sorted = JSON.stringify(Object.fromEntries(Object.entries(sent).sort(([a], [b]) => a < b ? -1 : 1)));
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(sorted)));
  return { sent, hash, expected: Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("") };
}

describe("a start on a node older than the start-failure retries", () => {
  it("sends only inputs that node knows, and its step-up proves the same inputs", async () => {
    const { sent, hash, expected } = await started({ port: 8000 });
    expect(Object.keys(sent).filter(name => !Object.hasOwn(OLDER_NODE, name))).toEqual([]);
    expect(sent).toEqual({ port: 8000, noGate: false, tensorize: false, noDiffusion: false, enableAutoToolChoice: false });
    expect(hash).toBe(expected);
  });

  it("still sends the drafter switch when a retry asks for it", async () => {
    const { sent, hash, expected } = await started({ port: 8000, noDraft: true });
    expect(sent.noDraft).toBe(true);
    expect(hash).toBe(expected);
  });
});

describe("a retry through a primary older than the start-failure retries", () => {
  const attempt = { failedPort: 8000, failedContext: 65_536, failedSettings: {}, minContext: 256 };
  const offeredBy = (inputs: Record<string, string>) =>
    (["memory", "gpu", "port"] as const).map(cause => remedies(cause, attempt, Object.keys(inputs)).map(item => item.key));

  it("is offered only with inputs that primary knows", () => {
    expect(offeredBy(OLDER_NODE)).toEqual([[], [], ["other-port"]]);
    expect(offeredBy({ ...OLDER_NODE, maxContext: "int:256..4194304?", noDraft: "bool?" }))
      .toEqual([["smaller-context", "no-drafter"], ["no-drafter"], ["other-port"]]);
  });

  // The page does not present `server.start` on a real node yet, so an action it does present shows the reading.
  it("knows a primary's inputs from the catalogue that primary sent", async () => {
    const acceptedBy = async (restart: Record<string, unknown>) => {
      const transport = await connectAdmin(async message => ({ status: 200, body: message.type === "admin/nodes"
        ? { primary: "n1", nodes: [{ id: "n1", name: "One", state: "online" }] }
        : message.type === "admin/catalogue" ? { actions: { "services.restart": { risk: "risky", ...restart } } } : {} }), true);
      return transport.catalogue("n1").find(action => action.id === "services.restart")?.accepts;
    };
    expect(await acceptedBy({ inputs: { service: "pick:node.services" } })).toEqual(["service"]);
    expect(await acceptedBy({ inputs: { service: "pick:node.services", later: "bool?" } })).toEqual(["service", "later"]);
    expect(await acceptedBy({})).toEqual([]);
  });
});
