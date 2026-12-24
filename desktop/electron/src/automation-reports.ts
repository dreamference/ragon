// Notifications of automation runs while the app is open (`[features] scheduled_view`,
// specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.7). `ragon web` decides which runs are worth one, by each
// automation's own setting, and gives none at `/airgapped on`; this asks it for those since the last look.

export interface AutomationReport {
  run_id: string;
  title: string;
  body: string;
}

/** Shown at most in one look: after a long stop of `ragon web` the older ones are in Scheduled. */
const MOST = 5;

export class AutomationReports {
  private after: number;

  constructor(private readonly deps: {
    enabled: () => boolean;
    read: (path: string) => Promise<unknown>;
    show: (report: AutomationReport) => void;
    now?: () => number;
  }) {
    // What ended before the app opened is in Scheduled, not a notification.
    this.after = this.now();
  }

  private now(): number {
    return (this.deps.now ?? Date.now)();
  }

  async look(): Promise<void> {
    if (!this.deps.enabled()) {
      this.after = this.now();
      return;
    }
    let answer: { reports?: unknown; latest?: unknown; airgapped?: unknown };
    const asked = this.now();
    try {
      answer = ((await this.deps.read(`/api/automations/reports?after=${this.after}&desktop=1`)) ?? {}) as typeof answer;
    } catch {
      return;
    }
    // Nothing that ended while airgapped was on is told later.
    if (answer.airgapped === true) {
      this.after = asked;
      return;
    }
    if (typeof answer.latest === "number" && answer.latest > this.after) this.after = answer.latest;
    const words = (value: unknown): string => (typeof value === "string" ? value.trim() : "");
    const reports = (Array.isArray(answer.reports) ? answer.reports : []) as Record<string, unknown>[];
    for (const entry of reports.slice(-MOST)) {
      const run = words(entry.run_id);
      if (!/^[A-Za-z0-9_-]{1,128}$/.test(run)) continue;
      const project = words(entry.project);
      this.deps.show({
        run_id: run,
        title: `${words(entry.name) || words(entry.automation_id) || "Automation"}${project ? ` (${project})` : ""}`,
        body: words(entry.summary) || "A run ended with something to look at.",
      });
    }
  }
}
