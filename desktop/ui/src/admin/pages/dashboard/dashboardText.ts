import type { Area } from "../../english";

export const dashboardText = {
  problemsTitle: "Problems",
  noProblems: (count: number) => `No active problems across ${count} ${count === 1 ? "node" : "nodes"}.`,
  slowNode: "No answer yet",
  unpairedNotice: "Pair this node from the primary first",
  unpairedCommand: (name: string) => `ragon-admin node add ${name}`,
  up: "Up",
  down: "Down",
  primaryRole: "Primary",
  memberRole: "Member",
  servedModel: "Served model",
  noModel: "None",
  sessionsInUse: "Sessions in use",
  memory: "Memory",
  memoryValue: (used: number, total: number) => `${used} / ${total} GB`,
  gpu: "GPU",
  gpuValue: (name: string | null, inUse: boolean) => name ? `${name} · ${inUse ? "in use" : "free"}` : "None",
  temperature: "Temperature",
  temperatureValue: (temp: number | null) => temp === null ? "—" : `${temp} °C`,
  version: "Version",
  lastBackup: "Last backup",
  backupValue: (state: "ok" | "failed" | "none", when: string | null) =>
    state === "none" ? "None" : `${state}${when ? ` (${when})` : ""}`,
  bridges: "Bridges",
  bridgesOff: "Off",
  tags: "Tags",
  noTags: "No tags",
  newTag: "New tag",
  addTag: "Add tag",
  removeTag: (tag: string) => `Remove tag ${tag}`,
  cardsView: "Cards",
  tableView: "Table",
  fleetToolbar: "Fleet controls",
  searchNodes: "Search nodes",
  searchPlaceholder: "Name, model, version or tag",
  filterState: "Filter state",
  filterTag: "Filter tag",
  allStates: "All states",
  onlineOnly: "Online",
  offlineOnly: "Offline",
  withProblems: "With problems",
  allTags: "All tags",
  showingNodes: (shown: number, total: number) => `Showing ${shown} of ${total} nodes`,
  showingNodesPaged: (start: number, end: number, matching: number, total: number) =>
    matching === 0
      ? `Showing 0 of ${total} nodes`
      : start === 1 && end === matching
        ? `Showing ${matching} of ${total} nodes`
        : matching === total
          ? `Showing ${start}–${end} of ${total} nodes`
          : `Showing ${start}–${end} of ${matching} matching nodes (${total} total)`,
  noMatchingNodes: "No nodes match the current search and filters.",
  clearFilters: "Clear filters",
  layoutGroup: "Layout",
  fleetCardsLabel: "Fleet cards",
  nodeColumn: "Node",
  stateColumn: "State",
  selectNode: (name: string) => `Select ${name}`,
  selectVisibleNodes: (count: number) => `Select ${count} visible ${count === 1 ? "node" : "nodes"}`,
  selectedScoped: (visibleSelected: number, matching: number, isFiltered: boolean, excluded: number) => {
    if (visibleSelected === 0 && excluded === 0) return "";
    const noun = matching === 1 ? "node" : "nodes";
    if (!isFiltered) return `${visibleSelected} of ${matching} fleet ${noun} selected`;
    if (excluded > 0) {
      return `${visibleSelected} of ${matching} matching ${noun} selected (${excluded} outside filter excluded)`;
    }
    return `${visibleSelected} of ${matching} matching ${noun} selected`;
  },
  fleetAction: "Fleet action",
  runOnTag: (tag: string) => `Run on tag ${tag}`,
  runOnSelected: (count: number) => `Run on ${count} selected`,
  runOnSelectedScoped: (count: number, isFiltered: boolean) =>
    isFiltered
      ? `Run on ${count} selected matching ${count === 1 ? "node" : "nodes"}`
      : `Run on ${count} selected ${count === 1 ? "node" : "nodes"}`,
  unavailableValue: "Unavailable",
  offlineTelemetryNotice: "Live readings are unavailable while this node is offline.",
  retryNodeCheck: "Retry check",
  chartsTitle: "Fleet history",
  historyLocal: "30-day history stays inside the fleet.",
  metricLabel: "Metric",
  periodLabel: "Period",
  noSamples: "No samples yet",
  fleetChartLabel: (metric: string, period: string) => `Fleet ${metric} over ${period}`,
  nodeChartLabel: (node: string, metric: string) => `${node} ${metric} chart`,
  more: "More",
  tilesTitle: "Fleet overview",
  openArea: (label: string) => `Open ${label}`,
  metrics: {
    sessions: "Sessions",
    speed: "Tokens/s",
    memory: "Memory",
    temperature: "Temperature",
    disk: "Disk",
    watts: "Watts",
  },
  periods: {
    "24h": "24 hours",
    "7d": "7 days",
    "30d": "30 days",
  },
  problemText: {
    "node-down": (node: string) => `${node} is down.`,
    "disk-full": (node: string, freeGb?: number) =>
      freeGb !== undefined ? `The disk on ${node} is nearly full (${freeGb} GB free).` : `The disk on ${node} is nearly full.`,
    "memory-pressure": (node: string) => `${node} is short of memory.`,
    "backup-failed": (node: string) => `The last backup on ${node} failed.`,
    "update-failed": (node: string) => `The last update on ${node} failed.`,
    "older-version": (node: string, version: string, newest: string) =>
      `${node} runs ${version}; newest in the fleet is ${newest}.`,
    "cert-expiring": (node: string, days: number) => `The certificate on ${node} expires in ${days} day(s).`,
    "small-memory": (node: string, gb: number) =>
      `${node} has ${gb} GB of memory, below the 36 GB the model is sized for. It starts, but expect one short conversation at a time and refused requests when other apps use memory.`,
    "unpaired": (node: string) => `Pair ${node} from the primary first.`,
  },
  fixLabels: {
    "disk-full": "Clean caches",
    "memory-pressure": "Stop server",
    "backup-failed": "Back up now",
    "update-failed": "Update node",
    "older-version": "Update node",
  },
  tileNames: {
    nodes: "Nodes",
    server: "Server",
    jobs: "Jobs",
    accounts: "Accounts",
    remote: "Remote access",
    messengers: "Messengers",
    updates: "Updates",
    host: "Warnings",
    audit: "Audit",
  } satisfies Partial<Record<Area, string>>,
};
