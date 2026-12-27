import { serverActions } from "./pages/server/serverActions";
import { ACCOUNT_TOKEN_KEY } from "../account";
import type { MoveTransport } from "./pages/nodes/move/moveFlow";
import type { Authority } from "./pages/nodes/authority/authority";
import type { PairingApi } from "./pages/nodes/pairing/api";
import type { AccountState } from "../account";
import { en, type Area } from "./english";
import { helpEn } from "./help/helpText";
import { mockAudit, type AuditQuery } from "./pages/audit/auditSource";
import { forgeText } from "./pages/forge/english";
import {
  allowsDeveloperAction,
  developerActions,
  isDeveloperActionId,
  LONG_DEVELOPER_ACTIONS,
  NETWORK_DEVELOPER_ACTIONS,
  registerDeveloperHelp,
  type SourceCapability,
} from "./pages/developer/developer";
import {
  hostActions,
  MANUAL_INSTALL_COMMAND,
  MANUAL_REMOVE_COMMAND,
  registerHostHelp,
  type BundleJobStatus,
  type DownloadedBundle,
  type HostCheckItem,
} from "./pages/host/host";
import { mockLabs, type LabsSource } from "./pages/labs/labsSource";
import {
  isSidecarsActionId,
  LONG_SIDECAR_ACTIONS,
  NETWORK_SIDECAR_ACTIONS,
  registerSidecarsHelp,
  sidecarsActions,
  type MockSidecarNode,
  type SidecarId,
} from "./pages/sidecars/sidecars";
import {
  ADMIN_KEY_MINT,
  adminKeyMintAction,
  keysActions,
  mockKeysStopAction,
  registerKeysHelp,
  type AdminKeyEntry,
  type AdminKeyScope,
  type KeysRegularEntry,
  type MockKeysState,
} from "./pages/keys/keys";

/**
 * Ask's mode on the node (`askMode` on the nodes answer, the node's `RAGON_ASK_ACTING`). Only `acting` holds
 * review cards; anything else, or no answer, is `advisor` (fail closed).
 */
export type AskMode = "acting" | "advisor";

/**
 * An Ask message that acts or controls an action (review, cancel, a reviewed run or step-up): only an acting node
 * is sent one, and only by an app built with ASK_ACTIONS_IN_APP. Questions and the reference (`askAdmin`,
 * `adminReference`) are not acting messages; every other Ask message is, also one that is added later.
 */
export function isAskActing(message: { type: string } & Record<string, unknown>): boolean {
  // A run or step-up confirming a review carries its ticket as `ask`; any message that carries one is Ask's.
  return message.ask !== undefined || (message.type.startsWith("admin/v1/ask") && message.type !== "admin/v1/askAdmin");
}

/** An Ask request refused on the page because the node is an advisor (nothing was sent). */
export class AskAdvisorError extends Error {
  readonly refused = "ask_advisor";
  constructor() {
    super("ask_advisor");
  }
}

/** An Ask request held back because the node's mode could not be read (nothing was sent; it may be tried again). */
export class AskModeUnknownError extends Error {
  readonly refused = "ask_mode_unknown";
  constructor() {
    super("ask_mode_unknown");
  }
}

export type Session = Pick<AccountState, "reachable" | "accounts" | "local" | "signedIn" | "user" | "role" | "apiKey">;
export function canAdmin(s: Session | null): s is Session {
  return !!s?.reachable && !s.apiKey && (s.accounts ? s.signedIn && !!s.user && s.role === "admin" : s.local);
}

/**
 * The desktop app opens no Admin on a node without accounts: the server admits Admin there only to the owner
 * session of the node itself, which the app's own session is not. The node says so (accounts off), so the app
 * shows one sentence instead of asking the primary and ending in "Primary unreachable".
 */
export function adminOnlyInBrowser(host: "electron" | "web" | string, s: Session | null): boolean {
  return host === "electron" && !!s?.reachable && !s.apiKey && s.accounts === false;
}

// Installed by the web bridge on the node's page. Native sessions use their own transport.
const deviceSession = () => (globalThis as typeof globalThis & {
  ragonDeviceSession?: { check(): Promise<{ token: string | null; refused: boolean }> };
}).ragonDeviceSession;

const storedAccountToken = () => localStorage.getItem(ACCOUNT_TOKEN_KEY);
const accountAccess = async () => deviceSession()?.check() ?? { token: storedAccountToken(), refused: false };

/** The role that the stored web account's token names, checked by nobody: only for what the page offers. */
export function storedAccountRole(): string | null {
  try {
    const claims = (storedAccountToken() ?? "").split(".")[1].replace(/-/g, "+").replace(/_/g, "/");
    const role = JSON.parse(atob(claims))["https://api.openai.com/auth"].chatgpt_plan_type;
    return typeof role === "string" ? role : null;
  } catch {
    return null;
  }
}

export async function accountToken(): Promise<string | null> {
  return (await accountAccess()).token;
}

/** The gate's setup document, outside the Admin API: what says whether this node has accounts. */
const nodeSetup = () => fetch("/ragon/v1/setup", { cache: "no-store" });

// The web Account page uses the same signed-in profile. A missing profile cannot attest locality.
export async function webSession(): Promise<Session | "refused" | null> {
  const { token, refused } = await accountAccess();
  if (refused) return "refused";
  if (!token) {
    // A failed renewal is distinct from a browser that has no stored credential.
    if (storedAccountToken()) return null;
    // The web server does not serve /ragon/v1/info (it is the gate's own document): never probe it.
    const setup = await nodeSetup();
    if (!setup.ok) return null;
    // `local` alone only says the caller is the node's loopback; the setup document must also say accounts are off.
    const doc = await setup.json();
    if (doc.accounts !== false || doc.local !== true) return null;
    return { accounts: false, local: true, signedIn: false, reachable: true, apiKey: false, role: null, user: null };
  }
  if (token.startsWith("sk-ragon-")) return null;
  const reply = await fetch("/ragon/v1/users/me", {
    headers: { Authorization: `Bearer ${token}` }, cache: "no-store", redirect: "error",
  });
  if (storedAccountToken() !== token) return null;
  if (reply.status === 401 || reply.status === 403) {
    const { error } = (await reply.json().catch(() => null)) ?? {};
    // The secondary, Windows forwarder and browser guard can all fail closed during an outage.
    const unavailable = error?.code === "accounts_unavailable"
      || (typeof error === "string" ? error : error?.message) === "authentication server unreachable";
    return unavailable || storedAccountToken() !== token ? null : "refused";
  }
  if (!reply.ok) return null;
  const profile = await reply.json();
  if (storedAccountToken() !== token || typeof profile.username !== "string" || profile.service || profile.forwarder) return null;
  return { accounts: true, local: false, signedIn: true, reachable: true, apiKey: false,
    role: profile.role, user: profile.username };
}

/**
 * A browser that no account of this node will ever stand for: signed in with an API key, or on a node without accounts
 * (also reached over the network, where `webSession` answers null). Its Workspace preferences are the browser's own.
 * It says nothing about what the browser may do.
 */
export async function webBrowserOnly(): Promise<boolean | null> {
  const { token, refused } = await accountAccess();
  if (refused) return false;
  if (token) return token.startsWith("sk-ragon-");
  if (storedAccountToken()) return false;
  const setup = await nodeSetup();
  return setup.ok ? (await setup.json()).accounts === false : null;
}

/**
 * Which account this browser's words belong to, as account.ts `windowOwner`: null when no sign-in is confirmed (refused, or not
 * answered for) and the node did not say that it has no accounts. The page's origin is its node.
 */
export async function webWindowOwner(session: Session | "refused" | null): Promise<string | null> {
  const node = globalThis.location?.origin;
  if (!node || node === "null" || session === "refused") return null;
  if (session) {
    if (!session.reachable) return null;
    if (session.signedIn) return session.user?.trim() ? JSON.stringify(["account", node, session.user]) : null;
    return session.accounts === false && session.local ? JSON.stringify(["no accounts", node]) : null;
  }
  const token = (await accountToken()) ?? storedAccountToken();
  return token?.startsWith("sk-ragon-") ? JSON.stringify(["API key", node, token]) : null;
}

export type Inputs = Record<string, string | boolean | number | null | File | string[] | Record<string, number | boolean>>;
export interface NodeInfo {
  publicCertificateWarning?: string;
  publicSignInCounts?: [number, number];
  /** The internet page's name while it is on (PW-54). */
  publicPage?: string;
  id: string;
  name: string;
  state: "online" | "offline" | "unknown";
  hasSource?: boolean;
  sources?: { codex: boolean; desktop: boolean };
}
export interface Action {
  id: string; area: Area; label: string; risk: "read" | "change" | "risky" | "danger";
  inputs: Record<string, { label: string; kind: string | string[]; choiceLabel?(value: string): string }>;
  cuts?: boolean;
  /** The inputs the connected primary's catalogue lists for this action. It refuses a request that names any other. */
  accepts?: readonly string[];
  catalogueForm?: {
    unavailable?: string;
    validate(inputs: Inputs, picks: (list: string) => string[]): string | null;
    target(node: NodeInfo, inputs: Inputs): string;
  };
  /** Raises the class for inputs the page can see (the early dialog); the primary's resolved risk decides. */
  when?: (inputs: Inputs) => "risky" | "danger" | undefined;
  effect: (node: string, inputs: Inputs) => string;
  command: (inputs: Inputs) => string;
}
export interface Request {
  node: string; action: string; inputs: Inputs; ask?: AskSubmission;
  /** The node's name as typed on the page's confirmation of a protection switched off (`typedNodeName`). */
  nodeName?: string;
  /** The primary this was made for (`madeForPrimary`): what concerns the whole fleet is refused when another one, or
   * none, is known by the time it is sent. Left out, it is made at the call. An empty string: none was known. */
  primary?: string;
}
/** A protection switched off (owner Q76b): its confirmation also asks for the node's name, typed, with the
 * password when accounts are on. The server's list is `TYPED_NODE_NAME` in ragon-rs/web/src/admin/mod.rs. */
const TYPED_NODE_NAME: readonly (readonly [string, string, string])[] = [["airgap.set", "level", "off"]];
export const typedNodeName = (action: string, inputs: Inputs): boolean =>
  TYPED_NODE_NAME.some(([id, field, value]) => id === action && inputs[field] === value);
/** The Ask Ragon box's proposal (ADMIN_UI §18.2): one catalogue action for one node and the administrator's words. Nothing in it is trusted. */
export interface AskReviewRequest {
  node: string; action: string; inputs: Inputs; words: string;
  /** The conversation's review of this proposal (askAdmin `review.id`): a ticket is issued only for what it showed. */
  review?: string;
  /** For the page-offered undo: the spent ticket of the box action it reverses. */
  undo?: string;
}
/** A page input the box never carries: the page's masked or file control supplies it at confirmation. */
export interface AskPageInput { field: string; required: boolean }
/** One frozen server-resolved fleet member bound into a `fleet.run` review. */
export interface AskFleetMember { id: string; name: string; revision: string }
export type AskCancelState = "cancelled" | "used" | "running" | "unknown";
export interface AskCancelReceipt {
  idempotencyKey: string;
  receiptId?: string;
  state: "running" | "succeeded" | "job" | "failed";
  summary?: string;
  job?: string;
}
export type AdminOperationState =
  | "queued"
  | "running"
  | "cancelling"
  | "cancelled"
  | "succeeded"
  | "failed"
  | "interrupted"
  | "unknown";
export interface AdminOperationStatus {
  id: string;
  node: string;
  action?: string;
  state: AdminOperationState;
  summary?: string;
  error?: string;
}
export type AskCancelTarget = string | { review: string; intent?: boolean; ticket?: string };

export interface AskCancelResult {
  cancelled: boolean;
  state: AskCancelState;
  receipt?: AskCancelReceipt;
}
/** The primary's review of a proposal: what the trusted page shows, and the phrase the administrator types. */
export interface AskReview {
  ticket: string; action: string; node: string;
  target: { id: string; name: string; scope: "node" | "fleet" | "primary"; members?: AskFleetMember[]; snapshot?: string };
  inputs: Record<string, unknown>; pageInputs: AskPageInput[];
  risk: Action["risk"]; cuts: boolean; long: boolean;
  stepUp: boolean; stepUpKind: "password" | "nodeName";
  confirm: { kind: "object" | "node"; phrase: string } | null;
  undo: { action: string; inputs: Inputs } | null;
  expiresIn: number;
}
/** The primary refused to review: nothing is kept, and a draft holding a secret is cleared unechoed. */
export interface AskRefusal { refused: string; error: string; retryAfter?: number; pageInputs?: AskPageInput[]; clearDraft?: boolean }
/** The review a run carries, with what the administrator typed on the page and the stable operation key. */
export interface AskSubmission {
  ticket: string;
  confirm?: string;
  idempotencyKey?: string;
  confirmTarget?: string;
}
export const isAskReview = (answer: AskReview | AskRefusal): answer is AskReview => "ticket" in answer;
export type JobState = "queued" | "running" | "cancelling" | "done" | "failed" | "cancelled" | "interrupted" | "unknown";
export interface IdleLockState { locked: boolean; busy: boolean; error: string; bootstrap?: boolean }
export interface Job {
  id: string;
  node: string;
  action?: string;
  label: string;
  state: JobState;
  cancellable?: boolean;
  started?: string;
  ended?: string | null;
  progress?: number;
  stage?: string;
  summary?: string;
  error?: string;
  cancelError?: string;
  admin?: string;
  inputs?: Inputs;
  log: string[];
  /** The log was read after the job had ended: when `log` is empty now, none was kept. */
  wholeLog?: true;
}
export interface Result { summary: string; fields?: Record<string, unknown>; ok?: boolean; once?: Record<string, string>; job?: string; greyed?: true; refused?: string }
/** The primary's answer to a run without a valid step-up token (spec 3.5): nothing ran. */
export interface StepUpRequired { stepUp: "required"; risk: "risky" | "danger" }
export const needsStepUp = (answer: Result | StepUpRequired): answer is StepUpRequired => "stepUp" in answer;
/**
 * A refused Admin answer: the message stays generic, the status tells a wrong proof (403) from a lockout (429) or an outage.
 * `refused` is the primary's stable reason when it names one: `password`, `node_name`, `step_up` or `step_up_locked` for a proof
 * it did not accept; any other 403 (a policy, a role) carries none.
 */
export class AdminAnswerError extends Error {
  /** `said` is the reason in the answer's own words, for a page that shows it. */
  constructor(message: string, readonly status: number, readonly needsPassword = false, readonly refused?: string, readonly said?: string) { super(message); }
}
/** The action was submitted, but its result could not be read. */
export class AdminRunOutcomeUnknown extends Error {
  constructor() { super(en.runOutcomeUnknown); }
}
/** The page has no Web Crypto (a plain-http origin that is not loopback): the step-up hash cannot be built, so nothing is sent. */
export class InsecureOriginError extends Error {
  constructor() { super("Web Crypto is unavailable on this origin"); }
}
export type ReadAction = "audit.search" | "audit.export" | "dashboard.summary" | "metrics.history" | "alerts.list";
export interface AdminTransport {
  nodes: NodeInfo[];
  primary: string;
  /** The node names no primary: what concerns the whole fleet is not offered. */
  primaryUnknown?: boolean;
  /** The node pairing queue of the primary; absent where accounts are off. */
  pairing?: PairingApi;
  catalogue(node: string): Action[];
  adminKeyGrants?(scope: AdminKeyScope): readonly string[];
  picks(node: string, list: string): string[];
  fetchPicks?(node: string, list: string): Promise<string[]>;
  preview?: boolean;
  stepUp(request: Request, proof: string): Promise<string>;
  run(request: Request, token?: string): Promise<Result | StepUpRequired>;
  jobs(node: string): Job[];
  runningJobs?(node: string): Promise<Job[]>;
  cancel(id: string): void;
  watchJobs?(listener: () => void): () => void;
  refreshJobs?(node?: string): Promise<Job[]>;
  readJob?(id: string): Promise<Job | null>;
  cancelJob?(id: string): Promise<void>;
  idleLock?(): IdleLockState;
  watchIdleLock?(listener: () => void): () => void;
  /** Tells when another primary, or none, is known: the pages are drawn again for it. */
  watchPrimary?(listener: () => void): () => void;
  unlock?(password: string): Promise<boolean>;
  dismissIdleLock?(): void;
  reopenIdleLock?(): void;
  /** Reads the selected node's structured catalogue fields. */
  read(node: string, action: string, args: Record<string, string | number | boolean>): Promise<unknown>;
  sourceCapability?(node: string): SourceCapability | null;
  watchSourceCapability?(listener: () => void): () => void;
  probeSourceCapability?(node: string): Promise<SourceCapability | null>;
  moveJob?: MoveTransport["job"];
  jobStatus?(id: string): Promise<BundleJobStatus | null>;
  operationStatus?(node: string, id: string): Promise<AdminOperationStatus | null>;
  /** The primary keeps telemetry (its `[features] telemetry` was on at connect): the Traces page is shown. */
  telemetry?(): boolean;
  /** The primary's traces of the last days, and one trace by its id, as its routes answer them. */
  traces?(days: number): Promise<unknown>;
  trace?(id: string): Promise<unknown>;
  /** The primary offers its 30-day message log (`[features] message_log` was on at connect). */
  messageLogOn?(): boolean;
  /** One page of that log, as its route answers it; the primary checks that an admin asks. */
  messageLog?(after: number, limit: number): Promise<unknown>;
  downloadBundle?(node: string, jobId: string): Promise<DownloadedBundle>;
  /** The primary's certificate authority, the file `/ragon/v1/ca.pem` serves. */
  authority?(): Promise<Authority>;
  /** Ask's mode on the node, as last read (at connect, before a card sends, or from an `ask_advisor` refusal). */
  askMode?(): AskMode;
  watchAskMode?(listener: () => void): () => void;
  /**
   * Reads the node's Ask mode again. A failed read answers `unknown` and leaves the last reading as it was:
   * nothing Ask acts on is sent on it, and it is never taken as the node's answer (a cancel is not acknowledged).
   */
  refreshAskMode?(): Promise<AskMode | "unknown">;
  /** The Ask Ragon box: the primary resolves a proposal into a single-use review (ADMIN_UI §18.2). */
  askAnswer?(operation: "askAdmin" | "adminReference", inputs: Record<string, unknown>): Promise<{ status: number; body: unknown; retryAfter?: number }>;
  askReview?(proposal: AskReviewRequest): Promise<AskReview | AskRefusal>;
  /**
   * The administrator dismissed a review: its ticket, or, for a card dismissed before it had one, the
   * conversation's review id. Returns the server's acknowledgement and state.
   */
  askCancel?(which: AskCancelTarget): Promise<AskCancelResult>;
}

/** The primary a page drawn now is made for; empty while none is known. */
export const primaryNow = (transport: AdminTransport): string => transport.primaryUnknown ? "" : transport.primary;

const madeFor = new WeakMap<AdminTransport, { primary: string; made: AdminTransport }>();
const made = new WeakSet<AdminTransport>();
/**
 * The transport as a page drawn now uses it: every request it sends, however long it waited in a dialog, carries the
 * primary the page was drawn for. The same object until the primary changes; one already made stays what it is.
 */
export function madeForPrimary(transport: AdminTransport): AdminTransport {
  if (made.has(transport)) return transport;
  const primary = primaryNow(transport);
  const held = madeFor.get(transport);
  if (held?.primary === primary) return held.made;
  const stamped: Pick<AdminTransport, "run" | "stepUp"> = {
    run: (request, ...token: [string?]) => transport.run({ primary, ...request }, ...token),
    stepUp: (request, proof) => transport.stepUp({ primary, ...request }, proof),
  };
  // A view, not an object with two methods: a page that spreads it (`ServerPage`, `ForgePage`) gets everything.
  const next = new Proxy(transport, {
    get: (target, key) => Object.hasOwn(stamped, key) ? stamped[key as keyof typeof stamped] : Reflect.get(target, key) as unknown,
  });
  made.add(next);
  madeFor.set(transport, { primary, made: next });
  return next;
}

export const inputRisk = (action: Action, inputs: Inputs): Action["risk"] => action.when?.(inputs) ?? action.risk;

const energyClock = /^([01]\d|2[0-3]):[0-5]\d$/;
const sampleDay = 1_764_806_400;
const daySeconds = 86_400;

helpEn.actionHelp["energy.show"] ??= en.energyShowHelp;
helpEn.actionHelp["server.start"] ??= en.startServerHelp;
helpEn.fieldHelp["energy.show.node"] ??= en.energyNodeHelp;
helpEn.fieldHelp["energy.show.period"] ??= en.energyPeriodHelp;
helpEn.actionHelp["quiet-hours.set"] ??= en.quietSetHelp;
helpEn.fieldHelp["quiet-hours.set.node"] ??= en.quietNodeHelp;
helpEn.fieldHelp["quiet-hours.set.from"] ??= en.quietFromHelp;
helpEn.fieldHelp["quiet-hours.set.to"] ??= en.quietToHelp;
helpEn.actionHelp["forge.status"] ??= forgeText.statusHelp;
helpEn.actionHelp["forge.storage"] ??= forgeText.storageHelp;
helpEn.actionHelp["forge.on"] ??= forgeText.onHelp;
helpEn.actionHelp["forge.off"] ??= forgeText.offHelp;
registerDeveloperHelp(helpEn);
registerHostHelp(helpEn);
registerSidecarsHelp(helpEn);
registerKeysHelp(helpEn);

const actions: Action[] = [
  { id: "status", area: "dashboard", label: en.summary, risk: "read", inputs: {},
    effect: node => en.page(en.summary, node), command: () => "ragon-admin status" },
  ...serverActions,
  { id: "node.user.reset", area: "accounts", label: en.reset, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" }, channel: { label: en.channel, kind: "pick:node.user.channels?" } },
    effect: (node, inputs) => en.resetEffect(String(inputs.name), node),
    command: inputs => `ragon-admin node user reset ${inputs.name || "<name>"}` },
  { id: "node.user.invite", area: "accounts", label: en.invite, risk: "change",
    when: inputs => inputs.role === "admin" ? "danger" : undefined,
    inputs: { role: { label: en.role, kind: ["user", "admin"] } },
    effect: (node, inputs) => en.inviteEffect(String(inputs.role), node),
    command: inputs => `ragon-admin node user invite --role ${inputs.role || "<role>"}` },
  { id: "energy.show", area: "energy", label: en.energyShow, risk: "read",
    inputs: { node: { label: en.node, kind: "pick:node.list" }, period: { label: en.energyPeriod, kind: ["24h", "7d", "30d"] } },
    effect: (node, inputs) => en.energyEffect(node, String(inputs.period || "24h")),
    command: inputs => `ragon-admin monitor history --window ${inputs.period || "24h"}` },
  { id: "quiet-hours.set", area: "energy", label: en.quietSet, risk: "change",
    inputs: { node: { label: en.node, kind: "pick:node.list" }, from: { label: en.quietFrom, kind: "time" }, to: { label: en.quietTo, kind: "time" } },
    effect: (node, inputs) => en.quietEffect(node, String(inputs.from || ""), String(inputs.to || "")),
    command: () => "ragon-admin status" },
  { id: "forge.status", area: "forge", label: en.forgeStatus, risk: "read", inputs: {},
    effect: node => en.page(en.forgeStatus, node), command: () => "ragon-admin forge status" },
  { id: "forge.storage", area: "forge", label: en.forgeStorage, risk: "read", inputs: {},
    effect: node => en.page(en.forgeStorage, node), command: () => "" },
  { id: "forge.on", area: "forge", label: forgeText.turnOn, risk: "change", inputs: {},
    effect: forgeText.turnOnEffect, command: () => "ragon-admin forge on" },
  { id: "forge.off", area: "forge", label: forgeText.turnOff, risk: "risky", inputs: {},
    effect: forgeText.turnOffEffect, command: () => "ragon-admin forge off" },
  ...developerActions,
  ...hostActions,
  ...sidecarsActions,
  mockKeysStopAction,
  ...keysActions,
  adminKeyMintAction,
];

/** The actions the preview presents (the Ask reference's page side reads these with production's). */
export const previewActions = (): Action[] => actions;

const sampleSeries = (seed: number) => Array.from({ length: 12 }, (_, idx) => ({
  ts: 1_764_800_000 + idx * 300,
  sessions: (idx + seed) % 5,
  tokens_per_sec: 32 + ((idx * 7 + seed * 3) % 24),
  mem_used_bytes: (72 + ((idx + seed) % 12)) * 1e9,
  mem_total_bytes: 128 * 1e9,
  temp_c: 48 + ((idx + seed * 2) % 9),
  disk_used_bytes: (420 + idx * 2) * 1e9,
  disk_total_bytes: 1000 * 1e9,
  watts: 62 + ((idx * 5 + seed * 4) % 28),
}));
export interface MockEnergyNode {
  quietHours?: { from: string; to: string } | null;
  telemetryUnavailable?: boolean;
}

export interface MockForgeNode {
  enabled?: boolean;
  running?: boolean;
  role?: "record" | "mirror" | null;
  adminUrl?: string | null;
  linkRefused?: "unauthorized" | "unavailable";
  platformRefusal?: string;
}

export interface MockDeveloperNode {
  hasSource?: boolean | null;
  codex?: boolean;
  desktop?: boolean;
  airgapped?: boolean;
  platformRefusal?: string;
  sweRuns?: string[];
  sweLists?: string[];
  sweFiles?: string[];
  sweImages?: string[];
}

export interface MockHostNode {
  helperInstalled?: boolean;
  platformRefusal?: string;
  bundleFails?: boolean;
  checks?: HostCheckItem[];
}

const SAMPLE_GZIP_BUNDLE = new Uint8Array([
  0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00,
  0x00, 0x00, 0x00, 0x00,
]);

// One in-memory primary per signed-in shell. No IPC, HTTP, storage or process execution.
// `overlay` stands in for the primary's own arrival-interface check: a risky action then needs step-up too.
export function mockPrimary(options: {
  overlay?: boolean;
  energy?: Record<string, MockEnergyNode>;
  forge?: Record<string, MockForgeNode>;
  developer?: Record<string, MockDeveloperNode>;
  host?: Record<string, MockHostNode>;
  sidecars?: Record<string, MockSidecarNode>;
  keys?: MockKeysState;
  /** The preview's Ask proposes and confirms (its mock answers hold cards): acting unless set. */
  askMode?: AskMode;
} = {}): AdminTransport {
  const jobs: Job[] = [];
  let sequence = 0;
  const proofs = new Map<string, string>();
  const resolveMockSource = (nodeId: string): SourceCapability | null => {
    const cfg = options.developer?.[nodeId];
    if (cfg?.hasSource === null) return null;
    if (cfg?.codex !== undefined || cfg?.desktop !== undefined) {
      const codex = cfg.codex ?? (cfg.hasSource !== false);
      const desktop = cfg.desktop ?? (cfg.hasSource !== false);
      return { hasSource: codex || desktop, codex, desktop };
    }
    if (typeof cfg?.hasSource === "boolean") {
      return { hasSource: cfg.hasSource, codex: cfg.hasSource, desktop: cfg.hasSource };
    }
    return { hasSource: true, codex: true, desktop: true };
  };
  const makeNode = (id: string, name: string): NodeInfo => {
    const cap = resolveMockSource(id);
    return cap
      ? { id, name, state: "online", hasSource: cap.hasSource, sources: { codex: cap.codex, desktop: cap.desktop } }
      : { id, name, state: "online" };
  };
  const nodes: NodeInfo[] = [
    makeNode("primary", en.primary), makeNode("member", en.member),
  ];
  const tagMap = new Map<string, string[]>([["primary", ["core", "gb10"]], ["member", ["gb10"]]]);
  const energyState = new Map(nodes.map(node => {
    const initial = options.energy?.[node.id];
    const span = initial?.quietHours ?? null;
    if (span && (!energyClock.test(span.from) || !energyClock.test(span.to) || span.from === span.to)) {
      throw new Error(en.failed);
    }
    return [node.id, { quietHours: span ? { ...span } : null, telemetryUnavailable: initial?.telemetryUnavailable === true }];
  }));
  const serverPorts = new Map(nodes.map((node, index) => [node.id, 8000 + index]));
  const labs = new Map<string, LabsSource>(nodes.map(node => [node.id, mockLabs()]));
  const forgeState = new Map(nodes.map(node => {
    const initial = options.forge?.[node.id];
    const isPrimary = node.id === nodes[0].id;
    return [node.id, {
      enabled: initial?.enabled ?? true,
      running: initial?.running ?? true,
      role: initial?.role !== undefined ? initial.role : (isPrimary ? "record" as const : "mirror" as const),
      adminUrl: initial?.adminUrl,
      linkRefused: initial?.linkRefused,
      platformRefusal: initial?.platformRefusal,
    }];
  }));
  const forgeStatusFields = (nodeId: string): Record<string, unknown> => {
    const state = forgeState.get(nodeId)!;
    const isPrimary = nodeId === nodes[0].id;
    const ready = state.enabled && state.running && state.role !== null;
    const refusal = state.linkRefused ?? (options.overlay ? "unauthorized" : ready ? undefined : "unavailable");
    const defaultUrl = isPrimary ? "http://127.0.0.1:3100/forge/" : "http://member.local:3100/forge/";
    return {
      nodeId,
      enabled: state.enabled,
      running: state.running,
      role: state.role,
      frozen: false,
      recordName: state.role === "mirror" ? en.primary : null,
      repositoriesReadable: state.running,
      repositories: state.running
        ? [{ name: "owner/sample-repo", private: false, archived: false, mirror: state.role === "mirror" }]
        : [],
      backup: isPrimary
        ? {
            recorded: true,
            ok: true,
            at: sampleDay - 3600,
            set: "forge-20261204-063000",
            sentTo: ["member"],
            errorCode: null,
            latestHeld: null,
          }
        : {
            recorded: false,
            ok: null,
            at: null,
            set: null,
            sentTo: [],
            errorCode: null,
            latestHeld: "forge-20261204-063000",
          },
      githubMirror: state.role === "record"
        ? { enabled: true, at: sampleDay - 600, ok: true, stopped: false, failedCount: 0, heldCount: 0 }
        : null,
      adminUrl: refusal ? null : (state.adminUrl !== undefined ? state.adminUrl : defaultUrl),
      ...(refusal ? { linkRefused: refusal } : {}),
    };
  };
  const forgeStorageFields = (nodeId: string): Record<string, unknown> => {
    const isPrimary = nodeId === nodes[0].id;
    return {
      usage: isPrimary
        ? { repositories: 420_000_000, logs_artefacts: 80_000_000, dumps: 150_000_000, other: 50_000_000, total: 700_000_000 }
        : { repositories: 410_000_000, logs_artefacts: 10_000_000, dumps: 0, other: 30_000_000, total: 450_000_000 },
      freeGb: isPrimary ? 240 : 310,
      budgetGb: 10,
      warnings: [],
      backup: forgeStatusFields(nodeId).backup,
    };
  };
  const hostState = new Map(nodes.map(node => {
    const cfg = options.host?.[node.id];
    const isPrimary = node.id === nodes[0].id;
    const helperInstalled = cfg?.helperInstalled ?? isPrimary;
    const defaultChecks: HostCheckItem[] = cfg?.checks
      ? cfg.checks.map(item => ({ ...item, fix: item.fix ? { ...item.fix, verbs: [...item.fix.verbs], commands: [...item.fix.commands] } : null }))
      : [
          {
            id: "swap",
            title: "Swap space",
            name: "raise swap to 64 GB",
            state: "fail",
            explanation: "Swap is 16.0 GB; with too little, the kernel stalls instead of shedding cold pages.",
            fix: helperInstalled
              ? { kind: "action", action: "host.setup", verbs: ["swap"], manual: "ragon-admin host setup", commands: [] }
              : { kind: "manual", action: "host.root-helper.install", verbs: ["swap"], manual: MANUAL_INSTALL_COMMAND, commands: [] },
          },
          {
            id: "earlyoom",
            title: "Out-of-memory guard (earlyoom)",
            name: "Out-of-memory guard (earlyoom)",
            state: "ok",
            explanation: "earlyoom is armed with host-safety memory thresholds.",
            fix: null,
          },
        ];
    return [node.id, {
      helperInstalled,
      platformRefusal: cfg?.platformRefusal,
      bundleFails: cfg?.bundleFails === true,
      checks: defaultChecks,
    }];
  }));
  const bundleJobs = new Map<string, BundleJobStatus>();
  const sidecarsState = new Map(nodes.map(node => {
    const cfg = options.sidecars?.[node.id];
    const devAirgap = options.developer?.[node.id]?.airgapped;
    const isPrimary = node.id === nodes[0].id;
    const configured: "on" | "off" = (cfg?.airgapped ?? devAirgap) === true && !cfg?.overrideTier ? "on" : "off";
    const level: "on" | "off" =
      cfg?.overrideTier || configured === "on" || (cfg?.airgapped ?? devAirgap) === true ? "on" : "off";
    const running: Record<SidecarId, boolean> = {
      searxng: cfg?.running?.searxng ?? isPrimary,
      google: cfg?.running?.google ?? isPrimary,
      images: cfg?.running?.images ?? isPrimary,
      voice: cfg?.running?.voice ?? true,
      codex: cfg?.running?.codex ?? isPrimary,
      code: true,
      docs: true,
      desktop: isPrimary,
    };
    return [node.id, {
      level,
      configured,
      overrideTier: cfg?.overrideTier ?? null,
      configWritable: cfg?.configWritable ?? true,
      platformRefusal: cfg?.platformRefusal,
      lastAudit: cfg?.lastAudit !== undefined
        ? cfg.lastAudit
        : (isPrimary ? { at: "2026-12-06T08:15:00Z", session: "web" as const, verdict: "pass" as const, problemCount: 0 } : null),
      running,
      noSiglip: false,
    }];
  }));
  const sidecarCardFields = (nodeId: string, id: SidecarId, includeEngines = false): Record<string, unknown> => {
    const state = sidecarsState.get(nodeId)!;
    const isPrimary = nodeId === nodes[0].id;
    const active = state.running[id];
    switch (id) {
      case "searxng":
        return {
          id, running: active, enabled: active || isPrimary,
          state: active ? "running" : (isPrimary ? "stopped" : "absent"),
          memoryBytes: active ? 134_217_728 : null,
          settings: {
            port: 8888, bind: "loopback", configMode: "managed",
            healthyEngines: includeEngines && active ? 4 : null,
            suspendedEngines: includeEngines && active ? 0 : null,
            failingEngines: includeEngines && active ? 0 : null,
          },
        };
      case "google":
        return {
          id, running: active, enabled: active || isPrimary,
          state: active ? "running" : (isPrimary ? "stopped" : "absent"),
          memoryBytes: active ? 67_108_864 : null,
          settings: { port: 8767, bind: "loopback", connectedAccounts: isPrimary ? 1 : 0, nodeBrowserSignIn: true },
        };
      case "images":
        return {
          id, running: active, enabled: active || isPrimary,
          state: active ? "running" : (isPrimary ? "stopped" : "absent"),
          memoryBytes: active ? (state.noSiglip ? 96_468_992 : 364_904_448) : null,
          settings: { port: 8768, bind: "loopback", siglipRunning: active && !state.noSiglip, storedImages: isPrimary ? 6 : 0, mcpReady: true },
        };
      case "voice":
        return {
          id, running: active, enabled: true,
          state: active ? "running" : "stopped",
          memoryBytes: active ? 209_715_200 : null,
          settings: { port: 8100, bind: "loopback", model: "Systran/faster-whisper-small", device: "cpu" },
        };
      case "codex":
        return {
          id, running: active, enabled: active,
          state: active ? "running" : "stopped",
          memoryBytes: active ? 83_886_080 : null,
          settings: { binaryReady: true, mode: "daemon" },
        };
      case "code":
        return {
          id, running: null, enabled: state.running.code,
          state: state.running.code ? "ready" : "missing",
          memoryBytes: null,
          settings: { binaryReady: true, installedIndexers: isPrimary ? 8 : 6, totalIndexers: 8, execution: "on_demand" },
        };
      case "docs":
        return {
          id, running: null, enabled: state.running.docs,
          state: state.running.docs ? "ready" : "missing",
          memoryBytes: null,
          settings: { binaryReady: true, runtimeReady: true, ocrReady: isPrimary, execution: "sandboxed_on_demand" },
        };
      case "desktop":
        return {
          id, running: null, enabled: state.running.desktop,
          state: state.running.desktop ? "ready" : "missing",
          memoryBytes: null,
          settings: { installed: state.running.desktop, version: state.running.desktop ? "0.9.10" : null, bundledRagon: true, hasSource: true, sandboxCovered: true },
        };
    }
  };
  const airgapStatusFields = (nodeId: string): Record<string, unknown> => {
    const state = sidecarsState.get(nodeId)!;
    return {
      node: nodeId,
      level: state.level,
      configured: state.configured,
      tier: state.overrideTier === "environment" ? "environment" : (state.configured === "on" ? "config" : "default"),
      overrideTier: state.overrideTier,
      configWritable: state.configWritable,
      lastAudit: state.lastAudit,
      items: (["searxng", "google", "images", "voice", "codex", "code", "docs", "desktop"] as SidecarId[]).map(
        id => sidecarCardFields(nodeId, id, false),
      ),
    };
  };
  const hostHelperFields = (nodeId: string): Record<string, unknown> => {
    const state = hostState.get(nodeId)!;
    return {
      node: nodeId,
      installed: state.helperInstalled,
      safe: state.helperInstalled,
      current: state.helperInstalled,
      works: state.helperInstalled,
      path: "/usr/local/sbin/ragon-node-root",
      verbs: state.helperInstalled ? ["probe", "sysstat", "earlyoom", "swap", "sysctl", "docker-group", "bubblewrap", "bwrap-profile"] : [],
      manualInstall: MANUAL_INSTALL_COMMAND,
      manualRemove: MANUAL_REMOVE_COMMAND,
    };
  };
  const hostCheckFields = (nodeId: string): Record<string, unknown> => {
    const state = hostState.get(nodeId)!;
    return {
      node: nodeId,
      ok: !state.checks.some(item => item.state === "fail"),
      checks: state.checks,
      rootHelper: hostHelperFields(nodeId),
    };
  };
  const mockRegularKeys: KeysRegularEntry[] = (options.keys?.regularKeys ?? [
    {
      selector: "0123456789abcdef0123456789abcdef:11112222333344445555666677778888",
      accountId: "0123456789abcdef0123456789abcdef",
      username: "ana",
      keyId: "11112222333344445555666677778888",
      name: "workstation-cli",
      created: sampleDay - 7 * daySeconds,
      lastUse: sampleDay - 1800,
      revokedAt: null,
      status: "active",
      revocable: true,
    },
    {
      selector: "fedcba9876543210fedcba9876543210:9999aaaabbbbccccddddeeeeffff0000",
      accountId: "fedcba9876543210fedcba9876543210",
      username: "bo",
      keyId: "9999aaaabbbbccccddddeeeeffff0000",
      name: "ci-runner",
      created: sampleDay - 3 * daySeconds,
      lastUse: null,
      revokedAt: null,
      status: "active",
      revocable: true,
    },
  ]).map(entry => ({ ...entry }));
  let mockAdminKeys: AdminKeyEntry[] = (options.keys?.adminKeys ?? [
    {
      id: "0123456789abcdef0123456789abcdef:ops-monitor",
      key: "ops-monitor",
      name: "ops-monitor",
      accountId: "0123456789abcdef0123456789abcdef",
      username: "ana",
      actions: ["dashboard.summary", "cert.list"],
      created: sampleDay - 2 * daySeconds,
      expires: sampleDay + 28 * daySeconds,
      lastUse: sampleDay - 600,
      revocable: true,
    },
  ]).map(entry => ({ ...entry, actions: [...entry.actions] }));
  const certListFields = (nodeId: string): Record<string, unknown> => {
    const cfg = options.keys?.nodes?.[nodeId];
    const isPrimary = nodeId === nodes[0].id;
    if (cfg?.certificatesUnavailable) {
      return {
        nodeId: null,
        certificatesUnavailable: true,
        certificatesReason: cfg.certificatesReason ?? "node_disconnected",
        certificates: [],
        regularKeys: options.keys?.regularKeysUnavailable ? [] : mockRegularKeys.map(item => ({ ...item })),
        regularKeysUnavailable: options.keys?.regularKeysUnavailable === true,
        adminKeys: options.keys?.adminKeysUnavailable ? [] : mockAdminKeys.map(item => ({ ...item, actions: [...item.actions] })),
        adminKeysUnavailable: options.keys?.adminKeysUnavailable === true,
      };
    }
    const reportedNodeId = cfg?.reportedNodeId !== undefined ? cfg.reportedNodeId : nodeId;
    const seed = isPrimary ? "a" : "c";
    const caFp = (isPrimary ? "b" : "d").repeat(64);
    const leafFp = seed.repeat(64);
    const defaultCerts = [
      {
        nodeId: reportedNodeId,
        service: "model_gate_ca",
        state: "available",
        renewal: "unavailable",
        revocation: "unavailable",
        renewable: false,
        revocable: false,
        evidence: "local_trust_anchor",
        expiresAt: "2035-12-04T00:00:00Z",
        fingerprint: caFp,
        issuerFingerprint: caFp,
      },
      {
        nodeId: reportedNodeId,
        service: "model_gate",
        state: "available",
        renewal: "unavailable",
        revocation: "unavailable",
        renewable: false,
        revocable: false,
        evidence: "configured_listener_file",
        expiresAt: isPrimary ? "2028-03-08T00:00:00Z" : "2026-12-20T00:00:00Z",
        fingerprint: leafFp,
        issuerFingerprint: caFp,
        servesWebListener: isPrimary,
      },
      {
        nodeId: reportedNodeId,
        service: "overlay_ca",
        state: "not_configured",
        renewal: "unavailable",
        revocation: "unavailable",
        renewable: false,
        revocable: false,
        reason: "remote_access_not_configured",
      },
      {
        nodeId: reportedNodeId,
        service: "remote_control_plane",
        state: "not_configured",
        renewal: "unavailable",
        revocation: "unavailable",
        renewable: false,
        revocable: false,
        reason: "remote_access_not_configured",
      },
      {
        nodeId: reportedNodeId,
        service: "remote_relay",
        state: "not_configured",
        renewal: "unavailable",
        revocation: "unavailable",
        renewable: false,
        revocable: false,
        reason: "remote_access_not_configured",
      },
    ];
    const overrideMap = new Map((cfg?.certificates ?? []).map(item => [item.service, item]));
    const certificates = defaultCerts.map(base => {
      const ov = overrideMap.get(base.service as "model_gate_ca");
      if (!ov) return base;
      const nextState = ov.state ?? "available";
      if (nextState !== "available") {
        return {
          nodeId: reportedNodeId,
          service: base.service,
          state: nextState,
          renewal: "unavailable",
          revocation: "unavailable",
          renewable: false,
          revocable: false,
          reason: ov.reason ?? "certificate_unverified",
        };
      }
      return {
        nodeId: reportedNodeId,
        service: base.service,
        state: "available",
        renewal: "unavailable",
        revocation: "unavailable",
        renewable: false,
        revocable: false,
        evidence: ov.evidence ?? "configured_listener_file",
        expiresAt: ov.expiresAt ?? "2028-03-08T00:00:00Z",
        fingerprint: ov.fingerprint ?? leafFp,
        issuerFingerprint: ov.issuerFingerprint ?? caFp,
        ...(ov.servesWebListener !== undefined ? { servesWebListener: ov.servesWebListener } : {}),
      };
    });
    return {
      nodeId: reportedNodeId,
      certificatesUnavailable: false,
      certificatesReason: null,
      certificates,
      regularKeys: options.keys?.regularKeysUnavailable ? [] : mockRegularKeys.map(item => ({ ...item })),
      regularKeysUnavailable: options.keys?.regularKeysUnavailable === true,
      adminKeys: options.keys?.adminKeysUnavailable ? [] : mockAdminKeys.map(item => ({ ...item, actions: [...item.actions] })),
      adminKeysUnavailable: options.keys?.adminKeysUnavailable === true,
    };
  };
  return {
    nodes, primary: nodes[0].id, preview: true,
    askMode: () => options.askMode ?? "acting",
    refreshAskMode: async () => options.askMode ?? "acting",
    sourceCapability: node => nodes.some(item => item.id === node) ? resolveMockSource(node) : null,
    catalogue: node => {
      const cap = resolveMockSource(node);
      const scoped = actions.filter(action => allowsDeveloperAction(action.id, cap));
      return node === nodes[0].id
        ? scoped
        : scoped.filter(action => action.area !== "accounts" && action.id !== ADMIN_KEY_MINT).map(action => ({ ...action, cuts: false }));
    },
    adminKeyGrants: () => ["cert.list"],
    picks: (node, list) => {
      if (list === "node.list") return nodes.map(item => item.id);
      if (list === "node.user.list") {
        const names = new Set([en.sampleAccount, ...mockRegularKeys.map(k => k.username)]);
        return [...names];
      }
      if (list === "node.user.channels") return [en.sampleChannel];
      if (list === "node.user.keys") {
        return mockRegularKeys
          .filter(k => k.status === "active" && k.selector !== null)
          .map(k => k.selector!);
      }
      if (list === "admin.keys") {
        return mockAdminKeys.filter(k => k.revocable).map(k => k.key);
      }
      if (list === "cert.list") return [];
      const cap = resolveMockSource(node);
      if (!cap?.codex) return [];
      const devCfg = options.developer?.[node];
      if (list === "swe-bench.runs") return devCfg?.sweRuns ?? ["sample-run"];
      if (list === "swe-bench.lists") return devCfg?.sweLists ?? ["sample-slice.txt"];
      if (list === "swe-bench.files") return devCfg?.sweFiles ?? ["default", "high-swe"];
      if (list === "swe-bench.images") return devCfg?.sweImages ?? ["astropy-astropy-12907"];
      return [];
    },
    async stepUp(request, proof) {
      if (!proof) throw new Error(en.failed);
      const token = String(++sequence);
      proofs.set(token, JSON.stringify(request));
      return token;
    },
    async run(request, token) {
      // The Labs page's own change (class change, no step-up); it has no generic form.
      if (request.action === "labs.set") {
        const source = labs.get(request.node);
        const { switch: name, on } = request.inputs;
        if (!source || typeof name !== "string" || typeof on !== "boolean") throw new Error(en.failed);
        return { summary: await source.set(name, on) };
      }
      if (isDeveloperActionId(request.action)) {
        const cap = resolveMockSource(request.node);
        if (!allowsDeveloperAction(request.action, cap)) throw new Error(en.failed);
      }
      const action =
        this.catalogue(request.node).find(entry => entry.id === request.action)
        ?? (request.action.startsWith("node.user.") || request.action.startsWith("node.group.")
          ? this.catalogue(nodes[0].id).find(entry => entry.id === request.action)
          : undefined);
      if (!nodes.some(node => node.id === request.node) || !action) throw new Error(en.failed);
      // The primary's resolved risk, never the page's: danger always, risky over the overlay.
      const resolved = inputRisk(action, request.inputs);
      if (resolved === "danger" || (resolved === "risky" && options.overlay)) {
        if (token === undefined) return { stepUp: "required", risk: resolved };
        const bound = proofs.get(token);
        proofs.delete(token);
        if (bound !== JSON.stringify(request)) throw new Error(en.failed);
      }
      if (action.id === "energy.show") {
        if (request.inputs.node !== request.node) throw new Error(en.failed);
        const period = String(request.inputs.period ?? "");
        const days = period === "24h" ? 1 : period === "7d" ? 7 : period === "30d" ? 30 : 0;
        if (!days) throw new Error(en.failed);
        const state = energyState.get(request.node)!;
        const quietHours = state.quietHours ? { ...state.quietHours } : null;
        if (state.telemetryUnavailable) {
          return { ok: true, summary: en.energyUnavailable, fields: { quiet_hours: quietHours, telemetry_unavailable: true } };
        }
        const watts = request.node === nodes[0].id ? 48 : 36;
        const celsius = request.node === nodes[0].id ? 44 : 41;
        return {
          ok: true, summary: en.energyReadings,
          fields: {
            current: { ts: sampleDay, watts, temp_c: celsius },
            series: [{ ts: sampleDay - 3600, watts: watts - 3, temp_c: celsius - 1 }, { ts: sampleDay, watts, temp_c: celsius }],
            energy_per_day: Array.from({ length: days }, (_, index) => ({
              day: sampleDay - (index + 1) * daySeconds,
              estimated_wh: watts * 24 - index * 12,
            })),
            quiet_hours: quietHours,
          },
        };
      }
      if (action.id === "quiet-hours.set") {
        if (request.inputs.node !== request.node) throw new Error(en.failed);
        const from = String(request.inputs.from ?? "");
        const to = String(request.inputs.to ?? "");
        if (!energyClock.test(from) || !energyClock.test(to)) throw new Error(en.failed);
        const state = energyState.get(request.node)!;
        const previous = state.quietHours;
        state.quietHours = from === to ? null : { from, to };
        let summary = from === to ? en.quietOff : en.quietSaved(from, to);
        if (previous) summary += en.quietUndoSet(previous.from, previous.to);
        else if (from !== to) summary += en.quietUndoClear();
        return { ok: true, summary };
      }
      // A reset link goes only to the person's own chat (RQ-27.2): the answer holds none.
      if (action.id === "node.user.reset") return { summary: en.resetSent(String(request.inputs.channel || en.sampleChannel)) };
      if (action.id === "node.user.invite") return { summary: en.started, once: { [en.inviteLink]: en.sampleInvite } };
      if (action.id === "node.user.stop" && typeof request.inputs.key === "string") {
        const username = String(request.inputs.name ?? "");
        const selector = request.inputs.key;
        const targetKey = mockRegularKeys.find(
          item => item.status === "active" && item.username === username && item.selector === selector,
        );
        if (!targetKey) throw new Error(en.failed);
        targetKey.status = "revoked";
        targetKey.revocable = false;
        targetKey.selector = null;
        targetKey.revokedAt = sampleDay;
        return { ok: true, summary: `API key ${targetKey.name} of ${username} revoked.` };
      }
      if (action.id === "cert.list") {
        return { ok: true, summary: action.label, fields: certListFields(request.node) };
      }
      if (action.id === "admin.key.list") {
        return {
          ok: true,
          summary: action.label,
          fields: { keys: mockAdminKeys.map(item => ({ ...item, actions: [...item.actions] })) },
        };
      }
      if (action.id === "admin.key.revoke") {
        const name = String(request.inputs.key ?? "");
        const exists = mockAdminKeys.some(item => item.revocable && item.key === name);
        if (!exists) throw new Error(en.failed);
        mockAdminKeys = mockAdminKeys.filter(item => item.key !== name);
        return { ok: true, summary: `Admin API key ${name} revoked.` };
      }
      if (action.id === "fleet.tag.set") {
        const target = String(request.inputs.node || request.node);
        const tag = String(request.inputs.tag || "").trim();
        if (!tag || !nodes.some(item => item.id === target)) throw new Error(en.failed);
        const next = Array.from(new Set([...(tagMap.get(target) ?? []), tag])).sort();
        tagMap.set(target, next);
        return { summary: `Tag \`${tag}\` set.`, fields: { node: target, tags: next } };
      }
      if (action.id === "fleet.tag.remove") {
        const target = String(request.inputs.node || request.node);
        const tag = String(request.inputs.tag || "").trim();
        const next = (tagMap.get(target) ?? []).filter(item => item !== tag);
        tagMap.set(target, next);
        return { summary: `Tag \`${tag}\` removed.`, fields: { node: target, tags: next } };
      }
      if (action.id === "fleet.run") {
        const tag = String(request.inputs.tag || "");
        const targets = tag ? nodes.filter(item => (tagMap.get(item.id) ?? []).includes(tag)) : nodes;
        const wrapped = String(request.inputs.action || "status");
        const job: Job = {
          id: String(++sequence), node: request.node, label: `${action.label}: ${wrapped}`,
          state: "running", log: targets.map(item => `${item.name}: ${wrapped} ok`),
        };
        jobs.push(job);
        return { summary: `${targets.length} of ${targets.length} nodes done.`, job: job.id };
      }
      if (action.id === "server.start") {
        if (request.inputs.port !== serverPorts.get(request.node)) throw new Error(en.failed);
        if (request.node === "member") return { ok: false, summary: en.serverUnsafe };
        const job: Job = { id: String(++sequence), node: request.node, label: action.label, state: "running", log: [] };
        jobs.push(job);
        return { summary: en.started, job: job.id };
      }
      if (action.id === "server.stop" || action.id === "storage.clean" || action.id === "backup.now" || action.id === "update.run") {
        const job: Job = { id: String(++sequence), node: request.node, label: action.label, state: "running", log: [en.jobLog] };
        jobs.push(job);
        return { summary: en.started, job: job.id };
      }
      if (action.id === "forge.status" || action.id === "forge.storage") {
        const forge = forgeState.get(request.node)!;
        if (forge.platformRefusal) return { ok: false, greyed: true, summary: forge.platformRefusal };
        return {
          ok: true,
          summary: action.label,
          fields: action.id === "forge.status" ? forgeStatusFields(request.node) : forgeStorageFields(request.node),
        };
      }
      if (action.id === "forge.on" || action.id === "forge.off") {
        const forge = forgeState.get(request.node)!;
        if (forge.platformRefusal) return { ok: false, greyed: true, summary: forge.platformRefusal };
        const nextOn = action.id === "forge.on";
        forge.enabled = nextOn;
        forge.running = nextOn;
        if (nextOn && forge.role === null) forge.role = request.node === nodes[0].id ? "record" : "mirror";
        const job: Job = { id: String(++sequence), node: request.node, label: action.label, state: "running", log: [] };
        jobs.push(job);
        return { summary: en.started, job: job.id };
      }
      if (action.id === "host.check" || action.id === "host.root-helper.status" || action.id === "host.root-helper.install" || action.id === "host.root-helper.remove" || action.id === "host.setup" || action.id === "diag.bundle") {
        const host = hostState.get(request.node)!;
        if (host.platformRefusal && action.id !== "diag.bundle") {
          return { ok: false, greyed: true, summary: host.platformRefusal };
        }
        if (action.id === "host.check") {
          const fields = hostCheckFields(request.node);
          const count = host.checks.filter(item => item.state !== "ok").length;
          return {
            ok: true,
            summary: count === 0 ? "All host checks passed." : `${count} host check(s) need attention.`,
            fields,
          };
        }
        if (action.id === "host.root-helper.status") {
          return { ok: true, summary: action.label, fields: hostHelperFields(request.node) };
        }
        if (action.id === "host.root-helper.install") {
          return { ok: true, summary: MANUAL_INSTALL_COMMAND, fields: { manual: MANUAL_INSTALL_COMMAND, command: MANUAL_INSTALL_COMMAND } };
        }
        if (action.id === "host.root-helper.remove") {
          return { ok: true, summary: MANUAL_REMOVE_COMMAND, fields: { manual: MANUAL_REMOVE_COMMAND, command: MANUAL_REMOVE_COMMAND } };
        }
        if (action.id === "host.setup") {
          if (host.helperInstalled) {
            host.checks = host.checks.map(item =>
              item.fix?.action === "host.setup"
                ? { ...item, state: "ok" as const, explanation: `${item.title} is configured.`, fix: null }
                : item,
            );
          }
          const job: Job = {
            id: (++sequence).toString(16).padStart(16, "0"),
            node: request.node,
            label: action.id,
            state: "running",
            log: [`Running host.setup on ${request.node}`],
          };
          jobs.push(job);
          return { summary: en.started, job: job.id };
        }
        if (action.id === "diag.bundle") {
          if (request.inputs.node !== request.node) throw new Error(en.failed);
          const id = (++sequence).toString(16).padStart(16, "0");
          const job: Job = { id, node: request.node, label: action.id, state: "running", log: [] };
          jobs.push(job);
          const fileName = `ragon-support-${request.node}-${id}.tar.gz`;
          bundleJobs.set(id, {
            id,
            node: request.node,
            state: host.bundleFails ? "failed" : "done",
            fileName: host.bundleFails ? null : fileName,
            byteSize: host.bundleFails ? null : SAMPLE_GZIP_BUNDLE.byteLength,
            downloadOnly: true,
          });
          return { summary: en.started, job: id };
        }
      }
      if (isSidecarsActionId(action.id)) {
        const sc = sidecarsState.get(request.node)!;
        if (sc.platformRefusal && (action.id.startsWith("codex.") || LONG_SIDECAR_ACTIONS.has(action.id))) {
          return { ok: false, greyed: true, summary: sc.platformRefusal };
        }
        if (sc.level === "on" && NETWORK_SIDECAR_ACTIONS.has(action.id)) {
          return { ok: false, refused: "airgapped", summary: "This node is air-gapped." };
        }
        if (action.id === "airgap.status") {
          return { ok: true, summary: action.label, fields: airgapStatusFields(request.node) };
        }
        if (action.id === "airgap.set") {
          const wanted = request.inputs.level;
          if (wanted !== "on" && wanted !== "off") throw new Error(en.failed);
          if (!sc.configWritable) {
            return { ok: false, refused: "config_unwritable", summary: "Could not update the node air-gap configuration file." };
          }
          if (wanted === "off" && sc.overrideTier) {
            const msg = sc.overrideTier === "environment"
              ? "Air-gap stays on: DREAMFERENCE_RAGON_AIRGAPPED holds this node air-gapped."
              : "Air-gap stays on: a stricter configuration file holds this node air-gapped.";
            return { ok: false, refused: "stricter_tier", summary: msg };
          }
          sc.configured = wanted;
          sc.level = wanted;
          return {
            ok: true,
            summary: wanted === "on" ? "Air-gap switched on for this node." : "Air-gap switched off for this node.",
            fields: airgapStatusFields(request.node),
          };
        }
        if (action.id.endsWith(".status")) {
          const prefix = action.id.split(".")[0] as SidecarId;
          return { ok: true, summary: action.label, fields: sidecarCardFields(request.node, prefix, prefix === "searxng") };
        }
        const prefix = action.id.split(".")[0] as SidecarId;
        if (action.id === "images.start") {
          sc.noSiglip = request.inputs.noSiglip === true;
        }
        if (action.id.endsWith(".start") || action.id.endsWith(".setup") || action.id === "desktop.install") {
          sc.running[prefix] = true;
        } else if (action.id.endsWith(".stop")) {
          sc.running[prefix] = false;
        }
        if (LONG_SIDECAR_ACTIONS.has(action.id)) {
          const job: Job = {
            id: (++sequence).toString(16).padStart(16, "0"),
            node: request.node,
            label: action.id,
            state: "running",
            log: [`Running ${action.id} on ${request.node}`],
          };
          jobs.push(job);
          return { summary: en.started, job: job.id };
        }
        return { ok: true, summary: `${action.label} complete.` };
      }
      if (isDeveloperActionId(action.id)) {
        const devCfg = options.developer?.[request.node];
        const sc = sidecarsState.get(request.node);
        if ((devCfg?.airgapped || sc?.level === "on") && NETWORK_DEVELOPER_ACTIONS.has(action.id)) {
          throw new Error(en.failed);
        }
        if (devCfg?.platformRefusal && action.id !== "desktop.build") {
          return { ok: false, greyed: true, summary: devCfg.platformRefusal };
        }
        if (action.id === "swe-bench.status") {
          return {
            ok: true,
            summary: action.label,
            fields: {
              runs: devCfg?.sweRuns ?? ["sample-run"],
              lists: devCfg?.sweLists ?? ["sample-slice.txt"],
              files: devCfg?.sweFiles ?? ["default", "high-swe"],
              images: devCfg?.sweImages ?? ["astropy-astropy-12907"],
              validatedCount: 12,
              rejectedCount: 1,
              smokePassed: true,
              harnessVersion: "5.0.2",
            },
          };
        }
        if (LONG_DEVELOPER_ACTIONS.has(action.id)) {
          const job: Job = {
            id: String(++sequence),
            node: request.node,
            label: action.id,
            state: "running",
            log: [`Running ${action.id} on ${request.node}`],
          };
          jobs.push(job);
          return { summary: en.started, job: job.id };
        }
        return { ok: true, summary: `${action.label} complete.` };
      }
      const node = nodes.find(item => item.id === request.node)!;
      return { summary: en.page(en[node.state], node.name) };
    },
    jobs: node => jobs.filter(job => job.node === node),
    async read(node, action, args) {
      const target = nodes.find(item => item.id === node);
      if (!target) throw new Error(en.failed);
      if (action === "dashboard.summary") {
        const primaryNode = node === nodes[0].id;
        const series = sampleSeries(primaryNode ? 1 : 3);
        const fleetTags = Object.fromEntries(Array.from(tagMap.entries()));
        const cap = resolveMockSource(node);
        const devCfg = options.developer?.[node];
        return {
          nodeId: node, up: target.state === "online", version: "0.9.10", platform: "Linux",
          ...(cap ? { hasSource: cap.hasSource, sources: { codex: cap.codex, desktop: cap.desktop } } : {}),
          airgapped: devCfg?.airgapped === true, model: "qwen3.8-27b-nvfp4-dflash2", serverUp: target.state === "online",
          sessions: primaryNode ? 2 : 1,
          memory: { usedGb: primaryNode ? 84 : 76, totalGb: 128, availableGb: primaryNode ? 44 : 52 },
          gpu: { name: "NVIDIA GB10", inUse: true },
          temperatureC: primaryNode ? 54 : 51, watts: primaryNode ? 78 : 68,
          disk: { freeGb: primaryNode ? 580 : 610, totalGb: 1000 },
          lastBackup: { state: "ok", when: "2026-12-04", detail: "" },
          bridges: { signal: primaryNode, telegram: primaryNode, matrix: false },
          tags: tagMap.get(node) ?? [], fleetTags, history: series, problems: [],
        };
      }
      if (action === "metrics.history") {
        return { node, period: args.period ?? "24h", series: sampleSeries(node === nodes[0].id ? 1 : 3) };
      }
      if (action === "alerts.list") return { alerts: [] };
      const nodeLabs = labs.get(node);
      if (!nodeLabs) throw new Error(en.failed);
      if (action === "status") {
        const primary = node === nodes[0].id;
        return { port: serverPorts.get(node), health: "ok", sessions: primary ? 2 : 1, holders: [primary ? "sample-primary" : "sample-member"],
          tokens_per_sec: primary ? 45 : 32, mem_available_bytes: 24 * 2 ** 30, kv_pages_free: 256, kv_pages_total: 1024, queue: 0 };
      }
      if (action === "server.logs") return { events: ["start"] };
      if (action === "labs.list") return { switches: await nodeLabs.list() };
      if (action === "forge.status") return forgeStatusFields(node);
      if (action === "forge.storage") return forgeStorageFields(node);
      if (action === "host.check") return hostCheckFields(node);
      if (action === "host.root-helper.status") return hostHelperFields(node);
      if (action === "airgap.status") return airgapStatusFields(node);
      if (action === "cert.list") return certListFields(node);
      if (action === "admin.key.list") {
        return { keys: mockAdminKeys.map(item => ({ ...item, actions: [...item.actions] })) };
      }
      if (action === "searxng.status" || action === "google.status" || action === "images.status" || action === "voice.status" || action === "desktop.status") {
        const prefix = action.split(".")[0] as SidecarId;
        return sidecarCardFields(node, prefix, prefix === "searxng");
      }
      const source = mockAudit();
      const from = typeof args.from === "string" ? args.from : "";
      const to = typeof args.to === "string" ? args.to : "";
      if (action === "audit.export") return source.exportLines(from, to);
      return source.search({ result: "any", ...args, from, to } as AuditQuery);
    },
    cancel(id) { const job = jobs.find(item => item.id === id); if (job) job.state = "cancelled"; },
    async refreshJobs(node) {
      return node ? jobs.filter(job => job.node === node) : [...jobs];
    },
    async readJob(id) {
      return jobs.find(item => item.id === id) ?? null;
    },
    async cancelJob(id) {
      const job = jobs.find(item => item.id === id);
      if (job) job.state = "cancelled";
    },
    async jobStatus(id) {
      return bundleJobs.get(id) ?? null;
    },
    async downloadBundle(node, jobId) {
      const status = bundleJobs.get(jobId);
      if (!status || status.node !== node || status.state !== "done" || !status.fileName) {
        throw new Error(en.failed);
      }
      return { fileName: status.fileName, bytes: new Uint8Array(SAMPLE_GZIP_BUNDLE) };
    },
  };
}
