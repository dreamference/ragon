import type { Action, AdminTransport, Inputs, NodeInfo } from "../../transport";
import { developerActionHelp, developerFieldHelp, developerText as text } from "./english";

export interface SourceCapability {
  hasSource: boolean;
  codex: boolean;
  desktop: boolean;
}

export interface SweBenchStatusSnapshot {
  runs: string[];
  lists: string[];
  files: string[];
  images: string[];
  validatedCount: number;
  rejectedCount: number;
  smokePassed: boolean;
  harnessVersion: string | null;
  summary: string;
  greyedReason: string | null;
}

export const SWE_BENCH_PICK_LISTS = [
  "swe-bench.runs",
  "swe-bench.lists",
  "swe-bench.files",
  "swe-bench.images",
] as const;

export const NETWORK_DEVELOPER_ACTIONS = new Set([
  "codex.build",
  "desktop.build",
  "swe-bench.setup",
  "swe-bench.build-images",
]);

export const LONG_DEVELOPER_ACTIONS = new Set([
  "audit.egress",
  "codex.build",
  "codex.test",
  "desktop.build",
  "swe-bench.setup",
  "swe-bench.build-images",
  "swe-bench.smoke",
  "swe-bench.run",
  "swe-bench.eval",
  "swe-bench.clean",
]);

const SWE_INSTANCE_PATTERN = /^[A-Za-z0-9_.-]+__[A-Za-z0-9_.-]+-[0-9]+$/;

function plainObject(value: unknown): Record<string, unknown> | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  return value as Record<string, unknown>;
}

export function isDeveloperActionId(actionId: string): boolean {
  return (
    actionId === "audit.egress" ||
    actionId === "codex.build" ||
    actionId === "codex.test" ||
    actionId === "desktop.build" ||
    actionId.startsWith("swe-bench.")
  );
}

/** Parses `dashboard.summary` fields fail-closed: unknown or malformed values return `null`. */
export function parseSourceCapability(fields: unknown): SourceCapability | null {
  const obj = plainObject(fields);
  if (!obj) return null;
  if (obj.sources !== undefined) {
    const sources = plainObject(obj.sources);
    if (!sources || typeof sources.codex !== "boolean" || typeof sources.desktop !== "boolean") {
      return null;
    }
    return {
      hasSource: sources.codex || sources.desktop,
      codex: sources.codex,
      desktop: sources.desktop,
    };
  }
  if (typeof obj.hasSource === "boolean") {
    return {
      hasSource: obj.hasSource,
      codex: obj.hasSource,
      desktop: obj.hasSource,
    };
  }
  return null;
}

export function capabilityFromNode(
  node?: Pick<NodeInfo, "hasSource" | "sources"> | null,
): SourceCapability | null {
  if (!node) return null;
  if (node.sources !== undefined) {
    if (typeof node.sources?.codex !== "boolean" || typeof node.sources?.desktop !== "boolean") {
      return null;
    }
    return {
      hasSource: node.sources.codex || node.sources.desktop,
      codex: node.sources.codex,
      desktop: node.sources.desktop,
    };
  }
  if (typeof node.hasSource === "boolean") {
    return {
      hasSource: node.hasSource,
      codex: node.hasSource,
      desktop: node.hasSource,
    };
  }
  return null;
}

export function nodeSourceCapability(transport: AdminTransport, node: NodeInfo): SourceCapability | null {
  if (transport.sourceCapability) return transport.sourceCapability(node.id);
  return capabilityFromNode(node);
}

export function allowsDeveloperAction(actionId: string, capability: SourceCapability | null): boolean {
  if (!isDeveloperActionId(actionId)) return true;
  if (!capability || capability.hasSource !== true) return false;
  if (actionId === "desktop.build") return capability.desktop === true;
  return capability.codex === true;
}

export function parseInstancesInput(raw: string): { items: string[] } | { error: string } {
  const trimmed = raw.trim();
  if (!trimmed) return { items: [] };
  const parts = Array.from(new Set(trimmed.split(/[\s,]+/).filter(Boolean)));
  if (parts.length > 64 || !parts.every(item => SWE_INSTANCE_PATTERN.test(item))) {
    return { error: text.invalidInstances };
  }
  return { items: parts };
}

export function validateDeveloperInputs(actionId: string, inputs: Inputs): string | null {
  if (actionId === "swe-bench.pin-images") {
    const accept = Array.isArray(inputs.accept) ? inputs.accept : [];
    const hasAccept = accept.length > 0;
    const hasNew = inputs.new === true;
    if (hasAccept === hasNew) return text.pinOneOf;
  }
  if (actionId === "swe-bench.run") {
    const instances = Array.isArray(inputs.instances) ? inputs.instances : [];
    if (instances.length > 0 && typeof inputs.subset === "string" && inputs.subset.length > 0) {
      return text.runAtMostOne;
    }
  }
  return null;
}

function safeStringArray(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter((item): item is string => typeof item === "string" && item.length > 0 && item.length <= 256);
}

export async function loadSweBenchStatus(
  transport: AdminTransport,
  nodeId: string,
): Promise<SweBenchStatusSnapshot> {
  try {
    const answer = await transport.run({ node: nodeId, action: "swe-bench.status", inputs: {} });
    if ("stepUp" in answer) {
      return {
        runs: [], lists: [], files: [], images: [],
        validatedCount: 0, rejectedCount: 0, smokePassed: false,
        harnessVersion: null, summary: text.statusUnavailable, greyedReason: null,
      };
    }
    if (answer.greyed) {
      return {
        runs: [], lists: [], files: [], images: [],
        validatedCount: 0, rejectedCount: 0, smokePassed: false,
        harnessVersion: null, summary: answer.summary, greyedReason: answer.summary,
      };
    }
    const fields = plainObject(answer.fields) ?? {};
    return {
      runs: safeStringArray(fields.runs),
      lists: safeStringArray(fields.lists),
      files: safeStringArray(fields.files),
      images: safeStringArray(fields.images),
      validatedCount: typeof fields.validatedCount === "number" ? Math.max(0, Math.trunc(fields.validatedCount)) : 0,
      rejectedCount: typeof fields.rejectedCount === "number" ? Math.max(0, Math.trunc(fields.rejectedCount)) : 0,
      smokePassed: fields.smokePassed === true,
      harnessVersion: typeof fields.harnessVersion === "string" && fields.harnessVersion ? fields.harnessVersion : null,
      summary: answer.summary || "",
      greyedReason: null,
    };
  } catch {
    return {
      runs: [], lists: [], files: [], images: [],
      validatedCount: 0, rejectedCount: 0, smokePassed: false,
      harnessVersion: null, summary: text.statusUnavailable, greyedReason: null,
    };
  }
}

function shellToken(raw: unknown): string {
  const value = String(raw ?? "");
  return /^[A-Za-z0-9_./:-]+$/.test(value) ? value : JSON.stringify(value);
}

function appendFlag(parts: string[], flag: string, value: unknown): void {
  if (value === undefined || value === false || value === "") return;
  if (value === true) {
    parts.push(flag);
    return;
  }
  if (Array.isArray(value)) {
    if (value.length > 0) parts.push(flag, value.join(","));
    return;
  }
  parts.push(flag, shellToken(value));
}

export const developerActions: Action[] = [
  {
    id: "audit.egress",
    area: "developer",
    get label() { return text.auditEgress; },
    risk: "read",
    inputs: {
      surface: { get label() { return text.surface; }, kind: ["tui", "app", "web", "compat", "docs", "sync"] },
      prompt: { get label() { return text.prompt; }, kind: "text?" },
    },
    effect: (node, inputs) => text.auditEgressEffect(String(inputs.surface ?? ""), node),
    command: inputs => {
      const parts = ["ragon-admin", "audit", "egress"];
      const surface = String(inputs.surface ?? "web");
      if (surface === "compat") parts.push("--compat", "claude");
      else if (surface) parts.push(`--${surface}`);
      if (surface !== "docs") appendFlag(parts, "--prompt", inputs.prompt);
      parts.push("--json");
      return parts.join(" ");
    },
  },
  {
    id: "codex.build",
    area: "developer",
    get label() { return text.codexBuild; },
    risk: "change",
    inputs: {
      force: { get label() { return text.force; }, kind: "bool" },
      noAudit: { get label() { return text.noAudit; }, kind: "bool" },
    },
    effect: node => text.codexBuildEffect(node),
    command: inputs => {
      const parts = ["ragon-admin", "codex", "build"];
      appendFlag(parts, "--force", inputs.force);
      appendFlag(parts, "--no-audit", inputs.noAudit);
      return parts.join(" ");
    },
  },
  {
    id: "desktop.build",
    area: "developer",
    get label() { return text.desktopBuild; },
    risk: "change",
    inputs: {},
    effect: node => text.desktopBuildEffect(node),
    command: () => "ragon-admin desktop build",
  },
  {
    id: "codex.test",
    area: "developer",
    get label() { return text.codexTest; },
    risk: "change",
    inputs: {
      filter: { get label() { return text.filter; }, kind: "text?" },
      testThreads: { get label() { return text.testThreads; }, kind: "int:1..64?" },
      jobs: { get label() { return text.jobs; }, kind: "int:1..64?" },
      memoryMax: { get label() { return text.memoryMax; }, kind: "memory?" },
      acceptSnapshots: { get label() { return text.acceptSnapshots; }, kind: "bool" },
    },
    effect: node => text.codexTestEffect(node),
    command: inputs => {
      const parts = ["ragon-admin", "codex", "test"];
      appendFlag(parts, "--filter", inputs.filter);
      appendFlag(parts, "--test-threads", inputs.testThreads);
      appendFlag(parts, "--jobs", inputs.jobs);
      appendFlag(parts, "--memory-max", inputs.memoryMax);
      appendFlag(parts, "--accept-snapshots", inputs.acceptSnapshots);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.status",
    area: "developer",
    get label() { return text.sweStatus; },
    risk: "read",
    inputs: {},
    effect: node => text.sweStatusEffect(node),
    command: () => "ragon-admin swe-bench status",
  },
  {
    id: "swe-bench.smoke",
    area: "developer",
    get label() { return text.sweSmoke; },
    risk: "risky",
    inputs: {
      idleMinutes: { get label() { return text.idleMinutes; }, kind: "int:0..120?" },
      ignoreOpenSessions: { get label() { return text.ignoreOpenSessions; }, kind: "bool" },
    },
    effect: node => text.sweSmokeEffect(node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "smoke"];
      appendFlag(parts, "--idle-minutes", inputs.idleMinutes);
      appendFlag(parts, "--ignore-open-sessions", inputs.ignoreOpenSessions);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.setup",
    area: "developer",
    get label() { return text.sweSetup; },
    risk: "change",
    inputs: {
      dataset: { get label() { return text.dataset; }, kind: "one:verified|lite|full|multilingual?" },
      validate: { get label() { return text.validate; }, kind: "bool" },
      instances: { get label() { return text.instances; }, kind: "list:sweInstance?" },
      limit: { get label() { return text.limit; }, kind: "int:1..5000?" },
      force: { get label() { return text.force; }, kind: "bool" },
    },
    effect: node => text.sweSetupEffect(node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "setup"];
      appendFlag(parts, "--dataset", inputs.dataset);
      appendFlag(parts, "--validate", inputs.validate);
      appendFlag(parts, "--instances", inputs.instances);
      appendFlag(parts, "--limit", inputs.limit);
      appendFlag(parts, "--force", inputs.force);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.build-images",
    area: "developer",
    get label() { return text.sweBuildImages; },
    risk: "change",
    inputs: {
      dataset: { get label() { return text.dataset; }, kind: "one:verified|lite|full|multilingual?" },
      instances: { get label() { return text.instances; }, kind: "list:sweInstance?" },
      subset: { get label() { return text.subset; }, kind: "pick:swe-bench.lists?" },
      languages: { get label() { return text.languages; }, kind: "list:one:c|cpp|rust|go|java|js|ruby|php?" },
      limit: { get label() { return text.limit; }, kind: "int:1..5000?" },
      force: { get label() { return text.force; }, kind: "bool" },
      validate: { get label() { return text.validate; }, kind: "bool" },
    },
    effect: node => text.sweBuildImagesEffect(node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "build-images"];
      appendFlag(parts, "--dataset", inputs.dataset);
      appendFlag(parts, "--instances", inputs.instances);
      appendFlag(parts, "--subset", inputs.subset);
      appendFlag(parts, "--languages", inputs.languages);
      appendFlag(parts, "--limit", inputs.limit);
      appendFlag(parts, "--force", inputs.force);
      appendFlag(parts, "--validate", inputs.validate);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.run",
    area: "developer",
    get label() { return text.sweRun; },
    risk: "risky",
    inputs: {
      dataset: { get label() { return text.dataset; }, kind: "one:verified|lite|full|multilingual?" },
      instances: { get label() { return text.instances; }, kind: "list:sweInstance?" },
      subset: { get label() { return text.subset; }, kind: "pick:swe-bench.lists?" },
      limit: { get label() { return text.limit; }, kind: "int:1..5000?" },
      name: { get label() { return text.runName; }, kind: "name?" },
      eval: { get label() { return text.evalAfter; }, kind: "bool" },
      codeIndex: { get label() { return text.codeIndex; }, kind: "one:off|universal|exact?" },
      prompt: { get label() { return text.systemPrompt; }, kind: "pick:swe-bench.files?" },
      mask: { get label() { return text.mask; }, kind: "one:off|on?" },
      stripNames: { get label() { return text.stripNames; }, kind: "bool" },
      refine: { get label() { return text.refine; }, kind: "bool" },
      refineVersion: { get label() { return text.refineVersion; }, kind: "one:v1|v2?" },
      taskRules: { get label() { return text.taskRules; }, kind: "pick:swe-bench.files?" },
      hooks: { get label() { return text.hooks; }, kind: "pick:swe-bench.files?" },
      until: { get label() { return text.until; }, kind: "time?" },
      idleMinutes: { get label() { return text.idleMinutes; }, kind: "int:0..120?" },
      ignoreOpenSessions: { get label() { return text.ignoreOpenSessions; }, kind: "bool" },
      label: { get label() { return text.label; }, kind: "name?" },
      restartAfterCompactions: { get label() { return text.restartAfterCompactions; }, kind: "int:0..20?" },
      turnEndCompaction: { get label() { return text.turnEndCompaction; }, kind: "one:on|off?" },
      applyPatch: { get label() { return text.applyPatch; }, kind: "one:off|freeform?" },
      execTool: { get label() { return text.execTool; }, kind: "one:function|freeform?" },
      compat: { get label() { return text.compat; }, kind: "bool" },
      dropOldOutputs: { get label() { return text.dropOldOutputs; }, kind: "bool" },
      digestInside: { get label() { return text.digestInside; }, kind: "bool" },
      hideOld: { get label() { return text.hideOld; }, kind: "bool" },
      loopGuard: { get label() { return text.loopGuard; }, kind: "bool" },
      outputBudget: { get label() { return text.outputBudget; }, kind: "int:256..1000000?" },
      sampling: { get label() { return text.sampling; }, kind: "one:default|nonthinking?" },
      testGuard: { get label() { return text.testGuard; }, kind: "bool" },
      finishCheck: { get label() { return text.finishCheck; }, kind: "bool" },
      reviewTurn: { get label() { return text.reviewTurn; }, kind: "bool" },
      strategyHint: { get label() { return text.strategyHint; }, kind: "int:0..16?" },
      removeImages: { get label() { return text.removeImages; }, kind: "bool" },
      imageChunk: { get label() { return text.imageChunk; }, kind: "int:1..500?" },
      shard: { get label() { return text.shardSpec; }, kind: "shard?" },
    },
    effect: node => text.sweRunEffect(node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "run"];
      appendFlag(parts, "--dataset", inputs.dataset);
      appendFlag(parts, "--instances", inputs.instances);
      appendFlag(parts, "--subset", inputs.subset);
      appendFlag(parts, "--limit", inputs.limit);
      appendFlag(parts, "--name", inputs.name);
      appendFlag(parts, "--eval", inputs.eval);
      appendFlag(parts, "--code-index", inputs.codeIndex);
      appendFlag(parts, "--prompt", inputs.prompt);
      if (inputs.compat === true) parts.push("--compat", "claude");
      appendFlag(parts, "--shard", inputs.shard);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.eval",
    area: "developer",
    get label() { return text.sweEval; },
    risk: "change",
    inputs: {
      run: { get label() { return text.runName; }, kind: "pick:swe-bench.runs" },
      dropTestHunks: { get label() { return text.dropTestHunks; }, kind: "bool" },
      removeImages: { get label() { return text.removeImages; }, kind: "bool" },
      imageChunk: { get label() { return text.imageChunk; }, kind: "int:1..500?" },
    },
    effect: (node, inputs) => text.sweEvalEffect(String(inputs.run ?? ""), node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "eval"];
      appendFlag(parts, "--run", inputs.run || "<run>");
      appendFlag(parts, "--drop-test-hunks", inputs.dropTestHunks);
      appendFlag(parts, "--remove-images", inputs.removeImages);
      appendFlag(parts, "--image-chunk", inputs.imageChunk);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.report",
    area: "developer",
    get label() { return text.sweReport; },
    risk: "read",
    inputs: {
      run: { get label() { return text.runName; }, kind: "pick:swe-bench.runs" },
      against: { get label() { return text.againstRun; }, kind: "pick:swe-bench.runs?" },
      dropTestHunks: { get label() { return text.dropTestHunks; }, kind: "bool" },
    },
    effect: (node, inputs) => text.sweReportEffect(String(inputs.run ?? ""), node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "report"];
      appendFlag(parts, "--run", inputs.run || "<run>");
      appendFlag(parts, "--against", inputs.against);
      appendFlag(parts, "--drop-test-hunks", inputs.dropTestHunks);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.clean",
    area: "developer",
    get label() { return text.sweClean; },
    risk: "risky",
    when: inputs => (inputs.images === true ? "danger" : undefined),
    inputs: {
      run: { get label() { return text.runName; }, kind: "pick:swe-bench.runs?" },
      images: { get label() { return text.cleanImages; }, kind: "bool" },
    },
    effect: (node, inputs) => text.sweCleanEffect(inputs.images === true, node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "clean"];
      appendFlag(parts, "--run", inputs.run);
      appendFlag(parts, "--images", inputs.images);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.pin-images",
    area: "developer",
    get label() { return text.swePinImages; },
    risk: "risky",
    inputs: {
      accept: { get label() { return text.acceptImages; }, kind: "list:pick:swe-bench.images?" },
      new: { get label() { return text.pinNew; }, kind: "bool" },
    },
    effect: node => text.swePinImagesEffect(node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "pin-images"];
      if (Array.isArray(inputs.accept) && inputs.accept.length > 0) {
        parts.push("--accept", ...inputs.accept.map(shellToken));
      }
      appendFlag(parts, "--new", inputs.new);
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.shard",
    area: "developer",
    get label() { return text.sweShard; },
    risk: "change",
    inputs: {
      list: { get label() { return text.taskList; }, kind: "pick:swe-bench.lists" },
      shards: { get label() { return text.shards; }, kind: "int:2..64" },
      dataset: { get label() { return text.dataset; }, kind: "one:verified|lite|full|multilingual?" },
      balanceBy: { get label() { return text.balanceBy; }, kind: "list:pick:swe-bench.lists?" },
    },
    effect: (node, inputs) =>
      text.sweShardEffect(String(inputs.list ?? ""), Number(inputs.shards ?? 2), node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "shard"];
      appendFlag(parts, "--list", inputs.list || "<list>");
      appendFlag(parts, "--shards", inputs.shards ?? 2);
      appendFlag(parts, "--dataset", inputs.dataset);
      if (Array.isArray(inputs.balanceBy) && inputs.balanceBy.length > 0) {
        parts.push("--balance-by", ...inputs.balanceBy.map(shellToken));
      }
      return parts.join(" ");
    },
  },
  {
    id: "swe-bench.merge",
    area: "developer",
    get label() { return text.sweMerge; },
    risk: "change",
    inputs: {
      name: { get label() { return text.mergeName; }, kind: "name" },
      runs: { get label() { return text.mergeRuns; }, kind: "list:pick:swe-bench.runs" },
    },
    effect: (node, inputs) => text.sweMergeEffect(String(inputs.name ?? ""), node),
    command: inputs => {
      const parts = ["ragon-admin", "swe-bench", "merge"];
      appendFlag(parts, "--name", inputs.name || "<name>");
      if (Array.isArray(inputs.runs) && inputs.runs.length > 0) {
        parts.push("--runs", ...inputs.runs.map(shellToken));
      }
      return parts.join(" ");
    },
  },
];

export function registerDeveloperHelp(target: {
  actionHelp: Record<string, string>;
  fieldHelp: Record<string, string>;
}): void {
  for (const [key, value] of Object.entries(developerActionHelp)) {
    target.actionHelp[key] ??= value;
  }
  for (const [key, value] of Object.entries(developerFieldHelp)) {
    target.fieldHelp[key] ??= value;
  }
}
