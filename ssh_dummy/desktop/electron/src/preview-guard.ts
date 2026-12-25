// WebRTC in a preview page at `/airgapped on`: the page has none. A peer connection's traffic (the
// lookup of its TURN server's name, the multicast DNS its host candidates send) passes neither the
// session's request rules nor its proxy, so the page must not be able to create one. Chromium has no
// setting that takes it away, so the constructors are deleted from every document before the page's
// script runs, by two means that each reach frames the other does not (measured on Electron 42):
//
//  - this guard, over the DevTools protocol: a script Chromium evaluates whenever a document's
//    script context is created. It reaches the frames a page can touch the moment it makes them
//    (about:blank, srcdoc, same-origin), where a preload runs late or never. A frame in another
//    process is held at its start until it has the script too.
//  - the preview's preload (preview-preload.ts): a sandboxed srcdoc frame has a process of its own
//    and is not held at its start, but its preload runs before its script.
//
// Workers need neither: RTCPeerConnection does not exist there.
import type { WebContents } from "electron";

/** The channel the preload asks its tab's level on, answered at once. */
export const PREVIEW_AIRGAP_CHANNEL = "preview/airgap";

/** The constructors a page at `on` does not have. */
export const PEER_CONSTRUCTORS = ["RTCPeerConnection", "webkitRTCPeerConnection"] as const;

const WITHHOLD_SCRIPT = `for (const name of ${JSON.stringify(PEER_CONSTRUCTORS)}) delete globalThis[name];`;

const AUTO_ATTACH = {
  autoAttach: true,
  waitForDebuggerOnStart: true,
  flatten: true,
  filter: [{ type: "worker", exclude: true }, { type: "service_worker", exclude: true }, { type: "shared_worker", exclude: true }, {}],
};

/** How long the renderer may take to answer: one that never does counts as not held. */
const ANSWER_MS = 5_000;

type GuardedContents = Pick<WebContents, "debugger" | "getURL" | "isCrashed" | "isDestroyed" | "loadURL">;

export class PeerGuard {
  private armed = false;
  private listening = false;

  /** `lost` is called when the guard ended without being released: the page is no longer held. */
  constructor(private readonly contents: GuardedContents, private readonly lost: () => void) {}

  /** Whether every document of the page is without a peer connection now, and stays so. */
  get holds(): boolean {
    return this.armed;
  }

  /** Takes the peer connection from the open page's documents and from every later one. Throws when it cannot. */
  async hold(): Promise<void> {
    if (this.armed) return;
    const { debugger: protocol } = this.contents;
    this.listen();
    try {
      // The script is kept by the page's renderer: a view that has none yet gets one, on an empty page.
      if (!this.contents.getURL() || this.contents.isCrashed()) await inTime(this.contents.loadURL("about:blank"));
      if (!protocol.isAttached()) protocol.attach("1.3");
      await inTime(this.arm());
      if (!protocol.isAttached()) throw new Error("the page's debugger ended");
      this.armed = true;
    } catch (error) {
      this.release();
      throw error;
    }
  }

  /** Gives later documents their peer connection back (`/airgapped off`). */
  release(): void {
    this.armed = false;
    if (!this.contents.isDestroyed() && this.contents.debugger.isAttached()) this.contents.debugger.detach();
  }

  private listen(): void {
    if (this.listening) return;
    this.listening = true;
    this.contents.debugger.on("detach", () => {
      if (!this.armed) return;
      this.armed = false;
      this.lost();
    });
    this.contents.debugger.on("message", (_event, method, params: { sessionId?: string }) => {
      if (method !== "Target.attachedToTarget" || !params.sessionId) return;
      // A frame whose script could not be placed is never let go: it stays empty.
      void this.arm(params.sessionId).catch(() => {});
    });
  }

  /** Places the script in one target; a frame (`sessionId`) starts only after it has it, which is why the last command waits. */
  private async arm(sessionId?: string): Promise<void> {
    const send = (method: string, params: object = {}) => this.contents.debugger.sendCommand(method, params, sessionId);
    await Promise.all([
      send("Page.enable"),
      send("Page.addScriptToEvaluateOnNewDocument", { source: WITHHOLD_SCRIPT, runImmediately: true }),
      send("Target.setAutoAttach", AUTO_ATTACH),
    ]);
    if (sessionId) await send("Runtime.runIfWaitingForDebugger");
  }
}

function inTime<T>(work: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  const late = new Promise<never>((_resolve, reject) => {
    timer = setTimeout(() => reject(new Error("the page did not answer")), ANSWER_MS);
  });
  return Promise.race([work, late]).finally(() => clearTimeout(timer));
}
