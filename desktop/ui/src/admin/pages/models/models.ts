import type { Action, Inputs, Job, NodeInfo, Request, Result, StepUpRequired } from "../../transport";
import { modelsText as t } from "./english";

export interface ModelRow {
  name: string;
  displayName: string;
  repo: string;
  sizeBytes: number;
  size: string;
  minMemoryGb: number;
  onDisk: boolean;
  tensorized: boolean;
  inUse: boolean;
  configured: boolean;
}

export interface MemoryCheck {
  safe: boolean;
  reason: string;
  requiredGb: number;
  availableGb: number;
  totalGb: number;
}

export interface ModelsOverview {
  models: ModelRow[];
  diskBytes: number;
  servedModel: string | null;
  configuredModel: string;
  diffusionEnabled: boolean;
}

export interface AdapterRow {
  name: string;
  version: string;
  displayName: string;
  repo: string;
  commit: string;
  rank: number;
  trust: "dreamference" | "third-party";
  base: string;
  baseMatches: boolean;
}

export interface AvailableAdapter {
  name: string;
  version: string;
  displayName: string;
  baseAlias: string;
}

export interface AdaptersOverview {
  installed: AdapterRow[];
  available: AvailableAdapter[];
  baseKey: string | null;
}

export interface ModelsSnapshot {
  overview: ModelsOverview;
  adapters: AdaptersOverview;
}

export interface ModelsMockOptions {
  availableMemoryGb?: number;
  totalMemoryGb?: number;
  hostSafe?: boolean;
  diffusionEnabled?: boolean;
  airgapped?: boolean;
}

const nonNegative = (value: unknown): number | undefined =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;

export function formatBytes(bytes: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = Math.max(0, bytes);
  let index = 0;
  while (value >= 1000 && index < units.length - 1) {
    value /= 1000;
    index += 1;
  }
  return `${index === 0 ? Math.round(value) : value.toFixed(1)} ${units[index]}`;
}

/** Parses `model.list` fields strictly, stripping unexpected properties and refusing malformed shapes. */
export function parseModelsOverview(answer: Result | StepUpRequired): ModelsOverview | undefined {
  if ("stepUp" in answer || answer.ok === false) return undefined;
  const fields = answer.fields;
  if (!fields || !Array.isArray(fields.models)) return undefined;
  const diskBytes = nonNegative(fields.diskBytes);
  const configuredModel = typeof fields.configuredModel === "string" ? fields.configuredModel : undefined;
  const servedRaw = fields.servedModel;
  const servedModel = servedRaw === null || servedRaw === undefined ? null : typeof servedRaw === "string" ? servedRaw : undefined;
  if (diskBytes === undefined || configuredModel === undefined || servedModel === undefined) return undefined;
  const models: ModelRow[] = [];
  for (const item of fields.models) {
    if (!item || typeof item !== "object") return undefined;
    const raw = item as Record<string, unknown>;
    const sizeBytes = nonNegative(raw.sizeBytes);
    const minMemoryGb = nonNegative(raw.minMemoryGb);
    if (
      typeof raw.name !== "string" ||
      typeof raw.displayName !== "string" ||
      typeof raw.repo !== "string" ||
      sizeBytes === undefined ||
      minMemoryGb === undefined ||
      typeof raw.onDisk !== "boolean" ||
      typeof raw.tensorized !== "boolean" ||
      typeof raw.inUse !== "boolean" ||
      typeof raw.configured !== "boolean"
    ) {
      return undefined;
    }
    models.push({
      name: raw.name,
      displayName: raw.displayName,
      repo: raw.repo,
      sizeBytes,
      size: typeof raw.size === "string" ? raw.size : formatBytes(sizeBytes),
      minMemoryGb,
      onDisk: raw.onDisk,
      tensorized: raw.tensorized,
      inUse: raw.inUse,
      configured: raw.configured,
    });
  }
  return {
    models,
    diskBytes,
    servedModel,
    configuredModel,
    diffusionEnabled: fields.diffusionEnabled === true,
  };
}

/** Parses `adapter.list` fields strictly, stripping unexpected properties. */
export function parseAdaptersOverview(answer: Result | StepUpRequired): AdaptersOverview | undefined {
  if ("stepUp" in answer || answer.ok === false) return undefined;
  const fields = answer.fields;
  if (!fields || !Array.isArray(fields.installed) || !Array.isArray(fields.available)) return undefined;
  const installed: AdapterRow[] = [];
  for (const item of fields.installed) {
    if (!item || typeof item !== "object") return undefined;
    const raw = item as Record<string, unknown>;
    const rank = nonNegative(raw.rank);
    const trust = raw.trust === "third-party" ? "third-party" : raw.trust === "dreamference" ? "dreamference" : undefined;
    if (
      typeof raw.name !== "string" ||
      typeof raw.version !== "string" ||
      typeof raw.repo !== "string" ||
      rank === undefined ||
      trust === undefined ||
      typeof raw.base_matches !== "boolean"
    ) {
      return undefined;
    }
    installed.push({
      name: raw.name,
      version: raw.version,
      displayName: typeof raw.display_name === "string" ? raw.display_name : raw.name,
      repo: raw.repo,
      commit: typeof raw.commit === "string" ? raw.commit : "",
      rank,
      trust,
      base: typeof raw.base === "string" ? raw.base : "",
      baseMatches: raw.base_matches,
    });
  }
  const available: AvailableAdapter[] = [];
  for (const item of fields.available) {
    if (!item || typeof item !== "object") return undefined;
    const raw = item as Record<string, unknown>;
    if (typeof raw.name !== "string") return undefined;
    available.push({
      name: raw.name,
      version: typeof raw.version === "string" ? raw.version : "",
      displayName: typeof raw.display_name === "string" ? raw.display_name : raw.name,
      baseAlias: typeof raw.base_alias === "string" ? raw.base_alias : "",
    });
  }
  const baseObj = fields.base && typeof fields.base === "object" ? (fields.base as Record<string, unknown>) : undefined;
  return {
    installed,
    available,
    baseKey: typeof baseObj?.key === "string" ? baseObj.key : null,
  };
}

export const modelListRequest = (node: string): Request => ({ node, action: "model.list", inputs: {} });
export const downloadModelRequest = (
  node: string,
  options: { model?: string; all?: boolean; tensorize?: boolean },
): Request => {
  const inputs: Inputs = { all: options.all === true, tensorize: options.tensorize === true };
  if (!inputs.all && options.model) inputs.model = options.model;
  return { node, action: "model.download", inputs };
};
export const switchModelRequest = (node: string, modelName: string): Request => ({
  node,
  action: "main-model.set",
  inputs: { modelName },
});
export const inspectModelRequest = (node: string, deep: boolean): Request => ({
  node,
  action: "main-model.inspect",
  inputs: { deep },
});
export const setDiffusionRequest = (node: string, name: string): Request => ({
  node,
  action: "diffusion-model.set",
  inputs: { name },
});
export const syncModelRequest = (node: string, targetNode: string, model: string): Request => ({
  node,
  action: "node.sync-model",
  inputs: { name: targetNode, model },
});
export const clearTensorizeCacheRequest = (node: string): Request => ({
  node,
  action: "clear.tensorize-cache",
  inputs: {},
});
export const clearModelCacheRequest = (node: string): Request => ({
  node,
  action: "clear.model-cache",
  inputs: {},
});
export const adapterListRequest = (node: string, available: boolean): Request => ({
  node,
  action: "adapter.list",
  inputs: { available },
});
export const installAdapterRequest = (
  node: string,
  options: { name?: string; repo?: string; commit?: string; confirmation?: string; thirdParty?: boolean; hfToken?: string },
): Request => {
  const inputs: Inputs = { thirdParty: options.thirdParty === true };
  if (options.name) inputs.name = options.name;
  if (options.repo) inputs.repo = options.repo;
  if (options.commit) inputs.commit = options.commit;
  if (options.confirmation) inputs.confirmation = options.confirmation;
  if (options.hfToken) inputs.hfToken = options.hfToken;
  return { node, action: "adapter.install", inputs };
};
export const removeAdapterRequest = (node: string, name: string): Request => ({
  node,
  action: "adapter.remove",
  inputs: { name },
});
export const verifyAdapterRequest = (node: string, name?: string): Request => ({
  node,
  action: "adapter.verify",
  inputs: name ? { name } : {},
});

/** Builds the Models area catalogue entries (spec sections 7.2, 7.3 sync-model, and 7.14). */
export function modelsCatalogue(diffusionEnabled = false): Action[] {
  const list: Action[] = [
    {
      id: "model.list",
      area: "models",
      label: t.listModelsLabel,
      risk: "read",
      inputs: {},
      effect: node => `${t.listModelsLabel} on ${node}`,
      command: () => "ragon-admin model list",
    },
    {
      id: "model.download",
      area: "models",
      label: t.downloadLabel,
      risk: "change",
      long: true,
      network: true,
      inputs: {
        model: { label: t.downloadModelField, kind: "model?" },
        all: { label: t.downloadAllField, kind: "bool" },
        tensorize: { label: t.tensorizeField, kind: "bool" },
      },
      effect: (node, inputs) => t.downloadEffect(node, inputs.all ? "all models" : String(inputs.model || "<model>")),
      command: inputs => {
        const parts = ["ragon-admin model download"];
        if (inputs.all) parts.push("--all");
        else if (inputs.model) parts.push("--model", String(inputs.model));
        if (inputs.tensorize) parts.push("--tensorize");
        return parts.join(" ");
      },
    },
    {
      id: "main-model.set",
      area: "models",
      label: t.switchLabel,
      risk: "change",
      inputs: { modelName: { label: t.switchField, kind: "pick:model.list" } },
      effect: (node, inputs) => t.switchEffect(node, String(inputs.modelName || "<model>")),
      command: inputs => `ragon-admin main-model set ${inputs.modelName || "<model>"}`,
    },
    {
      id: "main-model.inspect",
      area: "models",
      label: t.inspectLabel,
      risk: "read",
      inputs: { deep: { label: t.inspectDeepField, kind: "bool" } },
      effect: (node, inputs) => t.inspectEffect(node, inputs.deep === true),
      command: inputs => `ragon-admin main-model inspect${inputs.deep ? " --deep" : ""}`,
    },
  ];
  if (diffusionEnabled) {
    list.push({
      id: "diffusion-model.set",
      area: "models",
      label: t.diffusionLabel,
      risk: "change",
      inputs: { name: { label: t.diffusionField, kind: "pick:model.list" } },
      effect: (node, inputs) => t.diffusionEffect(node, String(inputs.name || "<model>")),
      command: inputs => `ragon-admin diffusion-model set ${inputs.name || "<model>"}`,
    });
  }
  list.push(
    {
      id: "node.sync-model",
      area: "models",
      label: t.syncLabel,
      risk: "change",
      long: true,
      inputs: {
        name: { label: t.syncTargetField, kind: "pick:node.list" },
        model: { label: t.syncModelField, kind: "pick:model.list" },
      },
      effect: (node, inputs) => t.syncEffect(node, String(inputs.name || "<node>"), String(inputs.model || "<model>")),
      command: inputs => `ragon-admin node sync-model ${inputs.name || "<node>"} --model ${inputs.model || "<model>"}`,
    },
    {
      id: "clear.tensorize-cache",
      area: "models",
      label: t.clearTensorizeLabel,
      risk: "risky",
      long: true,
      inputs: {},
      effect: node => t.clearTensorizeEffect(node),
      command: () => "ragon-admin clear tensorize-cache",
    },
    {
      id: "clear.model-cache",
      area: "models",
      label: t.clearModelCacheLabel,
      risk: "danger",
      long: true,
      inputs: {},
      effect: node => t.clearModelCacheEffect(node),
      command: () => "ragon-admin clear model-cache",
    },
    {
      id: "adapter.list",
      area: "models",
      label: t.listAdaptersLabel,
      risk: "read",
      inputs: { available: { label: t.cataloguedTitle, kind: "bool" } },
      effect: node => `${t.listAdaptersLabel} on ${node}`,
      command: inputs => `ragon-admin adapter list${inputs.available ? " --available" : ""}`,
    },
    {
      id: "adapter.install",
      area: "models",
      label: t.adapterInstallLabel,
      risk: "change",
      long: true,
      network: true,
      when: inputs => (inputs.thirdParty === true ? "risky" : undefined),
      inputs: {
        name: { label: t.adapterNameField, kind: "pick:adapter.available?" },
        repo: { label: t.adapterRepoField, kind: "repo?" },
        commit: { label: t.adapterCommitField, kind: "commit?" },
        confirmation: { label: t.adapterConfirmationField, kind: "name?" },
        thirdParty: { label: t.adapterThirdPartyField, kind: "bool" },
        hfToken: { label: t.adapterTokenField, kind: "secret?" },
      },
      effect: (node, inputs) =>
        t.adapterInstallEffect(node, String(inputs.repo || inputs.name || "<adapter>"), inputs.thirdParty === true),
      command: inputs => {
        const parts = ["ragon-admin adapter install"];
        if (inputs.name) parts.push(String(inputs.name));
        if (inputs.repo) parts.push("--repo", `${inputs.repo}@${inputs.commit || "<commit>"}`);
        if (inputs.thirdParty) parts.push("--third-party");
        if (inputs.hfToken) parts.push("--hf-token", "<secret>");
        return parts.join(" ");
      },
    },
    {
      id: "adapter.remove",
      area: "models",
      label: t.adapterRemoveLabel,
      risk: "risky",
      inputs: { name: { label: t.adapterRemoveField, kind: "pick:adapter.list" } },
      effect: (node, inputs) => t.adapterRemoveEffect(node, String(inputs.name || "<adapter>")),
      command: inputs => `ragon-admin adapter remove ${inputs.name || "<adapter>"}`,
    },
    {
      id: "adapter.verify",
      area: "models",
      label: t.adapterVerifyLabel,
      risk: "read",
      long: true,
      inputs: { name: { label: t.adapterVerifyField, kind: "pick:adapter.list?" } },
      effect: (node, inputs) => t.adapterVerifyEffect(node, inputs.name ? String(inputs.name) : undefined),
      command: inputs => `ragon-admin adapter verify${inputs.name ? ` ${inputs.name}` : ""}`,
    },
  );
  return list;
}

const GB = 1e9;
const HOST_RESERVE_GB = 12;

interface NodeModelsStore {
  models: ModelRow[];
  tensorizerBytes: number;
  servedModel: string | null;
  configuredModel: string;
  installedAdapters: AdapterRow[];
}

function initialStore(isPrimary: boolean): NodeModelsStore {
  const defaultModel = "qwen3.8-27b-nvfp4-dflash2";
  return {
    servedModel: isPrimary ? defaultModel : null,
    configuredModel: defaultModel,
    tensorizerBytes: isPrimary ? 2.4 * GB : 0,
    models: [
      {
        name: defaultModel,
        displayName: "Qwen 3.8 27B NVFP4 + DFlash2",
        repo: "RadixArk/Qwen3.8-27B-NVFP4",
        sizeBytes: isPrimary ? 18.4 * GB : 0,
        size: isPrimary ? "18.4 GB" : "0 B",
        minMemoryGb: 20,
        onDisk: isPrimary,
        tensorized: isPrimary,
        inUse: isPrimary,
        configured: true,
      },
      {
        name: "qwen3.8-27b-minima-nvfp4-dflash2",
        displayName: "Qwen 3.8 27B Minima NVFP4 + DFlash2",
        repo: "minima-ai/mnma_qwen3.8_27b_nvfp4",
        sizeBytes: 0,
        size: "0 B",
        minMemoryGb: 19,
        onDisk: false,
        tensorized: false,
        inUse: false,
        configured: false,
      },
      {
        name: "qwen3.8-flash-next-nvfp4-mtp",
        displayName: "Qwen 3.8 Flash-Next NVFP4 MTP",
        repo: "local-inference-lab/Qwen3.8-Flash-Next-NVFP4",
        sizeBytes: isPrimary ? 96 * GB : 0,
        size: isPrimary ? "96.0 GB" : "0 B",
        minMemoryGb: 100,
        onDisk: isPrimary,
        tensorized: false,
        inUse: false,
        configured: false,
      },
    ],
    installedAdapters: isPrimary
      ? [
          {
            name: "rust-systems",
            version: "1.0.0",
            displayName: "Rust Systems",
            repo: "dreamference/adapter-rust-systems",
            commit: "a1b2c3d4e5f6",
            rank: 16,
            trust: "dreamference",
            base: "RadixArk/Qwen3.8-27B-NVFP4",
            baseMatches: true,
          },
        ]
      : [],
  };
}

const CATALOGUED_ADAPTERS: AvailableAdapter[] = [
  { name: "rust-systems", version: "1.0.0", displayName: "Rust Systems", baseAlias: "qwen3.8-27b-nvfp4-dflash2" },
  { name: "python-typing", version: "1.1.0", displayName: "Python Typing", baseAlias: "qwen3.8-27b-nvfp4-dflash2" },
];

/** In-memory Models and Adapters state for `mockPrimary({ models: ... })`. */
export function createModelsMock(
  nodes: NodeInfo[],
  jobs: Job[],
  nextId: () => string,
  options: ModelsMockOptions = {},
  notifyJobs: () => void = () => {},
) {
  const availableMemoryGb = options.availableMemoryGb ?? 64;
  const totalMemoryGb = options.totalMemoryGb ?? 128;
  const hostSafe = options.hostSafe !== false;
  const diffusionEnabled = options.diffusionEnabled === true;
  const airgapped = options.airgapped === true;
  if (airgapped) {
    for (const node of nodes) node.airgapped = true;
  }
  const stores = new Map<string, NodeModelsStore>(
    nodes.map((node, index) => [node.id, initialStore(index === 0)]),
  );
  const catalogue = modelsCatalogue(diffusionEnabled);

  function diskBytesOf(store: NodeModelsStore): number {
    return store.models.reduce((sum, row) => sum + row.sizeBytes, 0) + store.tensorizerBytes;
  }

  function snapshot(nodeId: string): ModelsSnapshot | undefined {
    const store = stores.get(nodeId);
    if (!store) return undefined;
    return {
      overview: {
        models: store.models.map(row => ({ ...row })),
        diskBytes: diskBytesOf(store),
        servedModel: store.servedModel,
        configuredModel: store.configuredModel,
        diffusionEnabled,
      },
      adapters: {
        installed: store.installedAdapters.map(row => ({ ...row })),
        available: airgapped ? [] : CATALOGUED_ADAPTERS.map(row => ({ ...row })),
        baseKey: store.servedModel ?? store.configuredModel,
      },
    };
  }

  function picks(nodeId: string, list: string): string[] | undefined {
    const store = stores.get(nodeId);
    if (!store) return undefined;
    if (list === "model.list") return store.models.map(row => row.name);
    if (list === "node.list") return nodes.map(item => item.id);
    if (list === "adapter.list") return store.installedAdapters.map(row => row.name);
    if (list === "adapter.available") return airgapped ? [] : CATALOGUED_ADAPTERS.map(row => row.name);
    return undefined;
  }

  function handle(request: Request): Result | undefined {
    const store = stores.get(request.node);
    const nodeInfo = nodes.find(item => item.id === request.node);
    if (!store || !nodeInfo) return undefined;
    const action = catalogue.find(item => item.id === request.action);
    if (!action) return undefined;
    const requiresNet =
      action.network === true || (action.id === "adapter.list" && request.inputs.available === true);
    if (requiresNet && (nodeInfo.airgapped || airgapped)) {
      return { ok: false, refused: "airgapped", summary: t.airgapped, fields: {} };
    }

    if (action.id === "model.list") {
      const snap = snapshot(request.node)!;
      return {
        ok: true,
        summary: `${snap.overview.models.length} model(s)`,
        fields: { ...snap.overview },
      };
    }

    if (action.id === "model.download") {
      const wantAll = request.inputs.all === true;
      const modelName = wantAll ? undefined : String(request.inputs.model || store.configuredModel);
      const targets = wantAll ? store.models : store.models.filter(row => row.name === modelName);
      if (!targets.length) throw new Error(t.actionFailed);
      const totalBytes = targets.reduce((sum, row) => sum + Math.max(row.sizeBytes, row.minMemoryGb * 0.9 * GB), 0);
      const fetched = Math.round(totalBytes * 0.65);
      const job: Job = {
        id: nextId(),
        node: request.node,
        action: action.id,
        label: action.label,
        state: "running",
        progress: 65,
        bytesFetched: fetched,
        totalBytes,
        log: [t.downloadProgress(modelName ?? "all models", formatBytes(fetched), formatBytes(totalBytes), 65)],
      };
      jobs.push(job);
      setTimeout(() => {
        if (job.state !== "running") return;
        for (const row of targets) {
          const full = Math.round(Math.max(row.sizeBytes, row.minMemoryGb * 0.9 * GB));
          row.onDisk = true;
          row.sizeBytes = full;
          row.size = formatBytes(full);
          if (request.inputs.tensorize === true) {
            row.tensorized = true;
            store.tensorizerBytes = Math.max(store.tensorizerBytes, 2.4 * GB);
          }
        }
        job.state = "done";
        job.progress = 100;
        job.bytesFetched = totalBytes;
        job.fields = { bytesFetched: totalBytes, checksum: "verified" };
        notifyJobs();
      }, 1000);
      return {
        ok: true,
        summary: t.downloadProgress(modelName ?? "all models", formatBytes(fetched), formatBytes(totalBytes), 65),
        job: job.id,
        fields: { bytesFetched: fetched, totalBytes },
      };
    }

    if (action.id === "main-model.set") {
      const modelName = String(request.inputs.modelName || "");
      const target = store.models.find(row => row.name === modelName);
      if (!target) throw new Error(t.actionFailed);
      const fitsReserve = totalMemoryGb - target.minMemoryGb >= HOST_RESERVE_GB;
      const fitsFree = availableMemoryGb >= target.minMemoryGb;
      if (!hostSafe || !fitsReserve || !fitsFree) {
        const reason = !hostSafe
          ? t.hostUnsafe(modelName)
          : t.memoryRefused(modelName, target.minMemoryGb, availableMemoryGb);
        const memory: MemoryCheck = {
          safe: false,
          reason,
          requiredGb: target.minMemoryGb,
          availableGb: availableMemoryGb,
          totalGb: totalMemoryGb,
        };
        return { ok: false, refused: "memory", summary: reason, fields: { memory } };
      }
      const previous = store.configuredModel;
      store.configuredModel = modelName;
      for (const row of store.models) row.configured = row.name === modelName;
      const memory: MemoryCheck = {
        safe: true,
        reason: "",
        requiredGb: target.minMemoryGb,
        availableGb: availableMemoryGb,
        totalGb: totalMemoryGb,
      };
      return {
        ok: true,
        summary: t.switched(modelName, previous),
        fields: { previousModel: previous, model: modelName, restartNeeded: true, memory },
      };
    }

    if (action.id === "main-model.inspect") {
      const deep = request.inputs.deep === true;
      const active = store.models.find(row => row.name === (store.servedModel ?? store.configuredModel)) ?? store.models[0];
      if (deep) {
        const job: Job = {
          id: nextId(),
          node: request.node,
          action: action.id,
          label: action.label,
          state: "running",
          log: [`Deep acceptance profile for ${active.name}.`],
        };
        jobs.push(job);
        return { ok: true, summary: `Profiling ${active.name}.`, job: job.id };
      }
      return {
        ok: true,
        summary: `${active.displayName} · 262144 context · NVFP4 · DFlash2`,
        fields: { model: active.name, architecture: "Qwen 3.8", sizeBytes: active.sizeBytes, context: 262144, quantization: "NVFP4", drafter: "DFlash2" },
      };
    }

    if (action.id === "diffusion-model.set") {
      const name = String(request.inputs.name || "");
      if (!store.models.some(row => row.name === name)) throw new Error(t.actionFailed);
      return { ok: true, summary: `Diffusion model set to ${name}.`, fields: { model: name } };
    }

    if (action.id === "node.sync-model") {
      const targetId = String(request.inputs.name || "");
      const modelName = String(request.inputs.model || "");
      const destStore = stores.get(targetId);
      const destNode = nodes.find(item => item.id === targetId);
      const sourceModel = store.models.find(row => row.name === modelName && row.onDisk);
      if (!destStore || !destNode || targetId === request.node || !sourceModel) throw new Error(t.actionFailed);
      const destModel = destStore.models.find(row => row.name === modelName);
      if (destModel) {
        destModel.onDisk = true;
        destModel.sizeBytes = sourceModel.sizeBytes;
        destModel.size = sourceModel.size;
      }
      // Signed Dreamference adapters follow the model (ADAPTERS section 6.4); third-party ones do not.
      for (const adapter of store.installedAdapters) {
        if (adapter.trust === "dreamference" && !destStore.installedAdapters.some(a => a.name === adapter.name)) {
          destStore.installedAdapters.push({ ...adapter });
        }
      }
      const job: Job = {
        id: nextId(),
        node: request.node,
        action: action.id,
        label: action.label,
        state: "done",
        bytesFetched: sourceModel.sizeBytes,
        totalBytes: sourceModel.sizeBytes,
        progress: 100,
        log: [t.synced(modelName, destNode.name, sourceModel.size)],
      };
      jobs.push(job);
      return {
        ok: true,
        summary: t.synced(modelName, destNode.name, sourceModel.size),
        job: job.id,
        fields: { bytesCopied: sourceModel.sizeBytes, target: targetId, model: modelName },
      };
    }

    if (action.id === "clear.tensorize-cache") {
      const freed = store.tensorizerBytes;
      store.tensorizerBytes = 0;
      for (const row of store.models) row.tensorized = false;
      const job: Job = {
        id: nextId(),
        node: request.node,
        action: action.id,
        label: action.label,
        state: "done",
        log: [`Freed ${formatBytes(freed)} of tensorizer cache.`],
      };
      jobs.push(job);
      return { ok: true, summary: `Freed ${formatBytes(freed)}.`, job: job.id, fields: { bytesFreed: freed } };
    }

    if (action.id === "clear.model-cache") {
      const freed = diskBytesOf(store);
      store.tensorizerBytes = 0;
      for (const row of store.models) {
        row.onDisk = false;
        row.tensorized = false;
        row.sizeBytes = 0;
        row.size = "0 B";
      }
      const job: Job = {
        id: nextId(),
        node: request.node,
        action: action.id,
        label: action.label,
        state: "done",
        log: [`Freed ${formatBytes(freed)} of model and tensorizer caches.`],
      };
      jobs.push(job);
      return { ok: true, summary: `Freed ${formatBytes(freed)}.`, job: job.id, fields: { bytesFreed: freed } };
    }

    if (action.id === "adapter.list") {
      const snap = snapshot(request.node)!;
      const wantAvailable = request.inputs.available === true;
      return {
        ok: true,
        summary: `${snap.adapters.installed.length} installed adapter(s)`,
        fields: {
          installed: snap.adapters.installed.map(row => ({
            name: row.name,
            version: row.version,
            display_name: row.displayName,
            repo: row.repo,
            commit: row.commit,
            rank: row.rank,
            trust: row.trust,
            base: row.base,
            base_matches: row.baseMatches,
          })),
          available: wantAvailable
            ? snap.adapters.available.map(row => ({
                name: row.name,
                version: row.version,
                display_name: row.displayName,
                base_alias: row.baseAlias,
              }))
            : [],
          base: snap.adapters.baseKey ? { key: snap.adapters.baseKey } : null,
        },
      };
    }

    if (action.id === "adapter.install") {
      const picked = request.inputs.name ? String(request.inputs.name) : "";
      const repo = request.inputs.repo ? String(request.inputs.repo) : "";
      const thirdParty = request.inputs.thirdParty === true;
      const validRepo = /^[A-Za-z0-9._-]{1,100}\/[A-Za-z0-9._-]{1,100}$/.test(repo);
      if ((picked === "") === (repo === "") || (repo !== "" && (!validRepo || !/^[a-f0-9]{40}$/.test(String(request.inputs.commit ?? "")))) || (thirdParty && !repo)) {
        throw new Error(t.actionFailed);
      }
      const catalogued = picked ? CATALOGUED_ADAPTERS.find(item => item.name === picked) : undefined;
      if (picked && !catalogued) throw new Error(t.actionFailed);
      const adapterName = catalogued?.name ?? repo.split("/")[1] ?? "custom-adapter";
      if (thirdParty && request.inputs.confirmation !== adapterName) {
        return { ok: false, summary: t.adapterConfirmationField };
      }
      const version = catalogued?.version ?? "0.1.0";
      const checksum = `sha256-${adapterName}`;
      store.installedAdapters = [
        ...store.installedAdapters.filter(item => item.name !== adapterName),
        {
          name: adapterName,
          version,
          displayName: catalogued?.displayName ?? adapterName,
          repo: repo || `dreamference/adapter-${adapterName}`,
          commit: "pinned000001",
          rank: 16,
          trust: thirdParty ? "third-party" : "dreamference",
          base: "RadixArk/Qwen3.8-27B-NVFP4",
          baseMatches: true,
        },
      ];
      const job: Job = {
        id: nextId(),
        node: request.node,
        action: action.id,
        label: action.label,
        state: "done",
        log: [`Installed ${adapterName} ${version} (${checksum}).`],
      };
      jobs.push(job);
      return {
        ok: true,
        summary: `Installed ${adapterName} ${version}.`,
        job: job.id,
        fields: { installed: adapterName, version, checksum, trust: thirdParty ? "third-party" : "dreamference" },
      };
    }

    if (action.id === "adapter.remove") {
      const name = String(request.inputs.name || "");
      if (!store.installedAdapters.some(item => item.name === name)) throw new Error(t.actionFailed);
      store.installedAdapters = store.installedAdapters.filter(item => item.name !== name);
      return { ok: true, summary: `Removed ${name}.`, fields: { removed: name } };
    }

    if (action.id === "adapter.verify") {
      const name = request.inputs.name ? String(request.inputs.name) : undefined;
      const targets = name ? store.installedAdapters.filter(item => item.name === name) : store.installedAdapters;
      if (name && !targets.length) throw new Error(t.actionFailed);
      const failed = targets.filter(item => !item.baseMatches);
      const job: Job = {
        id: nextId(),
        node: request.node,
        action: action.id,
        label: action.label,
        state: "done",
        log: targets.map(item => `${item.name}: ${item.baseMatches ? "ok" : "base mismatch"}`),
      };
      jobs.push(job);
      return {
        ok: failed.length === 0,
        summary: failed.length ? `${failed.length} adapter check(s) failed.` : `Verified ${targets.length} adapter(s).`,
        job: job.id,
        fields: { results: targets.map(item => ({ name: item.name, ok: item.baseMatches })) },
      };
    }

    return undefined;
  }

  return { catalogue, snapshot, picks, handle };
}
