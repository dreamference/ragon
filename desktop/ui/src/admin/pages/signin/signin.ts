import type { AdminTransport, Request } from "../../transport";

export const signinModes = ["off", "optional", "required"] as const;
export type SigninMode = typeof signinModes[number];

export interface ActiveProvider { revision: number; label: string; issuer: string; clientId: string }
export interface SigninStatus {
  mode: SigninMode;
  revision: number;
  active: ActiveProvider | null;
  staged: boolean;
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
export interface SigninSnapshot {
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

export function parseStatus(raw: unknown): SigninStatus | undefined {
  if (!isRecord(raw) || !isMode(raw.mode)) return undefined;
  const active = isRecord(raw.active)
    ? { revision: Number(raw.active.revision) || 0, label: str(raw.active.label), issuer: str(raw.active.issuer), clientId: str(raw.active.clientId) }
    : null;
  const last = isRecord(raw.lastTest) ? { ok: raw.lastTest.ok === true, at: epoch(raw.lastTest.at) } : null;
  return { mode: raw.mode, revision: Number(raw.revision) || 0, active, staged: raw.staged === true, lastTest: last };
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
  const [show, preview, links, denied] = await Promise.all([
    transport.read(node, "node.sso.show", {}),
    transport.read(node, "node.sso.preview", {}).catch(() => undefined),
    transport.read(node, "node.sso.links", {}).catch(() => undefined),
    transport.read(node, "node.sso.denied", {}).catch(() => undefined),
  ]);
  const status = parseStatus(show);
  if (!status) return undefined;
  return { status, preview: parsePreview(preview), links: parseLinks(links) ?? [], denied: parseDenied(denied) ?? [] };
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
