// The connection to `ragon app-server` (specs/DREAMFERENCE_RAGON_DESKTOP.md §4.3), the process
// half of the bridge. One server per app, started through the launcher (`ragon app-server`, never a
// bare `codex`) when the app window first asks. Its stdout carries the protocol, one JSON object
// per line, passed to the window as `work://message`; its stderr carries the launcher's own
// messages (the wait for a model server that is still loading), passed as `work://stderr` for the
// start-up screen. What the window sends goes through the policy first (policy.ts), which is also
// what makes Ask threads possible here: the `ask` prompt composed by the launcher, a scratch folder
// under `$CODEX_HOME/ask`, and attachments written into it (ask.ts;
// specs/DREAMFERENCE_RAGON_ASK.md §3).
//
// Spawned as the Codex app spawns its bundled agent: `<resources>/ragon -c features.code_mode_host=true
// app-server`, `LOG_FORMAT=json`, `RUST_LOG=warn`, the resources folder on PATH (for a bundled
// `rg`); never the Codex app's analytics flag.

import { withPathFirst } from "./platform";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { airgapped, airgappedOn, countsAsOn } from "./airgapped";
import { MessagePrompts, askRoot, browserStatusIn, browserSwitchableIn, canonicalRoot, composePrompt, folderOf, forgetIncognito, isFolder, linkThread, markIncognito, sweepIncognito, writeUpload, type ServerInstance, type Upload } from "./ask";
import { deskShellPath, openerFolder } from "./desk-path";
import { ApprovalPolicies } from "./approval-policies";
import { BusyTracker, HeartbeatTurns, approvalReviewConfig, busyMarker, classify, codexHome, findRagon, noRagon, servedModel, slowerMode, clearSlowerMode } from "./bridge";
import { ChildProcess } from "../../shared/server";
import { Producer, TurnTraces, endpoint, telemetryDir, telemetryOn } from "./telemetry";
import { Asked } from "../../ui/src/approval-scope";
import { POLICY, airgapThread, levelMatters, namedPrompt, threadPlace, vetOutgoing } from "../../shared/policy";
import type { BrowserStatus, ForView, Started } from "./api";
import type { RemoteHostAction } from "../../shared/remote-sessions";
import { remoteHostRequest, remoteSessionsEnabled, remoteSessionsRequest } from "./remote-sessions";
import { parseToml } from "./toml";

export interface ServerEvents {
  deliver(message: ForView): void;
  /** A turn started or ended somewhere: the power-save blocker and the busy marker follow it. */
  busyChanged(busy: boolean): void;
}

export interface AppServerOptions {
  /** Require `ragon` to resolve inside `resourcesPath` (unless `RAGON_BIN` is set), never `PATH` or user install dirs. */
  bundledOnly?: boolean;
  /** The release this app is, for the update notice; without it the node is never asked. */
  appVersion?: string;
}

/**
 * Something beside the windows that follows the server (the sync host, sync-host.ts): it sees every
 * protocol message after this process has taken note of it, and answers true only for an answer to
 * one of its own requests, which then reaches no window.
 */
export type ServerObserver = (message: unknown, kind: "serverRequest" | "notification" | "response") => boolean;

/** The desktop owns this opt-in under [features] in the user's config.toml. */
export function updateNoticeEnabled(home: string | null): boolean {
  if (!home) return false;
  try {
    const config = parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8"));
    return (config.features as Record<string, unknown> | undefined)?.desktop_update_notice === true;
  } catch {
    return false;
  }
}

/** Whether a thread's config, as sent, switches browser use on for it (`browserThreadConfig`, policy.json). */
const turnsBrowserOn = (config: unknown): boolean =>
  typeof config === "object" && config !== null
  && Object.entries(POLICY.browserThreadConfig).every(([key, value]) => (config as Record<string, unknown>)[key] === value);

export class AppServer {
  private updateVersion: string | null = null;
  private child: ChildProcess | null = null;
  /** The end of the last server that was stopped. */
  private closing: Promise<void> = Promise.resolve();
  /** The end of every server that was stopped and has not closed yet: a new one can start, and be stopped, before that. */
  private readonly stops = new Set<Promise<void>>();
  /** The name given to the server that runs now, new at every start: its record in the home carries it (ask.ts). */
  private instanceName = "";
  private generation = 0;
  private approvalReviewAdvertised = false;
  private approvalReviewHandshake: Promise<void> | null = null;
  /** What each thread's approval policy was before "Approve for me"; kept with the switch off too, for a thread left in the mode. */
  private approvalPolicies: ApprovalPolicies | null = null;
  private readonly pending = new Set<string>();
  /** What each approval waiting asks for: what an answer is held to as it is written. */
  private readonly asked = new Asked();
  private heartbeatTurns = new HeartbeatTurns();
  /** Thread openers whose new thread works in an Ask folder, by request id: answered, the folder is named after the thread. */
  private readonly openers = new Map<string, string>();
  /** Thread openers sent with browser use switched on, by request id, and the chats they became (`browserStatus`). */
  private readonly browserOpeners = new Set<string>();
  private readonly browserChats = new Set<string>();
  /** The folder each thread works in, as the server named it (`threadPlace`): a thread's air-gap level is read there too. */
  private readonly places = new Map<string, string>();
  /** The working folder the server named for this thread. */
  threadFolder(thread: string): string | undefined {
    return this.places.get(thread);
  }

  /** How the server was started: the same `ragon` and environment compose the named prompts. */
  private launch: { ragon: string; env: NodeJS.ProcessEnv; remoteSessions: boolean } | null = null;
  /** Hosting was on when the release switch went off, so it resumes when the switch is on again. */
  private hostResumes = false;
  private hostFollowing: Promise<void> | null = null;
  private busy = new BusyTracker();
  private marker: string | null = null;
  private observer: ServerObserver | null = null;
  /** The traces of the turns the windows send; null while `[features] telemetry` is off. Read when the server starts. */
  private traces: TurnTraces | null = null;
  private producer: Producer | null = null;
  /** Whether a window has finished the protocol's handshake (`initialized` sent) with this server. */
  private initialized = false;
  /** Whether that handshake asked for `experimentalApi`; null before it. Only the first `initialize` counts for a server. */
  private experimental: boolean | null = null;
  /** How the last server process ended (its status, -1 for a signal); null while none has. The audit's session reads it. */
  lastExit: number | null = null;

  constructor(
    private readonly resourcesPath: string | null,
    private readonly events: ServerEvents,
    private readonly options: AppServerOptions = {},
  ) {}

  /** Starts `ragon app-server` if it is not running. */
  start(): Started {
    const home = codexHome();
    if (this.child) return { served_model: home ? servedModel(home) : null, slower_mode: home ? slowerMode(home) : null, started: false, ask_root: this.askRootFor(home), update_version: this.updateVersion, approve_for_me: this.approvalReviewAvailable(home), ...this.telemetry() };
    const ragon = findRagon(this.resourcesPath, process.env, process.platform, { bundledOnly: this.options.bundledOnly });
    if (!ragon) throw new Error(noRagon("ragon is not installed: build it with `ragon-admin codex build`, or install Ragon"));
    const inherited = this.resourcesPath ? withPathFirst(process.env, this.resourcesPath) : process.env;
    const env: NodeJS.ProcessEnv = { ...inherited, LOG_FORMAT: "json", RUST_LOG: process.env.RUST_LOG ?? "warn" };
    env.RAGON_DESKTOP_APPROVAL_REVIEW = approvalReviewConfig(home) ? "1" : "0";
    const remoteSessions = remoteSessionsEnabled(home);
    delete env.RAGON_DESKTOP_REMOTE;
    if (remoteSessions) {
      env.RAGON_DESKTOP_REMOTE = "1";
    } else {
      env.CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED = "1";
    }
    this.approvalReviewAdvertised = false;
    this.approvalPolicies = home ? new ApprovalPolicies(home) : null;
    let acknowledgeReview: (() => void) | undefined;
    this.approvalReviewHandshake = env.RAGON_DESKTOP_APPROVAL_REVIEW === "1"
      ? new Promise<void>((resolve) => { acknowledgeReview = resolve; })
      : null;
    const updateNoticeVersion = updateNoticeEnabled(home) ? this.options.appVersion : undefined;
    delete env.RAGON_DESKTOP_UPDATE_NOTICE_VERSION;
    if (updateNoticeVersion) env.RAGON_DESKTOP_UPDATE_NOTICE_VERSION = updateNoticeVersion;
    this.updateVersion = null;
    const generation = ++this.generation;
    const flags = ["-c", "features.code_mode_host=true"];
    if (env.RAGON_DESKTOP_APPROVAL_REVIEW === "1") {
      // The reviewer takes only a command that loads no shell profile, so a command that does not ask for a
      // login shell must not get one (the app-server's default is a login shell). It holds for every thread of this
      // server, whatever its mode: a turn cannot carry the setting, and a thread may enter the mode at any turn.
      flags.push("-c", "features.guardian_approval=false", "-c", "allow_login_shell=false");
    }
    this.heartbeatTurns = new HeartbeatTurns();
    this.instanceName = randomBytes(16).toString("hex");
    const child = new ChildProcess(
      { file: ragon, args: [...flags, "app-server"], env: { ...env, CODEX_RAGON_APP_SERVER_INSTANCE: this.instanceName } },
      {
        line: (line) => {
          if (this.generation === generation) this.incoming(line);
        },
        stderr: (line) => {
          if (this.generation !== generation) return;
          if (!this.approvalReviewAdvertised && acknowledgeReview && line === "ragon-desktop-approval-review-v1") {
            this.approvalReviewAdvertised = true;
            acknowledgeReview();
            return;
          }
          const update = updateNoticeVersion && /^ragon-desktop-update: ([\w.+-]+)$/.exec(line);
          if (update) {
            this.updateVersion = update[1];
            this.events.deliver({ channel: "desktop/update", payload: update[1] });
            return;
          }
          this.events.deliver({ channel: "work://stderr", payload: line });
        },
        exit: (code) => this.exited(code),
        started: (pid) => {
          if (home && this.generation === generation) this.marker ??= busyMarker(home, pid);
        },
      },
    );
    this.child = child;
    this.launch = { ragon, env, remoteSessions };
    this.hostResumes = false;
    this.hostFollowing = null;
    this.pending.clear();
    this.openers.clear();
    this.browserOpeners.clear();
    this.browserChats.clear();
    this.places.clear();
    this.initialized = false;
    this.experimental = null;
    this.lastExit = null;
    this.busy = new BusyTracker();
    this.startTraces(home);
    // The launcher writes the label only after it has asked the node (later than this call returns): drop the last start's.
    if (home) clearSlowerMode(home);
    child.start();
    this.marker = home && child.pid ? busyMarker(home, child.pid) : null;
    return { served_model: home ? servedModel(home) : null, slower_mode: home ? slowerMode(home) : null, started: true, ask_root: this.askRootFor(home), ...this.telemetry() };
  }

  /** Says to the page that turns are traced, and nothing while they are not. */
  private telemetry(): { telemetry?: true } {
    return this.traces ? { telemetry: true } : {};
  }

  private startTraces(home: string | null): void {
    this.producer?.close();
    const dir = telemetryOn(home) ? telemetryDir() : null;
    const producer = dir ? new Producer(endpoint(dir, "app")) : null;
    this.producer = producer;
    this.traces = producer ? new TurnTraces((span) => producer.emit(span)) : null;
  }

  private approvalReviewAvailable(home: string | null): boolean {
    return this.approvalReviewAdvertised && this.launch?.env.RAGON_DESKTOP_APPROVAL_REVIEW === "1"
      && approvalReviewConfig(home, true);
  }

  /** Wait briefly for the child process's capability line after initialization. */
  async approvalReviewStatus(): Promise<boolean> {
    if (this.approvalReviewHandshake && !this.approvalReviewAdvertised) {
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([
          this.approvalReviewHandshake,
          new Promise<void>((resolve) => { timer = setTimeout(resolve, 750); }),
        ]);
      } finally {
        clearTimeout(timer);
      }
    }
    return this.approvalReviewAvailable(codexHome());
  }

  /** Where Ask threads' folders are, as the server will name their `cwd` (canonical), so the page can tell Ask threads from Work's projects. */
  private askRootFor(home: string | null): string | null {
    if (!home) return null;
    try {
      return canonicalRoot(askRoot(home));
    } catch {
      return null;
    }
  }

  /** The app's own requests (`request`), by id: their answers stop here and reach no window. */
  private readonly own = new Map<string, (answer: unknown) => void>();
  private ownCount = 0;
  private handoffThread: string | null = null;

  /** While history and Git are being captured, other windows cannot start new work in this chat. */
  async duringHandoff<T>(threadId: string, operation: () => Promise<T>): Promise<T> {
    this.handoffThread = threadId;
    try {
      return await operation();
    } finally {
      this.handoffThread = null;
    }
  }

  /** Whether the thread works now, by what the server said last (`BusyTracker.isWorking`). */
  isWorking(threadId: string): boolean {
    return this.busy.isWorking(threadId);
  }

  /**
   * One request the app itself makes (the sign-in form, login.ts): it is not a window's message and
   * not vetted against the shared policy (which `ragon web` also enforces for browsers), and its
   * answer, matched by an id no window uses, is returned here instead of being delivered.
   */
  request(method: string, params: unknown, timeoutMs = 30_000): Promise<unknown> {
    const child = this.child;
    if (!child || !child.running) return Promise.reject(new Error("the agent's server is not running"));
    const id = `app\u241f${++this.ownCount}`;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.own.delete(JSON.stringify(id));
        reject(new Error(`${method} did not answer`));
      }, timeoutMs);
      this.own.set(JSON.stringify(id), (answer) => {
        clearTimeout(timer);
        resolve(answer);
      });
      if (!child.write({ id, method, params })) {
        clearTimeout(timer);
        this.own.delete(JSON.stringify(id));
        reject(new Error("the agent's server is not running"));
      }
    });
  }

  /** A server started with the switch off cannot host until it is started again. */
  private hosts(): boolean {
    return this.child !== null && this.launch?.remoteSessions === true && remoteSessionsEnabled(codexHome());
  }

  async remoteSessions(action: RemoteHostAction): Promise<unknown> {
    // Asked again by the next look; what the server says of itself is the answer until then.
    if (this.hosts()) await this.followRemoteSwitch().catch(() => {});
    // The person's own choice replaces what was to resume.
    if (this.hosts() && (action.action === "enable" || action.action === "disable")) this.hostResumes = false;
    return remoteSessionsRequest(this, this.hosts(), action);
  }

  /**
   * Makes a running server host other computers only while the release switch is on. Ephemeral both ways:
   * what the person chose under "Allow remote control" stays stored.
   */
  followRemoteSwitch(): Promise<void> {
    const following = this.hostFollowing ??= this.applyRemoteSwitch().finally(() => {
      if (this.hostFollowing === following) this.hostFollowing = null;
    });
    return following;
  }

  private async applyRemoteSwitch(): Promise<void> {
    if (!this.ready || !this.launch?.remoteSessions) return;
    if (this.hosts()) {
      if (!this.hostResumes) return;
      await remoteHostRequest(this, "enable", { ephemeral: true });
      this.hostResumes = false;
      return;
    }
    const { status } = await remoteHostRequest(this, "status/read") as { status: string };
    if (status === "disabled") return;
    this.hostResumes = true;
    await remoteHostRequest(this, "disable", { ephemeral: true });
  }

  private incoming(line: string): void {
    if (line.trim() === "") return;
    const [kind, value] = classify(line);
    // Before anything is withheld: what a request ends is over, whoever answers the newer one.
    for (const { id, thread } of kind.kind === "notProtocol" ? [] : this.asked.take(value)) {
      this.pending.delete(JSON.stringify(id));
      const over = { method: "serverRequest/resolved", params: { threadId: thread, requestId: id } };
      this.observer?.(over, "notification");
      this.events.deliver({ channel: "work://message", payload: over });
    }
    if (kind.kind === "response") {
      const key = JSON.stringify((value as { id?: unknown }).id);
      const resolve = this.own.get(key);
      if (resolve) {
        this.own.delete(key);
        resolve(value);
        return;
      }
    }
    const place = kind.kind === "notProtocol" ? null : threadPlace(value);
    if (place) this.places.set(place.thread, place.cwd);
    if (kind.kind === "response" || kind.kind === "notification") this.approvalPolicies?.incoming(value);
    switch (kind.kind) {
      case "notProtocol":
        // Fails loudly: something wrote on the protocol channel.
        this.events.deliver({ channel: "work://protocol-error", payload: line });
        return;
      case "serverRequest":
        // A heartbeat turn's automation_update is the run's to answer, never a window's.
        if (this.heartbeatTurns.withholds(value)) return;
        this.pending.add(kind.key);
        break;
      case "notification": {
        const params = (value as { params?: unknown }).params;
        this.traces?.notification(kind.method, params);
        this.heartbeatTurns.observe(kind.method, params);
        // A request the server resolved (answered in another window, or ended with its turn) takes no answer any more.
        if (kind.method === "serverRequest/resolved" && typeof params === "object" && params !== null && "requestId" in params) {
          this.pending.delete(JSON.stringify((params as { requestId: unknown }).requestId));
        }
        if (this.busy.observe(kind.method, params)) {
          if (this.marker) {
            try {
              this.busy.syncMarker(this.marker);
            } catch {
              // The marker is a courtesy to Night Shift; the turn goes on without it.
            }
          }
          this.events.busyChanged(this.busy.isBusy);
        }
        break;
      }
      case "response": {
        this.traces?.response(value);
        // A thread that works in an Ask folder: once the server names it, so is the folder.
        const key = JSON.stringify((value as { id?: unknown }).id);
        const folder = this.openers.get(key);
        this.openers.delete(key);
        const thread = (value as { result?: { thread?: { id?: unknown } } }).result?.thread?.id;
        if (this.browserOpeners.delete(key) && typeof thread === "string") this.browserChats.add(thread);
        const home = codexHome();
        if (folder && home && typeof thread === "string") {
          try {
            linkThread(askRoot(home), thread, folder);
          } catch {
            // The thread still works in its folder; only resuming it there later needs the link.
          }
        }
        break;
      }
    }
    // The observer's own answers stop here; everything else goes on to the windows as before.
    if (this.observer && this.observer(value, kind.kind) && kind.kind === "response") return;
    if (kind.kind === "response") this.restoreAskFoldersForView(value);
    this.events.deliver({ channel: "work://message", payload: value });
  }

  /** A copied profile retains the relative thread links even when its recorded paths have moved. */
  private restoreAskFoldersForView(value: unknown): void {
    const { result } = value as { result?: { thread?: unknown; data?: unknown } };
    const home = codexHome();
    if (!result || !home) return;
    const threads = Array.isArray(result.data) ? result.data : [result.thread];
    for (const thread of threads) {
      if (!thread || typeof thread.id !== "string" || typeof thread.cwd !== "string" || !path.isAbsolute(thread.cwd)) continue;
      const name = path.basename(thread.cwd);
      if (path.basename(path.dirname(thread.cwd)) !== "ask" || !/^(q|chat)-[0-9a-f]+$/.test(name)) continue;
      const folder = folderOf(askRoot(home), thread.id);
      if (folder && path.basename(folder) === name) thread.cwd = folder;
    }
  }

  /** Follows every message from the server beside the windows (one observer: the sync host); null stops. */
  observe(observer: ServerObserver | null): void {
    this.observer = observer;
  }

  private exited(code: number | null): void {
    this.lastExit = code ?? -1;
    this.traces?.disconnected();
    this.child = null;
    this.approvalReviewAdvertised = false;
    this.approvalReviewHandshake = null;
    this.initialized = false;
    this.experimental = null;
    this.pending.clear();
    this.asked.clear();
    this.openers.clear();
    this.browserOpeners.clear();
    this.browserChats.clear();
    this.own.clear();
    this.places.clear();
    this.busy = new BusyTracker();
    if (this.marker) {
      try {
        this.busy.syncMarker(this.marker);
      } catch {
        // Nothing to remove.
      }
      this.marker = null;
    }
    this.events.busyChanged(false);
    this.events.deliver({ channel: "work://exit", payload: code });
  }

  /**
   * Sends one protocol message: a request, the `initialized` notification, or an answer to a
   * server request. A named prompt's text is read before vetting, since composing runs `ragon`.
   * `waitedMs` is how long the page held it (a thread that had to load first), for the turn's trace.
   */
  async send(message: unknown, waitedMs?: unknown): Promise<void> {
    const home = codexHome();
    const launch = this.launch;
    if (!this.child || !launch) throw new Error("the agent's server is not running");
    // Without a home folder there is no Ask root: a named prompt is refused, Work goes on.
    const root = home ? askRoot(home) : "";
    const name = namedPrompt(message);
    if (name && !home) throw new Error("ragon's home folder is unknown: HOME is not set");
    // The app-server's environment without its log settings, which are the server's alone: the
    // composed text is stdout, whole.
    const { LOG_FORMAT: _format, RUST_LOG: _level, ...composeEnv } = launch.env;
    const prompt = name ? { name, text: await composePrompt(launch.ragon, name, root, composeEnv) } : null;
    // The configured air-gap level, for what it decides: installs, imports, thread openers. A
    // `ragon airgapped` that did not answer counts as on: refusing an install is the safe side.
    // A request refused at `on` that names a thread (a `!` command) is judged by that thread's level,
    // in this folder and in the thread's own, failing closed (`airgappedOn` in airgapped.ts).
    const thread = airgapThread(message);
    const level = thread === null && levelMatters(message) ? await airgapped(launch.ragon, null) : null;
    const on = thread !== null
      ? await airgappedOn(launch.ragon, thread, this.places.get(thread) ?? null)
      : level !== null && countsAsOn(level);
    // A thread opener that works in a desk folder gets the desk environment first on its PATH: the
    // launcher decides (`ragon desk shell-path`), the policy sets it (shared/policy.ts).
    const opener = openerFolder(message, POLICY.threadOpeners);
    const desk = opener ? await deskShellPath(launch.ragon, opener.cwd, opener.view, launch.env) : null;
    const deskPaths = new Map<string, string>(opener && desk ? [[opener.cwd, desk]] : []);
    const prompts = new MessagePrompts(root, prompt, on, deskPaths, home ? browserSwitchableIn(home, this.instance()) : false);
    // From here to the write nothing else runs: an approval is held to what its card showed (`seen`),
    // by the last message the server wrote. A refused one leaves the request waiting.
    const refused = this.asked.refusal(message);
    if (refused) throw new Error(refused);
    const vetted = vetOutgoing(message, this.pending, prompts);
    delete vetted.seen;
    const child = this.child;
    if (!child || !child.running) throw new Error("the agent's server is not running");
    const method = typeof vetted.method === "string" ? vetted.method : null;
    const params = vetted.params as Record<string, unknown> | null | undefined;
    if (this.handoffThread && params?.threadId === this.handoffThread &&
        (method === "turn/start" || method === "turn/steer" || method?.startsWith("thread/queue/"))) {
      throw new Error("Wait for this chat handoff to finish.");
    }
    const mode = params?.permissions === ":approve-for-me";
    if (method === "turn/start" || method === "thread/settings/update" || (method && POLICY.threadOpeners.has(method))) {
      if (params?.approvalsReviewer === "auto_review" || params?.approvalsReviewer === "guardian_subagent") {
        delete params.approvalsReviewer;
      }
      if (mode) {
        if (!this.approvalReviewAvailable(home)) throw new Error("Approve for me needs a local reviewer and the feature switch.");
        if ("sandbox" in params || "sandboxPolicy" in params) {
          throw new Error("Approve for me uses the workspace permission profile.");
        }
        params.permissions = ":workspace";
        params.approvalsReviewer = "auto_review";
      } else if (params && this.launch?.env.RAGON_DESKTOP_APPROVAL_REVIEW === "1" &&
        (method === "turn/start" || method === "thread/fork" || (method === "thread/settings/update" && "permissions" in params))) {
        params.approvalsReviewer = "user";
      }
    }
    if (params) this.approvalPolicies?.outgoing(vetted.id, method, params, mode);
    const cwd = params?.cwd;
    if (method && POLICY.threadOpeners.has(method) && "id" in vetted && typeof cwd === "string" && isFolder(root, cwd)) {
      this.openers.set(JSON.stringify(vetted.id), cwd);
    }
    // What was really sent, not what the page asked: only such a chat may be called one with the browser.
    if ("id" in vetted && turnsBrowserOn(params?.config)) this.browserOpeners.add(JSON.stringify(vetted.id));
    // A trace the page named is never taken: this process gives the turn its own (OBSERVABILITY O2).
    delete vetted.trace;
    this.traces?.begin(vetted, waitedMs);
    if (!child.write(vetted)) {
      this.traces?.unsent(vetted.id);
      throw new Error("the agent's server is not running");
    }
    if (method === "initialize") this.experimental ??= (params?.capabilities as { experimentalApi?: unknown } | null | undefined)?.experimentalApi === true;
    if (method === "initialized" && !("id" in vetted)) this.initialized = true;
  }

  /** The server that runs now, as its records name it. */
  private instance(): ServerInstance | null {
    const pid = this.child?.pid;
    return pid === undefined ? null : { pid, instance: this.instanceName };
  }

  /** Browser use as this server has it: its own record, and the chats it was switched on for. */
  browserStatus(): BrowserStatus {
    const home = codexHome();
    return { ...browserStatusIn(home ?? "", home ? this.instance() : null), chats: [...this.browserChats] };
  }

  /** Writes an attachment into an Ask thread's folder; answers where it landed. */
  upload(upload: Upload): { path: string; bytes: number } {
    const home = codexHome();
    if (!home) throw new Error("ragon's home folder is unknown: HOME is not set");
    return writeUpload(askRoot(home), upload);
  }

  /** Incognito questions (DESKTOP_PARITY_CLAUDE §4.3): marks a question's folder, deletes it when left, sweeps what is left over. */
  incognito(action: "mark" | "forget" | "sweep", thread = ""): boolean | number | string {
    const home = codexHome();
    if (!home) throw new Error("ragon's home folder is unknown: HOME is not set");
    const root = askRoot(home);
    if (action === "mark") return markIncognito(root, thread);
    if (action === "forget") return forgetIncognito(root, thread);
    return sweepIncognito(root);
  }

  /** Kills the server and removes its busy marker; the next `start` starts a fresh one. Settles when it has closed, for a later call too. */
  stop(): Promise<void> {
    this.generation += 1;
    if (this.child) {
      const stop = this.closing = this.child.stop();
      this.stops.add(stop);
      void stop.then(() => this.stops.delete(stop));
    }
    return this.closing;
  }

  /** Settles when every server that was stopped has closed, not only the last one. */
  async allStopped(): Promise<void> {
    await Promise.all(this.stops);
  }

  get running(): boolean {
    return this.child !== null;
  }

  /** Running and past the handshake a window makes: requests of this process's own (the sync host's) may go now. */
  get ready(): boolean {
    return this.child !== null && this.initialized;
  }

  /** Whether this server sends its requests whole: it leaves `additionalPermissions` out for a client that did not ask for `experimentalApi`. */
  get whole(): boolean {
    return this.experimental === true;
  }
}
