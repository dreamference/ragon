// The preview tab (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.9, Phase 3 item 4): a page shown
// in a `WebContentsView` laid over the tab's body, on a session of its own (`persist:ragon-
// preview`, its own cookies and history), with the rules of preview-rules.ts applied to every
// request and every navigation before anything connects. Nothing of the app reaches the page: its
// preload only takes WebRTC away at `/airgapped on` (preview-guard.ts), `sandbox`, `contextIsolation`, no Node, no permission granted (camera, microphone,
// location, notifications, clipboard), no pop-up window. A download asks where to save every time
// and is refused from a blocked site or at `/airgapped on`. Comment mode runs a picker in an
// isolated world of the page and hands the clicked element back. Developer tools only with
// Settings › Browser › Developer mode.

import * as path from "node:path";

import { BrowserWindow, WebContentsView, session, type Session, type WebContents } from "electron";

import { PREVIEW_AIRGAP_CHANNEL, PeerGuard } from "./preview-guard";
import { PICK_SCRIPT, consoleLine, decide, inward, type Decision, type SiteChoice } from "./preview-rules";

/**
 * The proxy the preview session holds while any tab is at `/airgapped on`: a proxy auto-config script
 * that answers DIRECT for loopback (a dev server loads as ever) and fails every other address, so it
 * never connects anywhere, not even to a dead proxy's port. Chromium does not fall back to a direct
 * connection when the script fails. The request rules cannot see a peer connection's STUN or TURN
 * traffic; the page has no peer connection at `on` (preview-guard.ts), and this proxy stands behind that.
 */
export const AIR_GAP_PAC = [
  "function FindProxyForURL(url, host) {",
  '  if (host === "localhost" || host === "127.0.0.1" || host === "[::1]" || host === "::1") return "DIRECT";',
  '  throw new Error("air gap");',
  "}",
].join("\n");
export const AIR_GAP_PROXY = { mode: "pac_script" as const, pacScript: `data:application/x-ns-proxy-autoconfig,${encodeURIComponent(AIR_GAP_PAC)}` };

export const PREVIEW_PARTITION = "persist:ragon-preview";

/** The isolated world comment mode's picker runs in (anything but 0, the page's own). */
const PICK_WORLD = 1307;

/** How often an open tab's air-gap level is asked again, for a change made outside the app (`ragon`, a project's setting). */
const RECHECK_MS = 15_000;

export interface PreviewEvent {
  id: string;
  kind: "state" | "ask" | "blocked" | "download" | "key";
  url?: string;
  title?: string;
  loading?: boolean;
  canGoBack?: boolean;
  canGoForward?: boolean;
  site?: string;
  reason?: string;
  error?: string | null;
  key?: string;
}

/** Shortcuts the window's tab area answers even while the previewed page has the focus (§2.19's preview keys). */
const FORWARDED: Record<string, string> = {
  "Ctrl+W": "closeTab", "Ctrl+T": "previewOpen", "Ctrl+L": "addressBar", "Ctrl+R": "previewReload", "Ctrl+Shift+R": "previewReloadHard",
  "Alt+ArrowLeft": "previewBack", "Alt+ArrowRight": "previewForward", "Ctrl+Shift+>": "commentMode", "Ctrl+Shift+.": "commentMode",
  "Ctrl+Shift+C": "copyUrl",
};

export interface PreviewSettings {
  sites: Record<string, SiteChoice>;
  devTools: boolean;
}

interface Preview {
  view: WebContentsView;
  window: BrowserWindow;
  thread: string | null;
  /** The project folder, whose own `dreamference.toml` may say `on`. */
  cwd: string | null;
  airgapOn: boolean;
  /** Keeps WebRTC from the page while the tab is at `on`. */
  guard: PeerGuard;
  /** The tab's last update (see `update`), and the recheck that waits for its turn. */
  updating: Promise<void>;
  recheck: Promise<void> | null;
  /** Set while `end` waits for the page's renderer to be gone. */
  gone: (() => void) | null;
  /** The empty page the guard started the view on is the history's first entry: dropped once a real page is there. */
  blankFirst: boolean;
  pendingNavigation: { url: string; site: string } | null;
  /** The page's recent console messages and errors, oldest first (the agent's console tool, desktop/ui/src/windowtools.ts). */
  console: string[];
}

/** Why a tab at `on` loads nothing when its page's WebRTC could not be taken away. */
const UNGUARDED = "airgapped is on, and WebRTC could not be turned off in this page";

/** How many console lines each preview keeps, and how long one may be. */
const CONSOLE_KEPT = 400;

export class Previews {
  private readonly previews = new Map<string, Preview>();
  /** Where the page last asked a tab's view to be, before the view existed (an empty tab's first address). */
  private readonly placements = new Map<string, { bounds: { x: number; y: number; width: number; height: number }; visible: boolean }>();
  /** Sites allowed for this run of the app only (Allow once). */
  private readonly once = new Set<string>();
  /** The last site a tab asked about, so one blocked page asks once, not once per image. */
  private readonly asked = new Map<string, string>();
  private configured: Session | null = null;
  private rechecking: ReturnType<typeof setInterval> | null = null;
  /** Whether the session holds the air-gap proxy now, and the change in flight (changes run one after another). */
  private proxyDead = false;
  private proxying: Promise<void> = Promise.resolve();

  constructor(
    private readonly emit: (window: BrowserWindow, event: PreviewEvent) => void,
    private readonly settings: () => PreviewSettings,
    private readonly airgapOn: (thread: string | null, cwd: string | null) => Promise<boolean>,
  ) {}

  /** The preview session's own rules, set once: every request is decided before it connects. */
  private session(): Session {
    if (this.configured) return this.configured;
    const ses = session.fromPartition(PREVIEW_PARTITION);
    ses.setPermissionRequestHandler((_contents, _permission, callback) => callback(false));
    ses.setPermissionCheckHandler(() => false);
    ses.setSpellCheckerEnabled(false);
    ses.webRequest.onBeforeRequest({ urls: ["<all_urls>"] }, (details, callback) => {
      const found = this.byContents(details.webContentsId ?? -1);
      // A request from no preview of ours (a service worker, a stray) has nothing to answer to: refused.
      if (!found) return callback({ cancel: !details.url.startsWith("devtools:") });
      let decision = this.decision(found[1], details.url);
      if (decision.verdict === "allow" && inward(decision, details.resourceType, details.frame?.origin, found[1].view.webContents.getURL())) {
        decision = { ...decision, verdict: "block", reason: "a page from the internet does not reach this machine or the local network" };
      }
      if (decision.verdict !== "allow") this.refused(found[0], found[1], decision);
      callback({ cancel: decision.verdict !== "allow" });
    });
    // Chromium resolves names a page hints at (`<link rel="dns-prefetch">`, links) without a request
    // the rules above would see: every page of the preview says not to (DESKTOP_PARITY §5's audit found it).
    ses.webRequest.onHeadersReceived({ urls: ["<all_urls>"] }, (details, callback) => {
      callback({ responseHeaders: { ...details.responseHeaders, "X-DNS-Prefetch-Control": ["off"] } });
    });
    ses.on("will-download", (event, item, contents) => {
      const found = this.byContents(contents.id);
      const decision = found ? this.decision(found[1], item.getURL()) : null;
      if (!found || !decision || decision.verdict !== "allow") {
        event.preventDefault();
        if (found && decision) this.emit(found[1].window, { id: found[0], kind: "blocked", site: decision.site, reason: `A download was refused: ${decision.reason}` });
        return;
      }
      // No save path set: Electron asks where to save it, which is the user's approval of this download.
      item.setSaveDialogOptions({ title: "Save the download from the preview" });
      this.emit(found[1].window, { id: found[0], kind: "download", url: item.getURL(), site: decision.site });
    });
    this.configured = ses;
    return ses;
  }

  /** Puts the session's proxy where the tabs' air-gap levels say: the air-gap one while any tab is at `on`, the system's otherwise. */
  private syncProxy(): Promise<void> {
    this.proxying = this.proxying.then(async () => {
      const dead = [...this.previews.values()].some((preview) => preview.airgapOn);
      if (dead === this.proxyDead) return;
      this.proxyDead = dead;
      const ses = this.session();
      await ses.setProxy(dead ? AIR_GAP_PROXY : { mode: "system" });
      // What a page already had open goes through the old setting; it closes, so the new one decides.
      if (dead) await ses.closeAllConnections();
    }).catch(() => {});
    return this.proxying;
  }

  /**
   * Runs one update of a tab after the ones before it: the question for its level, what the answer changes, and
   * the start of the load that depends on it. A slow answer can so never undo a later one. An update does not
   * wait for its page to load: a page that never ends loading would keep the tab at its old level.
   */
  private update(id: string, preview: Preview, change: () => Promise<void>): Promise<void> {
    const run = preview.updating.then(async () => {
      if (this.previews.get(id) === preview && !preview.view.webContents.isDestroyed()) await change();
    });
    preview.updating = run.catch(() => {});
    return run;
  }

  /** The guard ended by itself (its debugger was detached): held again, and the page loaded again, since it may have used the gap. */
  private regain(id: string, preview: Preview): Promise<void> {
    return this.update(id, preview, async () => {
      if (preview.guard.holds) return;
      await this.syncGuard(id, preview);
      if (this.previews.get(id) !== preview || !preview.guard.holds) return;
      await this.end(id, preview);
      if (this.previews.get(id) === preview && !preview.view.webContents.isDestroyed()) preview.view.webContents.reload();
    });
  }

  private byContents(id: number): [string, Preview] | null {
    for (const entry of this.previews) if (!entry[1].view.webContents.isDestroyed() && entry[1].view.webContents.id === id) return entry;
    return null;
  }

  private decision(preview: Preview, url: string): Decision {
    const decision = decide(url, this.settings().sites, this.once, preview.airgapOn);
    // At `on`, a page that could still open a peer connection loads nothing.
    if (decision.verdict === "allow" && preview.airgapOn && !preview.guard.holds) return { ...decision, verdict: "block", reason: UNGUARDED };
    return decision;
  }

  /**
   * Asks a tab's air-gap level and puts its page's WebRTC and the session's proxy where it says; resolves
   * with whether the tab turned `on`. The page a tab had open when it turned is ended, and the caller loads
   * it, or the next address, again. Only from an `update`.
   */
  private async level(id: string, preview: Preview): Promise<boolean> {
    const was = preview.airgapOn;
    preview.airgapOn = await this.airgapOn(preview.thread, preview.cwd);
    await Promise.all([this.syncGuard(id, preview), this.syncProxy()]);
    const turned = preview.airgapOn && !was;
    if (turned) await this.end(id, preview);
    return turned;
  }

  /**
   * Ends the page a tab has open, with every connection it made. Without its constructors it keeps a peer
   * connection it already has, and a load alone does not end it: the old page lives until the new address
   * answers, and stays when that is a place in the same page. The guard's script outlives the renderer.
   * Done when the renderer is gone: a load before that ends the whole app (a Chromium check, measured on
   * Electron 42).
   */
  private async end(id: string, preview: Preview): Promise<void> {
    const contents = preview.view.webContents;
    if (this.previews.get(id) !== preview || contents.isDestroyed() || !contents.getURL() || contents.isCrashed()) return;
    // 0 is no process: nothing to end, and for `kill` it means the app's own.
    const renderer = contents.getOSProcessId();
    if (!(renderer > 0)) return;
    const gone = new Promise<void>((resolve) => { preview.gone = resolve; });
    try {
      // Not `forcefullyCrashRenderer`, which asks the renderer: a stuck one would stay, and each leaves a crash dump.
      process.kill(renderer, "SIGKILL");
    } catch {
      // It has just ended by itself: its event is on the way.
    }
    await gone;
    preview.gone = null;
  }

  private async syncGuard(id: string, preview: Preview): Promise<void> {
    const contents = preview.view.webContents;
    if (this.previews.get(id) !== preview || contents.isDestroyed()) return;
    if (!preview.airgapOn) return preview.guard.release();
    if (preview.guard.holds) return;
    if (!contents.getURL()) preview.blankFirst = true;
    try {
      await preview.guard.hold();
    } catch {
      // The page may still have WebRTC: it ends here, and decision() refuses the next load until the guard holds.
      if (this.previews.get(id) !== preview || contents.isDestroyed()) return;
      await this.end(id, preview);
      if (this.previews.get(id) !== preview || contents.isDestroyed()) return;
      this.emit(preview.window, { id, kind: "blocked", site: this.decision(preview, contents.getURL()).site, reason: UNGUARDED });
    }
  }

  private refused(id: string, preview: Preview, decision: Decision): void {
    if (this.asked.get(id) === `${decision.verdict}:${decision.site}`) return;
    this.asked.set(id, `${decision.verdict}:${decision.site}`);
    this.emit(preview.window, { id, kind: decision.verdict === "ask" ? "ask" : "blocked", site: decision.site, reason: decision.reason });
  }

  private state(id: string, preview: Preview, error: string | null = null): void {
    const contents = preview.view.webContents;
    if (contents.isDestroyed()) return;
    if (preview.blankFirst && ["", "about:blank"].includes(contents.getURL())) return;
    this.emit(preview.window, {
      id, kind: "state", url: contents.getURL(), title: contents.getTitle(), loading: contents.isLoading(),
      canGoBack: !preview.blankFirst && contents.navigationHistory.canGoBack(), canGoForward: contents.navigationHistory.canGoForward(), error,
    });
  }

  /** A preview tab: a view over the window's tab body, hidden until the page says where. */
  async open(window: BrowserWindow, id: string, url: string, thread: string | null, cwd: string | null = null): Promise<void> {
    if (this.previews.has(id)) return this.navigate(id, url, thread, cwd);
    const view = new WebContentsView({
      webPreferences: {
        partition: PREVIEW_PARTITION,
        preload: path.join(__dirname, "preview-preload.cjs"),
        // The preload in every frame, not only the page's own. The sandbox stays: no frame gets Node.
        nodeIntegrationInSubFrames: true,
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        webSecurity: true,
        spellcheck: false,
        devTools: this.settings().devTools,
      },
    });
    this.session();
    const contents = view.webContents;
    // Held as `on` until its level is known.
    const guard = new PeerGuard(contents, () => void this.regain(id, preview));
    const preview: Preview = { view, window, thread, cwd, airgapOn: true, guard, updating: Promise.resolve(), recheck: null, gone: null, blankFirst: false, pendingNavigation: null, console: [] };
    contents.ipc.on(PREVIEW_AIRGAP_CHANNEL, (event) => { event.returnValue = preview.airgapOn; });
    this.previews.set(id, preview);
    if (!this.rechecking) {
      this.rechecking = setInterval(() => void this.recheck().catch(() => {}), RECHECK_MS);
      this.rechecking.unref?.();
    }
    view.setVisible(false);
    window.contentView.addChildView(view);
    // The tab's body is already laid out: the view goes there at once, not at the next layout change.
    const placed = this.placements.get(id);
    if (placed) this.place(id, placed.bounds, placed.visible);
    // A peer connection's STUN and TURN traffic never passes the request rules above: no UDP for it at
    // `off` (at `on` the page cannot make one).
    contents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
    // A page's new window opens in the same tab, if the rules let it.
    contents.setWindowOpenHandler(({ url: target }) => {
      if (this.decision(preview, target).verdict === "allow") void contents.loadURL(target);
      else this.refused(id, preview, this.decision(preview, target));
      return { action: "deny" };
    });
    const refuse = (event: { preventDefault: () => void }, target: string, topLevel: boolean) => {
      const decision = this.decision(preview, target);
      if (topLevel) preview.pendingNavigation = decision.verdict === "ask" ? { url: target, site: decision.site } : null;
      if (decision.verdict === "allow") return;
      event.preventDefault();
      this.refused(id, preview, decision);
    };
    contents.on("will-navigate", (event) => refuse(event, event.url, true));
    contents.on("will-redirect", (event) => refuse(event, event.url, event.isMainFrame));
    contents.on("will-frame-navigate", (event) => refuse(event, event.url, event.isMainFrame));
    contents.on("did-navigate", (_event, url) => {
      if (!preview.blankFirst || url === "about:blank") return;
      preview.blankFirst = false;
      contents.navigationHistory.clear();
    });
    // A page that asks to stay when it is left keeps its open connections: not at `on`.
    contents.on("will-prevent-unload", (event) => {
      if (preview.airgapOn) event.preventDefault();
    });
    for (const name of ["did-navigate", "did-navigate-in-page", "page-title-updated", "did-start-loading", "did-stop-loading"] as const) {
      contents.on(name as "did-stop-loading", () => this.state(id, preview));
    }
    contents.on("before-input-event", (event, input) => {
      if (input.type !== "keyDown") return;
      const key = input.key.length === 1 ? input.key.toUpperCase() : input.key;
      // The page's `Ctrl` is ⌘ on a Mac (desktop/ui/src/keymap.ts).
      const command = process.platform === "darwin" ? input.meta : input.control;
      const chord = [command ? "Ctrl" : "", input.alt ? "Alt" : "", input.shift ? "Shift" : "", key].filter(Boolean).join("+");
      const action = FORWARDED[chord];
      if (!action) return;
      event.preventDefault();
      this.emit(window, { id, kind: "key", key: action });
    });
    const keep = (line: string) => {
      preview.console.push(line);
      if (preview.console.length > CONSOLE_KEPT) preview.console.splice(0, preview.console.length - CONSOLE_KEPT);
    };
    contents.on("console-message", (...args: unknown[]) => keep(consoleLine(args[0], ...args.slice(1))));
    contents.on("render-process-gone", (_event, details) => {
      // Not from inside the event: Chromium is still taking the renderer down.
      if (preview.gone) setImmediate(preview.gone);
      else keep(`[error] the page's renderer ended: ${details.reason}`);
    });
    contents.on("destroyed", () => preview.gone?.());
    contents.on("did-fail-load", (_event, code, description, failed, isMainFrame) => {
      if (code !== -3) keep(`[error] could not load ${failed}: ${description} (${code})`);
      // -3 is an aborted load (a navigation replaced it, or the rules cancelled it and said why).
      if (isMainFrame && code !== -3) this.state(id, preview, `${description} (${failed})`);
    });
    window.on("closed", () => {
      this.previews.delete(id);
      void this.syncProxy();
      if (!contents.isDestroyed()) contents.close();
      if (!this.previews.size && this.rechecking) {
        clearInterval(this.rechecking);
        this.rechecking = null;
      }
    });
    await this.navigate(id, url, thread, cwd);
  }

  async navigate(id: string, url: string, thread: string | null, cwd: string | null = null): Promise<void> {
    const preview = this.previews.get(id);
    if (!preview) return;
    let loading: Promise<void> | null = null;
    await this.update(id, preview, async () => {
      preview.thread = thread;
      preview.cwd = cwd;
      const turned = await this.level(id, preview);
      // The tab closed while its level was asked.
      const contents = preview.view.webContents;
      if (this.previews.get(id) !== preview || contents.isDestroyed()) return;
      this.asked.delete(id);
      const decision = this.decision(preview, url);
      preview.pendingNavigation = decision.verdict === "ask" ? { url, site: decision.site } : null;
      if (decision.verdict !== "allow") {
        this.refused(id, preview, decision);
        if (turned) contents.reload();
        return;
      }
      loading = contents.loadURL(url).catch(() => {
        // An address that opens no page (a download) leaves the old one, with what it opened at `off`.
        if (turned && !contents.isDestroyed() && !contents.isLoading()) contents.reload();
      });
    });
    await loading;
  }

  /**
   * Asks each tab's air-gap level again (`/airgapped` changed it, or the timer above). The session's rules
   * read the level a tab holds, so a page opened at `off` would otherwise go on fetching, opening sockets
   * and loading images after `on`. A tab that turns `on` loads again: what it had open (a socket, a
   * stream) closes, and every request of the new load is decided at `on`.
   */
  async recheck(): Promise<void> {
    await Promise.all([...this.previews].map(([id, preview]) => {
      // One that has not asked yet will see what this one would.
      preview.recheck ??= this.update(id, preview, async () => {
        preview.recheck = null;
        if (await this.level(id, preview) && this.previews.get(id) === preview && !preview.view.webContents.isDestroyed()) {
          this.asked.delete(id);
          preview.view.webContents.reload();
        }
      });
      return preview.recheck;
    }));
  }

  /** Allow once (this run of the app) and retry the approved navigation. */
  async allowOnce(id: string, site: string): Promise<void> {
    this.once.add(site);
    const preview = this.previews.get(id);
    if (preview?.pendingNavigation?.site === site) await this.reload(id);
    else if (preview) {
      this.asked.delete(id);
      preview.view.webContents.reload();
    }
  }

  /** Retries an allowed address or reloads the page. A hard reload skips the cache. */
  async reload(id: string, fresh = false): Promise<void> {
    const preview = this.previews.get(id);
    if (!preview) return;
    const pending = preview.pendingNavigation;
    if (!fresh && pending && this.decision(preview, pending.url).verdict === "allow") {
      await this.navigate(id, pending.url, preview.thread, preview.cwd);
      return;
    }
    this.asked.delete(id);
    if (fresh) preview.view.webContents.reloadIgnoringCache();
    else preview.view.webContents.reload();
  }

  go(id: string, step: "back" | "forward"): void {
    const history = this.previews.get(id)?.view.webContents.navigationHistory;
    if (step === "back" && history?.canGoBack()) history.goBack();
    if (step === "forward" && history?.canGoForward()) history.goForward();
  }

  /** Where the tab's body is in the window, in the page's pixels; hidden when another tab, a dialog or the layout covers it. */
  place(id: string, bounds: { x: number; y: number; width: number; height: number }, visible: boolean): void {
    this.placements.set(id, { bounds, visible });
    const preview = this.previews.get(id);
    if (!preview) return;
    preview.view.setBounds({ x: Math.round(bounds.x), y: Math.round(bounds.y), width: Math.max(0, Math.round(bounds.width)), height: Math.max(0, Math.round(bounds.height)) });
    preview.view.setVisible(visible);
  }

  /** Comment mode: resolves with the element the user clicks in the page, or null (Escape). */
  async pick(id: string): Promise<unknown> {
    const preview = this.previews.get(id);
    if (!preview) return null;
    preview.view.webContents.focus();
    return preview.view.webContents.executeJavaScriptInIsolatedWorld(PICK_WORLD, [{ code: PICK_SCRIPT }], true);
  }

  devTools(id: string): void {
    const contents: WebContents | undefined = this.previews.get(id)?.view.webContents;
    if (!contents || !this.settings().devTools) throw new Error("turn on Developer mode in Settings › Browser first, then open a new preview tab");
    contents.openDevTools({ mode: "detach" });
  }

  /** The console of the previews of a thread (or every preview when it has none), for the agent's console tool. */
  consoles(thread: string | null): { url: string; lines: string[] }[] {
    const all = [...this.previews.values()].filter((preview) => !preview.view.webContents.isDestroyed());
    const own = thread ? all.filter((preview) => preview.thread === thread) : [];
    return (own.length ? own : all).map((preview) => ({ url: preview.view.webContents.getURL(), lines: [...preview.console] }));
  }

  close(id: string): void {
    this.placements.delete(id);
    const preview = this.previews.get(id);
    if (!preview) return;
    this.previews.delete(id);
    void this.syncProxy();
    this.asked.delete(id);
    if (!preview.window.isDestroyed()) preview.window.contentView.removeChildView(preview.view);
    if (!preview.view.webContents.isDestroyed()) preview.view.webContents.close();
  }

  /** Settings › Browser › Clear: cookies, storage and cache of every preview. */
  async clear(): Promise<void> {
    const ses = this.session();
    await ses.clearStorageData();
    await ses.clearCache();
  }
}
