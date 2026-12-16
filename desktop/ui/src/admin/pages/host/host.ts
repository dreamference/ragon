import { en } from "../../english";
import type { Action } from "../../transport";
import { hostActionHelp, hostFieldHelp, hostText as text } from "./english";

export type HostCheckState = "ok" | "warn" | "fail";

export interface HostCheckFix {
  kind: "action" | "manual";
  action: "host.setup" | "host.root-helper.install" | null;
  verbs: string[];
  manual: string;
  commands: string[];
}

export interface HostCheckItem {
  id: string;
  title: string;
  name: string;
  state: HostCheckState;
  explanation: string;
  fix: HostCheckFix | null;
}

export interface RootHelperStatus {
  installed: boolean;
  safe: boolean;
  current: boolean;
  works: boolean;
  path: string;
  verbs: string[];
  manualInstall: string;
  manualRemove: string;
}

export interface HostSnapshot {
  ok: boolean;
  checks: HostCheckItem[];
  rootHelper: RootHelperStatus | null;
}

export interface BundleJobStatus {
  id: string;
  node: string;
  state: "queued" | "running" | "done" | "failed" | "cancelled" | "interrupted" | "unknown";
  fileName: string | null;
  byteSize: number | null;
  downloadOnly: boolean;
}

export interface DownloadedBundle {
  fileName: string;
  bytes: Uint8Array;
}

export const MANUAL_INSTALL_COMMAND = "sudo ragon-admin host root-helper install";
export const MANUAL_REMOVE_COMMAND = "sudo ragon-admin host root-helper remove";

function plainObject(value: unknown): Record<string, unknown> | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

function safeStrings(value: unknown, maxLen = 256): string[] {
  if (!Array.isArray(value)) return [];
  return value.filter(
    (item): item is string => typeof item === "string" && item.length > 0 && item.length <= maxLen,
  );
}

function stateOrder(state: HostCheckState): number {
  if (state === "fail") return 0;
  if (state === "warn") return 1;
  return 2;
}

function parseFix(raw: unknown): HostCheckFix | null {
  const obj = plainObject(raw);
  if (!obj) return null;
  const kind = obj.kind === "action" ? "action" : obj.kind === "manual" ? "manual" : null;
  if (!kind) return null;
  const action =
    obj.action === "host.setup" || obj.action === "host.root-helper.install" ? obj.action : null;
  const manual = typeof obj.manual === "string" ? obj.manual.trim() : "";
  return {
    kind,
    action,
    verbs: safeStrings(obj.verbs, 128),
    manual,
    commands: safeStrings(obj.commands, 512),
  };
}

export function parseRootHelperStatus(raw: unknown): RootHelperStatus | null {
  const obj = plainObject(raw);
  if (!obj || typeof obj.installed !== "boolean" || typeof obj.works !== "boolean") return null;
  return {
    installed: obj.installed,
    safe: obj.safe === true,
    current: obj.current === true,
    works: obj.works,
    path: typeof obj.path === "string" && obj.path ? obj.path : "/usr/local/sbin/ragon-node-root",
    verbs: safeStrings(obj.verbs, 64),
    manualInstall:
      typeof obj.manualInstall === "string" && obj.manualInstall
        ? obj.manualInstall
        : MANUAL_INSTALL_COMMAND,
    manualRemove:
      typeof obj.manualRemove === "string" && obj.manualRemove
        ? obj.manualRemove
        : MANUAL_REMOVE_COMMAND,
  };
}

/** Parses `host.check` structured fields fail-closed and orders problems first (RQ-11.2, RQ-22.1). */
export function parseHostSnapshot(fields: unknown): HostSnapshot | null {
  const obj = plainObject(fields);
  if (!obj || !Array.isArray(obj.checks)) return null;
  const checks: HostCheckItem[] = [];
  for (const raw of obj.checks) {
    const item = plainObject(raw);
    if (!item || typeof item.id !== "string" || !item.id) return null;
    const state = item.state;
    if (state !== "ok" && state !== "warn" && state !== "fail") return null;
    const title = typeof item.title === "string" && item.title ? item.title : item.id;
    const name = typeof item.name === "string" && item.name ? item.name : title;
    const explanation = typeof item.explanation === "string" ? item.explanation : "";
    checks.push({
      id: item.id,
      title,
      name,
      state,
      explanation,
      fix: state === "ok" ? null : parseFix(item.fix),
    });
  }
  checks.sort((left, right) => stateOrder(left.state) - stateOrder(right.state));
  const ok = typeof obj.ok === "boolean" ? obj.ok : !checks.some(item => item.state === "fail");
  return {
    ok,
    checks,
    rootHelper: parseRootHelperStatus(obj.rootHelper),
  };
}

/** Parses a `diag.bundle` job record into metadata only; never reads bundle content fields. */
export function parseBundleJobStatus(raw: unknown): BundleJobStatus | null {
  const obj = plainObject(raw);
  if (!obj || typeof obj.id !== "string" || typeof obj.node !== "string") return null;
  if (obj.action !== undefined && obj.action !== "diag.bundle") return null;
  const rawState = obj.state;
  const state =
    rawState === "queued" ||
    rawState === "running" ||
    rawState === "done" ||
    rawState === "failed" ||
    rawState === "cancelled" ||
    rawState === "interrupted" ||
    rawState === "unknown"
      ? rawState
      : null;
  if (!state) return null;
  const result = plainObject(obj.result);
  const fields = plainObject(result?.fields);
  const fileName =
    typeof fields?.fileName === "string" && /^[A-Za-z0-9._-]{1,128}\.tar\.gz$/.test(fields.fileName)
      ? fields.fileName
      : null;
  const byteSize =
    typeof fields?.byteSize === "number" && Number.isInteger(fields.byteSize) && fields.byteSize > 0
      ? fields.byteSize
      : null;
  return {
    id: obj.id,
    node: obj.node,
    state,
    fileName,
    byteSize,
    downloadOnly: fields?.downloadOnly !== false,
  };
}

export function registerHostHelp(help: {
  actionHelp: Record<string, string>;
  fieldHelp: Record<string, string>;
}): void {
  // Lazy entries: the table reads the source object when asked, so a language switch shows at once.
  for (const key of Object.keys(hostActionHelp)) {
    if (!(key in help.actionHelp)) Object.defineProperty(help.actionHelp, key, { get: () => hostActionHelp[key], enumerable: true, configurable: true });
  }
  for (const key of Object.keys(hostFieldHelp)) {
    if (!(key in help.fieldHelp)) Object.defineProperty(help.fieldHelp, key, { get: () => hostFieldHelp[key], enumerable: true, configurable: true });
  }
}

export const hostActions: Action[] = [
  {
    id: "host.check",
    area: "host",
    get label() { return text.checkNode; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.checkNode, node),
    command: () => "ragon-admin host check",
  },
  {
    id: "host.setup",
    area: "host",
    get label() { return text.fixAll; },
    risk: "risky",
    inputs: {},
    effect: text.setupEffect,
    command: () => "ragon-admin host setup --yes",
  },
  {
    id: "host.root-helper.status",
    area: "host",
    get label() { return text.rootHelperHeading; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.rootHelperHeading, node),
    command: () => "ragon-admin host root-helper status",
  },
  {
    id: "host.root-helper.install",
    area: "host",
    get label() { return text.showInstallCommand; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.showInstallCommand, node),
    command: () => MANUAL_INSTALL_COMMAND,
  },
  {
    id: "host.root-helper.remove",
    area: "host",
    get label() { return text.showRemoveCommand; },
    risk: "read",
    inputs: {},
    effect: node => en.page(text.showRemoveCommand, node),
    command: () => MANUAL_REMOVE_COMMAND,
  },
  {
    id: "diag.bundle",
    area: "host",
    get label() { return text.makeBundle; },
    risk: "read",
    inputs: { node: { get label() { return en.node; }, kind: "pick:node.list" } },
    effect: text.bundleEffect,
    command: inputs => `ragon-admin status # diag.bundle ${String(inputs.node ?? "<node>")}`,
  },
];

/** Saves a scrubbed support bundle archive on the admin's machine via browser file download. */
export function saveBundleFile(name: string, bytes: Uint8Array): void {
  const safeBytes = new Uint8Array(bytes.byteLength);
  safeBytes.set(bytes);
  const url = URL.createObjectURL(new Blob([safeBytes], { type: "application/gzip" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  link.click();
  URL.revokeObjectURL(url);
}
