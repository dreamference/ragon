// A preview page's preload: it takes WebRTC away at `/airgapped on` and gives the page nothing.
import { beforeEach, describe, expect, it, vi } from "vitest";

const electron = vi.hoisted(() => ({ answer: (() => true) as () => unknown, asked: [] as string[], page: {} as Record<string, unknown>, exposed: 0 }));

vi.mock("electron", () => ({
  ipcRenderer: { sendSync: (channel: string) => { electron.asked.push(channel); return electron.answer(); } },
  contextBridge: {
    exposeInMainWorld: () => { electron.exposed += 1; },
    // Run as Electron runs it: from its text, with nothing of this file around it.
    executeInMainWorld: ({ func, args }: { func: (...args: unknown[]) => void; args: unknown[] }) => new Function("globalThis", "args", `(${func.toString()})(...args)`)(electron.page, args),
  },
}));

const load = async (answer: () => unknown) => {
  electron.answer = answer;
  vi.resetModules();
  await import("./preview-preload");
  return Object.keys(electron.page);
};

describe("the preview's preload", () => {
  beforeEach(() => {
    Object.assign(electron, { asked: [], exposed: 0, page: { RTCPeerConnection: 1, webkitRTCPeerConnection: 1, fetch: 1 } });
  });

  it("takes the peer connection away at on", async () => {
    expect(await load(() => true)).toEqual(["fetch"]);
    expect(electron.asked).toEqual(["preview/airgap"]);
  });

  it("leaves the page alone at off", async () => {
    expect(await load(() => false)).toEqual(["RTCPeerConnection", "webkitRTCPeerConnection", "fetch"]);
  });

  it("counts no answer as on", async () => {
    expect(await load(() => undefined)).toEqual(["fetch"]);
    electron.page = { RTCPeerConnection: 1, fetch: 1 };
    expect(await load(() => { throw new Error("no handler"); })).toEqual(["fetch"]);
  });

  it("exposes nothing to the page", async () => {
    await load(() => true);
    expect(electron.exposed).toBe(0);
  });
});
