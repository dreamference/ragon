// What the Work window's own code sends, run through the real `vetOutgoing` (shared/policy.ts) that
// the Electron main process puts on every message (server.ts). The UI's other tests answer from a
// `ScriptedServer` that never vets, so a request the policy refuses, or a payload it rewrites, only
// failed in the packaged app (fake-tests audit row 101).
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { POLICY, vetOutgoing, type PromptSource } from "../../shared/policy";
import { ScriptedServer, type Handler } from "../../ui/src/scripted-server";
import { forkThread, listQueue, reorderQueued, sendMessage, steerQueued, dropQueued, updateQueued } from "../../ui/src/turns";

const NO_PROMPTS: PromptSource = {
  composed: () => {
    throw new Error("no prompt is composed here");
  },
  newScratchFolder: () => {
    throw new Error("no folder is made here");
  },
  scratchFolderOf: () => null,
  airgappedOn: () => false,
  repoCheckout: () => null,
  repoThreadCwd: () => null,
  repoThreadFullAccess: () => false,
  isBridge: () => false,
};

/** A ScriptedServer whose transport vets every message as the main process does, and records what survives. */
class VettedServer extends ScriptedServer {
  vetted: { method?: string; params?: Record<string, unknown> }[] = [];
  override async send(message: object): Promise<void> {
    const out = vetOutgoing(message, new Set<string>(), NO_PROMPTS) as { method?: string; params?: Record<string, unknown> };
    this.vetted.push({ method: out.method, params: out.params });
    return super.send(out);
  }
}

const text = (value: string) => ({ type: "text" as const, text: value, text_elements: [] });
const thread = { id: "t2", name: null, preview: "", turns: [] };
const ok: Handler = () => ({});

describe("the Work window's requests through the real policy", () => {
  it("sends turns, queue edits and forks that the policy lets out unchanged", async () => {
    const server = new VettedServer({
      "turn/start": () => ({ turn: { id: "turn-1" } }),
      "turn/steer": () => ({ turnId: "turn-1" }),
      "thread/queue/add": ok,
      "thread/queue/list": () => ({ data: [{ id: "q1", input: [text("a")], clientUserMessageId: "c" }] }),
      "thread/queue/start": ok,
      "thread/queue/delete": ok,
      "thread/queue/update": ok,
      "thread/queue/reorder": ok,
      "thread/fork": () => ({ thread }),
    });
    const input = [text("hello")];
    expect(await sendMessage(server.client, { threadId: "t", activeTurnId: null, input, model: "m", effort: "high", cwd: "/w" } as never)).toBe("started");
    expect(await sendMessage(server.client, { threadId: "t", activeTurnId: "turn-1", input, followUp: "steer" } as never)).toBe("steered");
    expect(await sendMessage(server.client, { threadId: "t", activeTurnId: "turn-1", input, followUp: "queue" } as never)).toBe("queued");
    const queue = await listQueue(server.client, "t");
    await steerQueued(server.client, "t", "turn-1", queue[0]);
    await updateQueued(server.client, "t", queue[0], "b");
    await reorderQueued(server.client, "t", ["q1"]);
    await dropQueued(server.client, "t", queue[0]);
    await forkThread(server.client, "t", "m");
    // Nothing the window sent was refused (vetOutgoing throws), and each turn/start kept its thread and input.
    expect(server.vetted.map((m) => m.method)).toEqual(expect.arrayContaining(["turn/start", "turn/steer", "thread/queue/add", "thread/fork"]));
    const start = server.vetted.find((m) => m.method === "turn/start")!;
    expect(start.params).toMatchObject({ threadId: "t", model: "m", effort: "high", cwd: "/w", input });
  });

  it("allows every request method the UI's source sends", () => {
    const root = path.resolve(__dirname, "../../ui/src");
    const methods = new Set<string>();
    const walk = (dir: string) => {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const file = path.join(dir, entry.name);
        if (entry.isDirectory()) {
          if (entry.name !== "protocol") walk(file);
        } else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name) && entry.name !== "scripted-server.ts") {
          for (const m of fs.readFileSync(file, "utf8").matchAll(/\brequest(?:<[^>]*>)?\(\s*"([A-Za-z]+\/[A-Za-z/]+|[a-zA-Z]+)"/g)) methods.add(m[1]);
        }
      }
    };
    walk(root);
    expect(methods.size).toBeGreaterThan(40);
    // "GET" is the page's own fetch helper, not an RPC method; initialize is sent by the main process itself.
    const refused = [...methods].filter((m) => m !== "GET" && m !== "initialize" && !POLICY.allowedRequests.has(m));
    expect(refused).toEqual([]);
  });
});
