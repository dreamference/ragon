import type { AdminTransport, Request } from "../../transport";

export const signinModes = ["off", "optional", "required"] as const;
export type SigninMode = typeof signinModes[number];

export interface ActiveProvider {
  revision: number; label: string; issuer: string; clientId: string;
  secretConfigured: boolean; callback: string; endpoints: Array<{ name: string; url: string }> | null; approved: boolean;
}
export interface SigninStatus {
  mode: SigninMode;
  revision: number;
  active: ActiveProvider | null;
  staged: ActiveProvider | null;
  lastTest: { ok: boolean; at: number | null } | null;
}
export interface PreviewBlocker { code: string; text: string }
export interface SigninPreview {
  mode: SigninMode;
  conditions: Record<string, boolean>;
  blockers: PreviewBlocker[];
  localOnlyLive: Array<{ username: string; sessions: number; keys: number }>;
  emptyPassword: string[];
  belowPolicy: string[] | null;
  companyOnly: string[];
  uncheckedLinks: string[];
  admins: string[];
  members: Array<{ name: string; release: string | null; canEnforce: boolean }>;
}
export interface LinkEntry {
  username: string;
  role: string;
  issuer: string;
  subject: string;
  checked: number | null;
  checkResult: string | null;
  review: boolean;
  suspended: boolean;
  unchecked: boolean;
}
export interface DenyRecord { username: string; since: number | null }
export interface RecheckRound { closed: number | null; links: number; yes: number; no: number; unknown: number; ended: number; held: number }
export interface RecheckStatus {
  hours: number;
  off: string;
  last: RecheckRound | null;
  open: { links: number; done: number };
  next: number | null;
  held: number;
  lines: Array<{ level: string; text: string }>;
}
export interface KeyStatus {
  current: { kid: string; since: number | null };
  next: { kid: string; signsAt: number | null } | null;
  retiring: { kid: string; deletedAt: number | null } | null;
  autoDays: number | null;
  autoOffReason: string;
}
export interface PolicyGroup { count: number; usernames: string[] }
export interface PolicyReport { active: boolean; empty: PolicyGroup; belowPolicy: PolicyGroup; belowPolicyAdmins: PolicyGroup; unchecked: number }
export interface SigninSnapshot {
  recheck: RecheckStatus | undefined;
  key: KeyStatus | undefined;
  policy: PolicyReport | undefined;
  status: SigninStatus;
  preview: SigninPreview | undefined;
  links: LinkEntry[];
  denied: DenyRecord[];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);
const str = (value: unknown, fallback = ""): string => typeof value === "string" ? value : fallback;
const epoch = (value: unknown): number | null => typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null;
const names = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
const USERNAME = /^[^\u0000-\u001f\u007f-\u009f/\\]{1,256}$/;
const isMode = (value: unknown): value is SigninMode => (signinModes as readonly unknown[]).includes(value);

export function parseProvider(raw: unknown): ActiveProvider | null {
  if (!isRecord(raw)) return null;
  const endpoints = isRecord(raw.endpoints)
    ? Object.entries(raw.endpoints).filter(([, url]) => typeof url === "string").map(([name, url]) => ({ name, url: String(url) }))
    : null;
  return {
    revision: Number(raw.revision) || 0, label: str(raw.label), issuer: str(raw.issuer), clientId: str(raw.clientId),
    secretConfigured: raw.secretConfigured === true, callback: str(raw.callback), endpoints, approved: raw.approved === true,
  };
}

export function parseStatus(raw: unknown): SigninStatus | undefined {
  if (!isRecord(raw) || !isMode(raw.mode)) return undefined;
  const active = parseProvider(raw.active);
  const staged = parseProvider(raw.staged);
  const last = isRecord(raw.lastTest) ? { ok: raw.lastTest.ok === true, at: epoch(raw.lastTest.at) } : null;
  return { mode: raw.mode, revision: Number(raw.revision) || 0, active, staged, lastTest: last };
}

export function parsePreview(raw: unknown): SigninPreview | undefined {
  if (!isRecord(raw) || !isMode(raw.mode)) return undefined;
  const conditions: Record<string, boolean> = {};
  if (isRecord(raw.conditions)) for (const [key, value] of Object.entries(raw.conditions)) conditions[key] = value === true;
  const blockers = Array.isArray(raw.blockers)
    ? raw.blockers.filter(isRecord).map(item => ({ code: str(item.code), text: str(item.text) }))
    : [];
  const members = Array.isArray(raw.members)
    ? raw.members.filter(isRecord).map(item => ({
      name: str(item.name), release: typeof item.release === "string" ? item.release : null, canEnforce: item.canEnforce === true,
    }))
    : [];
  const localOnlyLive = Array.isArray(raw.localOnlyLive)
    ? raw.localOnlyLive.filter(isRecord).map(item => ({
      username: str(item.username), sessions: Number(item.sessions) || 0, keys: Number(item.keys) || 0,
    }))
    : [];
  const admins = Array.isArray(raw.admins) ? raw.admins.filter(isRecord).map(item => str(item.username)).filter(Boolean) : [];
  return {
    mode: raw.mode, conditions, blockers, localOnlyLive, members, admins,
    emptyPassword: names(raw.emptyPassword),
    belowPolicy: Array.isArray(raw.belowPolicy) ? names(raw.belowPolicy) : null,
    companyOnly: names(raw.companyOnly),
    uncheckedLinks: names(raw.uncheckedLinks),
  };
}

const count = (value: unknown): number => typeof value === "number" && Number.isFinite(value) ? value : 0;

export function parseRecheck(raw: unknown): RecheckStatus | undefined {
  if (!isRecord(raw) || typeof raw.hours !== "number") return undefined;
  const last = isRecord(raw.last_round)
    ? { closed: epoch(raw.last_round.closed), links: count(raw.last_round.links), yes: count(raw.last_round.yes), no: count(raw.last_round.no),
      unknown: count(raw.last_round.unknown), ended: count(raw.last_round.ended), held: count(raw.last_round.held) }
    : null;
  const open = isRecord(raw.open_round) ? { links: count(raw.open_round.links), done: count(raw.open_round.done) } : { links: 0, done: 0 };
  const lines = Array.isArray(raw.lines)
    ? raw.lines.filter(isRecord).map(item => ({ level: str(item.level), text: str(item.text) })) : [];
  return { hours: raw.hours, off: typeof raw.off === "string" ? raw.off : "", last, open, next: epoch(raw.next_round), held: count(raw.held), lines };
}

export function parseKey(raw: unknown): KeyStatus | undefined {
  if (!isRecord(raw) || !isRecord(raw.current) || typeof raw.current.kid !== "string") return undefined;
  const next = isRecord(raw.next) ? { kid: str(raw.next.kid), signsAt: epoch(raw.next.signs_at) } : null;
  const retiring = isRecord(raw.retiring) ? { kid: str(raw.retiring.kid), deletedAt: epoch(raw.retiring.deleted_at) } : null;
  return {
    current: { kid: raw.current.kid, since: epoch(raw.current.since) }, next, retiring,
    autoDays: typeof raw.auto_days === "number" ? raw.auto_days : null, autoOffReason: str(raw.auto_off_reason),
  };
}

function group(raw: unknown): PolicyGroup {
  return isRecord(raw) ? { count: count(raw.count), usernames: names(raw.usernames) } : { count: 0, usernames: [] };
}

export function parsePolicy(raw: unknown): PolicyReport | undefined {
  if (!isRecord(raw) || typeof raw.active !== "boolean") return undefined;
  return { active: raw.active, empty: group(raw.empty), belowPolicy: group(raw.below_policy),
    belowPolicyAdmins: group(raw.below_policy_admins), unchecked: count(raw.unchecked) };
}

export function parseLinks(raw: unknown): LinkEntry[] | undefined {
  if (!isRecord(raw) || !Array.isArray(raw.links)) return undefined;
  return raw.links.filter(isRecord).filter(item => USERNAME.test(str(item.username))).map(item => ({
    username: str(item.username), role: str(item.role, "user"), issuer: str(item.issuer), subject: str(item.subject),
    checked: epoch(item.checked), checkResult: typeof item.checkResult === "string" ? item.checkResult : null,
    review: item.review === true, suspended: item.suspended === true, unchecked: item.unchecked === true,
  }));
}

export function parseDenied(raw: unknown): DenyRecord[] | undefined {
  if (!isRecord(raw) || !Array.isArray(raw.records)) return undefined;
  return raw.records.filter(isRecord).filter(item => USERNAME.test(str(item.username)))
    .map(item => ({ username: str(item.username), since: epoch(item.since) }));
}

/** Required is offered only while the preview reports no blocker (spec §5 point 1). */
export function requiredAvailable(preview: SigninPreview | undefined): boolean {
  return preview !== undefined && preview.blockers.length === 0
    && Object.keys(preview.conditions).length > 0 && Object.values(preview.conditions).every(Boolean);
}

/** Going to a weaker mode needs the acknowledgement (spec §5 point 4). */
export function isWayBack(from: SigninMode, to: SigninMode): boolean {
  return signinModes.indexOf(to) < signinModes.indexOf(from);
}

export async function loadSignin(transport: AdminTransport, node: string): Promise<SigninSnapshot | undefined> {
  const listed = new Set(transport.catalogue(node).map(action => action.id));
  const optional = (id: string) => listed.has(id) ? transport.read(node, id, {}).catch(() => undefined) : Promise.resolve(undefined);
  const [recheck, key, policy] = await Promise.all([
    optional("node.sso.recheck.status"), optional("node.signing-key.status"), optional("node.sso.password-policy"),
  ]);
  const [show, preview, links, denied] = await Promise.all([
    transport.read(node, "node.sso.show", {}),
    transport.read(node, "node.sso.preview", {}).catch(() => undefined),
    transport.read(node, "node.sso.links", {}).catch(() => undefined),
    transport.read(node, "node.sso.denied", {}).catch(() => undefined),
  ]);
  const status = parseStatus(show);
  if (!status) return undefined;
  return {
    status, preview: parsePreview(preview), links: parseLinks(links) ?? [], denied: parseDenied(denied) ?? [],
    recheck: parseRecheck(recheck), key: parseKey(key), policy: parsePolicy(policy),
  };
}

export function modeRequest(node: string, from: SigninMode, to: SigninMode, preview: SigninPreview | undefined, acknowledged: boolean): Request {
  if (!isMode(to) || to === from) throw new Error("mode");
  if (to === "required" && !requiredAvailable(preview)) throw new Error("blocked");
  if (isWayBack(from, to)) {
    if (!acknowledged) throw new Error("acknowledge");
    return { node, action: "node.sso.mode", inputs: { mode: to, acknowledge: true } };
  }
  return { node, action: "node.sso.mode", inputs: { mode: to } };
}

const SETTING_FIELDS = { label: "label", issuer: "issuer", clientId: "clientId", webOrigin: "webOrigin" } as const;

export function stageRequest(node: string, values: Partial<Record<keyof typeof SETTING_FIELDS, string>>): Request {
  const inputs: Record<string, string> = {};
  for (const key of Object.keys(SETTING_FIELDS) as Array<keyof typeof SETTING_FIELDS>) {
    const text = (values[key] ?? "").trim();
    if (!text) continue;
    if (text.length > 512 || /[\u0000-\u001f\u007f]/.test(text)) throw new Error(key);
    inputs[key] = text;
  }
  if (Object.keys(inputs).length === 0) throw new Error("empty");
  return { node, action: "node.sso.set", inputs };
}

export function secretRequest(node: string, secret: string): Request {
  if (!secret || secret.length > 1024 || /[\u0000-\u001f\u007f]/.test(secret)) throw new Error("secret");
  return { node, action: "node.sso.secret", inputs: { secret } };
}

export function simpleRequest(node: string, action: "node.sso.endpoints" | "node.sso.approve" | "node.sso.test"): Request {
  return { node, action, inputs: {} };
}

export function personRequest(
  node: string,
  action: "node.sso.temp-password" | "node.sso.approve-link" | "node.sso.clear-deny" | "node.user.unlock",
  username: string,
  known: readonly string[],
): Request {
  if (!known.includes(username)) throw new Error("user");
  return { node, action, inputs: { name: username } };
}

export function intervalRequest(node: string, hours: string): Request {
  if (!/^[0-9]{1,2}$/.test(hours) || Number(hours) < 1 || Number(hours) > 24) throw new Error("hours");
  return { node, action: "node.sso.recheck.interval", inputs: { hours: Number(hours) } };
}

export function recheckNowRequest(node: string, name: string, known: readonly string[]): Request {
  if (name && !known.includes(name)) throw new Error("user");
  return { node, action: "node.sso.recheck.now", inputs: name ? { name } : {} };
}

export function recheckOffRequest(node: string, reason: string): Request {
  const text = reason.trim();
  if (!text || text.length > 200 || /[\u0000-\u001f\u007f]/.test(text)) throw new Error("reason");
  return { node, action: "node.sso.recheck.off", inputs: { reason: text } };
}

export function recheckPlainRequest(node: string, action: "node.sso.recheck.confirm" | "node.sso.recheck.release" | "node.sso.recheck.on"): Request {
  return { node, action, inputs: {} };
}

export function rotateRequest(node: string, action: "node.signing-key.rotate" | "node.signing-key.rotate-and-retire", acknowledge: boolean): Request {
  return { node, action, inputs: acknowledge ? { acknowledgeOldMembers: true } : {} };
}

export function autoRequest(node: string, days: string, reason: string): Request {
  const value = days.trim().toLowerCase();
  const off = value === "off";
  if (!off && !(/^[0-9]{2,3}$/.test(value) && Number(value) >= 30 && Number(value) <= 365)) throw new Error("days");
  const why = reason.trim();
  if (off && (!why || why.length > 200)) throw new Error("reason");
  return { node, action: "node.signing-key.auto", inputs: off ? { days: value, reason: why } : { days: value } };
}
