// @vitest-environment happy-dom
// The test kit's `settled`: a clean-up waits for the answers still running before it removes folders (Windows refuses to
// remove a folder a running git stands in, EPERM).
import { afterEach, describe, expect, it } from "vitest";

import { inflight, installMain, sent, settled } from "./desktopMain.testkit";

afterEach(() => {
  delete window.electronBridge;
  delete window.ragonWindowType;
  sent.length = 0;
});

describe("settled", () => {
  it("waits until the main process has answered what the page sent", async () => {
    let release: () => void = () => undefined;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    installMain(null, async () => { await gate; return null; });
    const answer = window.electronBridge!.sendMessageFromView({ type: "git/slow" });
    expect(inflight()).toBe(1);
    let ended = false;
    const waited = settled().then(() => { ended = true; });
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(ended, "still waiting while the answer is in flight").toBe(false);
    release();
    await waited;
    await answer;
    expect(inflight()).toBe(0);
  });

  it("does not wait for a message a test holds back on purpose", async () => {
    installMain(null, undefined, () => new Promise(() => undefined));
    void window.electronBridge!.sendMessageFromView({ type: "git/slow" });
    expect(inflight()).toBe(1);
    await settled(50);
  });

  it("is at once when nothing is in flight, and says so when an answer of the real code never ends", async () => {
    installMain(null, () => new Promise(() => undefined));
    await settled();
    void window.electronBridge!.sendMessageFromView({ type: "git/slow" });
    await expect(settled(50)).rejects.toThrow(/still running/);
  });
});
