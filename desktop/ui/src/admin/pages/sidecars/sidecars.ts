import { formatAdminNumber } from "../../../i18n";
import { en } from "../../english";
import type { Action, AdminTransport } from "../../transport";
import { sidecarsActionHelp, sidecarsFieldHelp, sidecarsText as text } from "./english";

export type SidecarId =
  | "searxng"
  | "google"
  | "images"
  | "voice"
  | "codex"
  | "code"
  | "docs"
  | "desktop";

export const SIDECAR_ORDER: readonly SidecarId[] = [
  "searxng",
  "google",
  "images",
  "voice",
  "codex",
  "code",
  "docs",
  "desktop",
];

export type SidecarState = "running" | "stopped" | "absent" | "ready" | "missing";

export interface SidecarCardData {
  id: SidecarId;
  running: boolean | null;
  enabled: boolean;
  state: SidecarState;
  memoryBytes: number | null;
  settings: Record<string, string | number | boolean | null>;
}

export interface LastEgressAudit {
  at: string;
  session: string;
  verdict: "pass" | "fail" | "unproven";
  problemCount: number;
}

export type OverrideTier =
  | "environment"
  | "repository_config"
  | "sealed"
  | "resolver_unavailable"
  | null;

export interface AirgapSnapshot {
  level: "on" | "off";
  configured: "on" | "off";
  tier: string;
  overrideTier: OverrideTier;
  configWritable: boolean;
  lastAudit: LastEgressAudit | null;
  items: SidecarCardData[];
  /** Why an air gap that is set to on is not confirmed: a sentence of the web server's own list. */
  unconfirmed?: string;
}

export interface MockSidecarNode {
  airgapped?: boolean;
  overrideTier?: OverrideTier;
  configWritable?: boolean;
  platformRefusal?: string;
  lastAudit?: LastEgressAudit | null;
  running?: Partial<Record<SidecarId, boolean>>;
}

export const NETWORK_SIDECAR_ACTIONS: ReadonlySet<string> = new Set([
  "searxng.start",
  "searxng.status",
  "google.start",
  "google.stop",
  "google.status",
  "images.start",
  "voice.start",
  "code.setup",
  "docs.setup",
  "desktop.install",
]);

export const LONG_SIDECAR_ACTIONS: ReadonlySet<string> = new Set([
  "searxng.start",
  "images.start",
  "voice.start",
  "code.setup",
  "docs.setup",
  "desktop.install",
]);

export const sidecarsActions: Action[] = [
  {
    id: "airgap.status",
    area: "sidecars",
    get label() { return text.airgapStatusLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.airgapStatusLabel, node),
    command: () => "ragon airgapped",
  },
  {
    id: "airgap.set",
    area: "sidecars",
    get label() { return text.airgapSetLabel; },
    risk: "change",
    // Switching the protection off is danger (owner Q76b), as the catalogue's when rule says.
    when: inputs => (inputs.level === "off" ? "danger" : undefined),
    inputs: {
      level: { get label() { return text.airgapLevelField; }, kind: ["off", "on"] },
    },
    effect: (node, inputs) =>
      inputs.level === "off" ? text.airgapOffEffect(node) : text.airgapOnEffect(node),
    command: inputs => `ragon airgapped default ${inputs.level === "off" ? "off" : "on"}`,
  },
  {
    id: "searxng.status",
    area: "sidecars",
    get label() { return text.cards.searxng.statusLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.cards.searxng.statusLabel, node),
    command: () => "ragon-admin searxng status",
  },
  {
    id: "searxng.start",
    area: "sidecars",
    get label() { return text.cards.searxng.startLabel; },
    risk: "change",
    inputs: {},
    effect: text.cards.searxng.startEffect,
    command: () => "ragon-admin searxng start",
  },
  {
    id: "google.status",
    area: "sidecars",
    get label() { return text.cards.google.statusLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.cards.google.statusLabel, node),
    command: () => "ragon-admin google status",
  },
  {
    id: "google.start",
    area: "sidecars",
    get label() { return text.cards.google.startLabel; },
    risk: "change",
    inputs: {},
    effect: text.cards.google.startEffect,
    command: () => "ragon-admin google start",
  },
  {
    id: "google.stop",
    area: "sidecars",
    get label() { return text.cards.google.stopLabel; },
    risk: "risky",
    inputs: {},
    effect: text.cards.google.stopEffect,
    command: () => "ragon-admin google stop",
  },
  {
    id: "images.status",
    area: "sidecars",
    get label() { return text.cards.images.statusLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.cards.images.statusLabel, node),
    command: () => "ragon-admin images status",
  },
  {
    id: "images.start",
    area: "sidecars",
    get label() { return text.cards.images.startLabel; },
    risk: "change",
    inputs: {
      noSiglip: { get label() { return text.noSiglipField; }, kind: "bool" },
    },
    effect: text.cards.images.startEffect,
    command: inputs =>
      `ragon-admin images start${inputs.noSiglip === true ? " --no-siglip" : ""}`,
  },
  {
    id: "images.stop",
    area: "sidecars",
    get label() { return text.cards.images.stopLabel; },
    risk: "risky",
    inputs: {},
    effect: text.cards.images.stopEffect,
    command: () => "ragon-admin images stop",
  },
  {
    id: "voice.status",
    area: "sidecars",
    get label() { return text.cards.voice.statusLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.cards.voice.statusLabel, node),
    command: () => "ragon-admin voice status",
  },
  {
    id: "voice.start",
    area: "sidecars",
    get label() { return text.cards.voice.startLabel; },
    risk: "change",
    inputs: {},
    effect: text.cards.voice.startEffect,
    command: () => "ragon-admin voice start",
  },
  {
    id: "voice.stop",
    area: "sidecars",
    get label() { return text.cards.voice.stopLabel; },
    risk: "risky",
    inputs: {},
    effect: text.cards.voice.stopEffect,
    command: () => "ragon-admin voice stop",
  },
  {
    id: "codex.start",
    area: "sidecars",
    get label() { return text.cards.codex.startLabel; },
    risk: "change",
    inputs: {},
    effect: text.cards.codex.startEffect,
    command: () => "ragon-admin codex start",
  },
  {
    id: "codex.stop",
    area: "sidecars",
    get label() { return text.cards.codex.stopLabel; },
    risk: "risky",
    inputs: {},
    effect: text.cards.codex.stopEffect,
    command: () => "ragon-admin codex stop",
  },
  {
    id: "code.setup",
    area: "sidecars",
    get label() { return text.cards.code.setupLabel; },
    risk: "change",
    inputs: {},
    effect: text.cards.code.setupEffect,
    command: () => "ragon-admin code setup",
  },
  {
    id: "docs.setup",
    area: "sidecars",
    get label() { return text.cards.docs.setupLabel; },
    risk: "change",
    inputs: {},
    effect: text.cards.docs.setupEffect,
    command: () => "ragon-admin docs setup",
  },
  {
    id: "desktop.status",
    area: "sidecars",
    get label() { return text.cards.desktop.statusLabel; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.cards.desktop.statusLabel, node),
    command: () => "ragon-admin desktop status",
  },
  {
    id: "desktop.install",
    area: "sidecars",
    get label() { return text.cards.desktop.installLabel; },
    risk: "change",
    inputs: {},
    effect: text.cards.desktop.installEffect,
    command: () => "ragon-admin desktop install",
  },
];

const SIDECAR_IDS_SET: ReadonlySet<string> = new Set(sidecarsActions.map(action => action.id));

export function isSidecarsActionId(actionId: string): boolean {
  return SIDECAR_IDS_SET.has(actionId);
}

/** Adds a help entry that reads its text when asked, so a language switch shows at once. */
function lazyHelp(table: Record<string, string>, key: string, read: () => string): void {
  if (key in table) return;
  Object.defineProperty(table, key, { get: read, enumerable: true, configurable: true });
}

export function registerSidecarsHelp(target: {
  actionHelp: Record<string, string>;
  fieldHelp: Record<string, string>;
}): void {
  for (const key of Object.keys(sidecarsActionHelp)) lazyHelp(target.actionHelp, key, () => sidecarsActionHelp[key]);
  for (const key of Object.keys(sidecarsFieldHelp)) lazyHelp(target.fieldHelp, key, () => sidecarsFieldHelp[key]);
}

function plainObject(value: unknown): Record<string, unknown> | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

const VALID_SIDECAR_IDS = new Set<string>(SIDECAR_ORDER);
const VALID_STATES = new Set<string>(["running", "stopped", "absent", "ready", "missing"]);
const VALID_VERDICTS = new Set<string>(["pass", "fail", "unproven"]);
const VALID_SESSIONS = new Set<string>([
  "exec",
  "tui",
  "web",
  "app",
  "compat",
  "ide",
  "docs",
  "sync",
]);
const VALID_OVERRIDES = new Set<string>([
  "environment",
  "repository_config",
  "sealed",
  "resolver_unavailable",
]);

function sanitizeSettings(
  raw: unknown,
): Record<string, string | number | boolean | null> {
  const obj = plainObject(raw);
  if (!obj) return {};
  const out: Record<string, string | number | boolean | null> = {};
  for (const [key, value] of Object.entries(obj)) {
    const lower = key.toLowerCase();
    if (
      lower.includes("secret") ||
      lower.includes("token") ||
      lower.includes("password") ||
      lower.includes("email") ||
      lower.includes("path") ||
      lower.includes("key")
    ) {
      continue;
    }
    if (value === null || typeof value === "boolean") {
      out[key] = value;
    } else if (typeof value === "number" && Number.isFinite(value)) {
      out[key] = value;
    } else if (
      typeof value === "string" &&
      value.length <= 128 &&
      !value.includes("\\") &&
      !value.includes("@") &&
      (key === "model" ? !value.startsWith("/") : !value.includes("/"))
    ) {
      out[key] = value;
    }
  }
  return out;
}

export function parseSidecarCard(raw: unknown): SidecarCardData | null {
  const obj = plainObject(raw);
  if (!obj || typeof obj.id !== "string" || !VALID_SIDECAR_IDS.has(obj.id)) return null;
  const running = typeof obj.running === "boolean" ? obj.running : null;
  const enabled = obj.enabled === true;
  const state: SidecarState =
    typeof obj.state === "string" && VALID_STATES.has(obj.state)
      ? (obj.state as SidecarState)
      : running
        ? "running"
        : enabled
          ? "stopped"
          : "absent";
  const memoryBytes =
    typeof obj.memoryBytes === "number" && Number.isFinite(obj.memoryBytes) && obj.memoryBytes >= 0
      ? obj.memoryBytes
      : null;
  return {
    id: obj.id as SidecarId,
    running,
    enabled,
    state,
    memoryBytes,
    settings: sanitizeSettings(obj.settings),
  };
}

function parseLastAudit(raw: unknown): LastEgressAudit | null {
  const obj = plainObject(raw);
  if (!obj) return null;
  if (
    typeof obj.at !== "string" ||
    !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:Z|[+-]\d{2}:\d{2})$/.test(obj.at) ||
    typeof obj.session !== "string" ||
    !VALID_SESSIONS.has(obj.session) ||
    typeof obj.verdict !== "string" ||
    !VALID_VERDICTS.has(obj.verdict)
  ) {
    return null;
  }
  const problemCount =
    typeof obj.problemCount === "number" && Number.isFinite(obj.problemCount) && obj.problemCount >= 0
      ? Math.min(1000, Math.floor(obj.problemCount))
      : 0;
  return {
    at: obj.at,
    session: obj.session,
    verdict: obj.verdict as LastEgressAudit["verdict"],
    problemCount,
  };
}

/** Fail-closed parser for `airgap.status` / `airgap.set` structured fields. */
export function parseAirgapSnapshot(fields: unknown): AirgapSnapshot | null {
  const obj = plainObject(fields);
  if (!obj) return null;
  const level: "on" | "off" = obj.level === "off" ? "off" : "on";
  const configured: "on" | "off" = obj.configured === "off" ? "off" : "on";
  const tier =
    typeof obj.tier === "string" && obj.tier.length > 0 && !obj.tier.includes("/")
      ? obj.tier
      : "unavailable";
  const overrideTier: OverrideTier =
    typeof obj.overrideTier === "string" && VALID_OVERRIDES.has(obj.overrideTier)
      ? (obj.overrideTier as OverrideTier)
      : null;
  const configWritable = obj.configWritable === true;
  const byId = new Map<SidecarId, SidecarCardData>();
  if (Array.isArray(obj.items)) {
    for (const rawItem of obj.items) {
      const parsed = parseSidecarCard(rawItem);
      if (parsed) byId.set(parsed.id, parsed);
    }
  }
  const items: SidecarCardData[] = SIDECAR_ORDER.map(
    id =>
      byId.get(id) ?? {
        id,
        running: id === "code" || id === "docs" || id === "desktop" ? null : false,
        enabled: false,
        state: id === "code" || id === "docs" || id === "desktop" ? "missing" : "absent",
        memoryBytes: null,
        settings: {},
      },
  );
  return {
    level,
    configured,
    tier,
    overrideTier,
    configWritable,
    lastAudit: parseLastAudit(obj.lastAudit),
    items,
    ...(level === "off" && configured === "on" && typeof obj.unconfirmed === "string"
      && { unconfirmed: obj.unconfirmed }),
  };
}

export function formatMemoryBytes(bytes: number | null, id: SidecarId, running: boolean | null): string {
  if (bytes !== null && Number.isFinite(bytes) && bytes >= 0) {
    const one = (value: number) => formatAdminNumber(value, { minimumFractionDigits: 1, maximumFractionDigits: 1, useGrouping: false });
    if (bytes >= 1024 ** 3) return text.memoryGiB(one(bytes / 1024 ** 3));
    return text.memoryMiB(one(bytes / 1024 ** 2));
  }
  if (id === "code" || id === "docs") return text.memoryOnDemand;
  if (id === "desktop") return text.memoryClientSession;
  return running ? text.unavailable : text.memoryNotRunning;
}

export function formatAuditSummary(audit: LastEgressAudit | null): string {
  if (!audit) return text.lastAuditNone;
  const stamp = audit.at.replace("T", " ").replace("+00:00", "Z");
  if (audit.verdict === "pass") return text.lastAuditPass(stamp, audit.session);
  if (audit.verdict === "fail") return text.lastAuditFail(stamp, audit.session, audit.problemCount);
  return text.lastAuditUnproven(stamp, audit.session);
}

export function describeSettings(card: SidecarCardData): string {
  const s = card.settings;
  const ready = (flag: unknown) => flag === true ? text.wordReady : text.wordMissing;
  switch (card.id) {
    case "searxng": {
      const port = String(s.port ?? 8888);
      const parts = [s.bind === "lan" ? text.settingsPortLan(port) : text.settingsPortLoopback(port)];
      if (typeof s.configMode === "string" && s.configMode !== "absent") {
        parts.push(text.settingsConfig(s.configMode));
      }
      if (typeof s.healthyEngines === "number") {
        parts.push(typeof s.suspendedEngines === "number" && s.suspendedEngines > 0
          ? text.settingsEnginesSuspended(s.healthyEngines, s.suspendedEngines)
          : text.settingsEngines(s.healthyEngines));
      }
      return parts.join(" · ");
    }
    case "google": {
      const count = typeof s.connectedAccounts === "number" ? s.connectedAccounts : 0;
      return text.settingsGoogle(String(s.port ?? 8767), count);
    }
    case "images": {
      const siglip = s.siglipRunning === true ? text.siglipRunning : text.siglipOff;
      const stored = typeof s.storedImages === "number" ? s.storedImages : 0;
      const mcp = s.mcpReady === true ? text.mcpReady : text.mcpMissing;
      return text.settingsImages(String(s.port ?? 8768), siglip, stored, mcp);
    }
    case "voice":
      return text.settingsVoice(String(s.port ?? 8100), String(s.model ?? "Systran/faster-whisper-small"), String(s.device ?? "cpu"));
    case "codex":
      return text.settingsCodex(ready(s.binaryReady));
    case "code":
      return text.settingsCode(ready(s.binaryReady), Number(s.installedIndexers ?? 0), Number(s.totalIndexers ?? 0));
    case "docs":
      return text.settingsDocs(ready(s.binaryReady), ready(s.runtimeReady), ready(s.ocrReady));
    case "desktop":
      return text.settingsDesktop(
        typeof s.version === "string" ? s.version : text.wordNone,
        ready(s.bundledRagon),
        s.sandboxCovered === true ? text.wordCovered : text.wordNeedsProfile,
      );
  }
}

export async function loadSidecars(
  transport: AdminTransport,
  nodeId: string,
): Promise<AirgapSnapshot | null> {
  const actions = new Set(transport.catalogue(nodeId).map(action => action.id));
  if (!actions.has("airgap.status")) return null;
  let base: AirgapSnapshot | null = null;
  try {
    base = parseAirgapSnapshot(await transport.read(nodeId, "airgap.status", {}));
  } catch {
    return null;
  }
  if (!base) return null;
  if (base.level === "off" && actions.has("searxng.status")) {
    const searx = await Promise.allSettled([transport.read(nodeId, "searxng.status", {})]);
    if (searx[0].status === "fulfilled") {
      const rich = parseSidecarCard(searx[0].value);
      if (rich && rich.id === "searxng") {
        base = {
          ...base,
          items: base.items.map(item => (item.id === "searxng" ? rich : item)),
        };
      }
    }
  }
  return base;
}
