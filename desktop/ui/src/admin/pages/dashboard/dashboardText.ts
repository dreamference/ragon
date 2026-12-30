import { adminLocale, formatDateTime, localized, msg } from "../../../i18n";
import type { Area } from "../../english";

/** A backup time as the node reports it (ISO, UTC) in English; in the reader's date format elsewhere. */
function backupTime(when: string): string {
  const epoch = Date.parse(when);
  if (adminLocale() === "en" || Number.isNaN(epoch)) return when;
  return msg("{when} UTC", { when: formatDateTime(epoch) });
}

export const dashboardText = localized({
  problemsTitle: "Problems",
  noProblems: (count: number) => msg("No active problems across {count, plural, one {# node} other {# nodes}}.", { count }),
  slowNode: "No answer yet",
  unpairedNotice: "Pair this node from the primary first",
  unpairedCommand: (name: string) => `ragon-admin node add ${name}`, // i18n: keep (a command)
  up: "Up",
  down: "Down",
  primaryRole: "Primary",
  memberRole: "Member",
  servedModel: "Served model",
  noModel: "None",
  sessionsInUse: "Sessions in use",
  sessionsWithCapacity: (used: string, capacity: number) => msg("{used} (capacity {capacity})", { used, capacity }),
  memory: "Memory",
  memoryValue: (used: number, total: number) => msg("{used} / {total} GB", { used, total }),
  gpu: "GPU",
  gpuValue: (name: string | null, inUse: boolean) => name
    ? inUse ? msg("{name} · in use", { name }) : msg("{name} · free", { name })
    : msg("None"),
  untestedChip: (gpu: string) => msg("{gpu} · untested chip", { gpu }),
  temperature: "Temperature",
  temperatureValue: (temp: number | null) => temp === null ? "—" : msg("{temp} °C", { temp }),
  version: "Version",
  lastBackup: "Last backup",
  backupValue: (state: "ok" | "failed" | "none", when: string | null) =>
    state === "none" ? msg("None")
      : state === "ok" ? when ? msg("ok ({when})", { when: backupTime(when) }) : msg("ok")
        : when ? msg("failed ({when})", { when: backupTime(when) }) : msg("failed"),
  bridges: "Bridges",
  bridgesOff: "Off",
  tags: "Tags",
  noTags: "No tags",
  newTag: "New tag",
  addTag: "Add tag",
  removeTag: (tag: string) => msg("Remove tag {tag}", { tag }),
  removeTagOn: (tag: string, node: string) => msg("Remove tag {tag} on {node}", { tag, node }),
  newTagFor: (node: string) => msg("New tag for {node}", { node }),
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
  showingNodes: (shown: number, total: number) => msg("Showing {shown} of {total, plural, one {# node} other {# nodes}}", { shown, total }),
  showingNodesPaged: (start: number, end: number, matching: number, total: number) =>
    matching === 0
      ? msg("Showing 0 of {total} nodes", { total })
      : start === 1 && end === matching
        ? msg("Showing {matching} of {total} nodes", { matching, total })
        : matching === total
          ? msg("Showing {start}–{end} of {total} nodes", { start, end, total })
          : msg("Showing {start}–{end} of {matching} matching nodes ({total} total)", { start, end, matching, total }),
  noMatchingNodes: "No nodes match the current search and filters.",
  clearFilters: "Clear filters",
  layoutGroup: "Layout",
  fleetCardsLabel: "Fleet cards",
  nodeColumn: "Node",
  stateColumn: "State",
  selectNode: (name: string) => msg("Select {name}", { name }),
  selectVisibleNodes: (count: number) => msg("Select {count, plural, one {# visible node} other {# visible nodes}}", { count }),
  selectedScoped: (visibleSelected: number, matching: number, isFiltered: boolean, excluded: number) => {
    if (visibleSelected === 0 && excluded === 0) return "";
    if (!isFiltered) {
      return msg("{visibleSelected} of {matching, plural, one {# fleet node} other {# fleet nodes}} selected", { visibleSelected, matching });
    }
    if (excluded > 0) {
      return msg("{visibleSelected} of {matching, plural, one {# matching node} other {# matching nodes}} selected ({excluded} outside filter excluded)", { visibleSelected, matching, excluded });
    }
    return msg("{visibleSelected} of {matching, plural, one {# matching node} other {# matching nodes}} selected", { visibleSelected, matching });
  },
  fleetAction: "Fleet action",
  runOnTag: (tag: string) => msg("Run on tag {tag}", { tag }),
  runOnSelected: (count: number) => msg("Run on {count} selected", { count }),
  runOnSelectedScoped: (count: number, isFiltered: boolean) =>
    isFiltered
      ? msg("Run on {count, plural, one {# selected matching node} other {# selected matching nodes}}", { count })
      : msg("Run on {count, plural, one {# selected node} other {# selected nodes}}", { count }),
  unavailableValue: "Unavailable",
  offlineTelemetryNotice: "Live readings are unavailable while this node is offline.",
  retryNodeCheck: "Retry check",
  chartsTitle: "Fleet history",
  historyLocal: "30-day history stays inside the fleet.",
  metricLabel: "Metric",
  periodLabel: "Period",
  noSamples: "No samples yet",
  fleetChartLabel: (metric: string, period: string) => msg("Fleet {metric} over {period}", { metric, period }),
  nodeChartLabel: (node: string, metric: string) => msg("{node} {metric} chart", { node, metric }),
  more: "More",
  tilesTitle: "Fleet metrics",
  fleetCards: "Fleet cards",
  selectColumn: "Select",
  tileOnline: (online: number, total: number) => msg("{online} of {total} online", { online, total }),
  tileServing: (serving: number, sessions: number) =>
    msg("{serving} serving · {sessions, plural, one {# session} other {# sessions}}", { serving, sessions }),
  tileJobs: (count: number) => msg("{count, plural, one {# job} other {# jobs}}", { count }),
  tileSignedIn: (user: string) => msg("Signed in: {user}", { user }),
  tileLocalAdmin: "Local admin",
  tileEndpoints: (count: number) => msg("{count, plural, one {# fleet endpoint} other {# fleet endpoints}}", { count }),
  tileWarnings: (count: number) => msg("{count, plural, one {# active warning} other {# active warnings}}", { count }),
  tileAudit: "Admin action log",
  openArea: (label: string) => msg("Open {label}", { label }),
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
    "node-down": (node: string) => msg("{node} is down.", { node }),
    "disk-full": (node: string, freeGb?: number) =>
      freeGb !== undefined ? msg("The disk on {node} is nearly full ({freeGb} GB free).", { node, freeGb })
        : msg("The disk on {node} is nearly full.", { node }),
    "memory-pressure": (node: string) => msg("{node} is short of memory.", { node }),
    "backup-failed": (node: string) => msg("The last backup on {node} failed.", { node }),
    "update-failed": (node: string) => msg("The last update on {node} failed.", { node }),
    "older-version": (node: string, version: string, newest: string) =>
      msg("{node} runs {version}; newest in the fleet is {newest}.", { node, version, newest }),
    "cert-expiring": (node: string, days: number) =>
      msg("The certificate on {node} expires in {days, plural, one {# day} other {# days}}.", { node, days }),
    "small-memory": (node: string, gb: number) =>
      msg("{node} has {gb} GB of memory, below the 36 GB the model is sized for. It starts, but expect one short conversation at a time and refused requests when other apps use memory.", { node, gb }),
    "unpaired": (node: string) => msg("Pair {node} from the primary first.", { node }),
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
});
