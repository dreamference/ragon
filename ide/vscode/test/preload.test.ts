// The webview preload: request ids, answers, errors, events left alone (T-I4, spec §3.3).
import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { describe, expect, it } from "vitest";

type Listener = (event: { data: unknown }) => void;

function load() {
  const posted: unknown[] = [];
  const listeners: Listener[] = [];
  const window: Record<string, unknown> = {
    addEventListener: (_name: string, listener: Listener) => listeners.push(listener),
  };
  const source = readFileSync(new URL("../media/preload.js", import.meta.url), "utf8");
  runInNewContext(source, { window, acquireVsCodeApi: () => ({ postMessage: (m: unknown) => posted.push(m) }) });
  const bridge = window.electronBridge as { sendMessageFromView(m: unknown): Promise<unknown> };
  const deliver = (data: unknown) => listeners.forEach((l) => l({ data }));
  return { window, posted, bridge, deliver };
}

describe("the webview preload", () => {
  it("sets the window type to ide", () => {
    expect(load().window.ragonWindowType).toBe("ide");
  });

  it("sends each host message with its own request id and resolves it with the matching answer", async () => {
    const { posted, bridge, deliver } = load();
    const first = bridge.sendMessageFromView({ type: "work/target" });
    const second = bridge.sendMessageFromView({ type: "work/airgapped", thread: null });
    expect(posted).toEqual([
      { ragonRequest: 1, message: { type: "work/target" } },
      { ragonRequest: 2, message: { type: "work/airgapped", thread: null } },
    ]);
    deliver({ ragonReply: 2, result: "second" });
    deliver({ ragonReply: 1, result: "first" });
    expect(await first).toBe("first");
    expect(await second).toBe("second");
  });

  it("rejects a request the host answers with an error", async () => {
    const { bridge, deliver } = load();
    const pending = bridge.sendMessageFromView({ type: "git/status" });
    deliver({ ragonReply: 1, error: "not in the editor" });
    await expect(pending).rejects.toThrow("not in the editor");
  });

  it("ignores events, unknown ids and foreign messages", async () => {
    const { bridge, deliver } = load();
    const pending = bridge.sendMessageFromView({ type: "work/start" });
    deliver({ channel: "work://message", payload: {} });
    deliver({ ragonReply: 99, result: "stray" });
    deliver(null);
    deliver("text");
    deliver({ ragonReply: 1, result: "ok" });
    expect(await pending).toBe("ok");
  });

  it("has no path for a dropped file and no open target", () => {
    const { bridge } = load();
    const b = bridge as unknown as { pathForFile(): string; openTarget(): null };
    expect(b.pathForFile()).toBe("");
    expect(b.openTarget()).toBeNull();
  });
});
