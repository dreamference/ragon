// English source for the Energy page; the keys move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const energyText = localized({
  title: "Energy",
  period: "Period", day: "Last day", week: "Last 7 days", month: "Last 30 days", refresh: "Refresh readings",
  watts: "Watts", temperature: "Temperature (°C)", time: "Time", perDay: "Energy per day (Wh)", day_col: "Day",
  nowWatts: "Current watts", nowTemperature: "Current temperature (°C)", sampledAt: "Sampled at (UTC)",
  unavailable: "Unavailable",
  telemetryUnavailable: "Power and temperature readings are unavailable on this node.",
  nodeUnreachable: "This node could not be reached, so power and temperature readings are unavailable.",
  nodeUnpaired: "Pair this node from the primary first to read power and temperature telemetry.",
  telemetryUnsupported: "Power and temperature readings are not supported on this node.",
  none: "No readings in this period.", failed: "The energy view could not be loaded.",
  readingsToolbar: "Energy readings controls",
  filterReadings: "Filter readings",
  filterPlaceholder: "Time, watts or temperature",
  clearFilters: "Clear filters",
  noMatchingReadings: "No readings match this filter.",
  showingReadings: (start: number, end: number, matching: number, total: number) =>
    matching === 0
      ? msg("0 of {total} readings", { total })
      : start === 1 && end === matching && matching === total
        ? msg("Showing {total, plural, one {# reading} other {# readings}}", { total })
        : start === 1 && end === matching
          ? msg("Showing {matching} of {total} readings", { matching, total })
          : msg("Showing {start}–{end} of {matching} readings", { start, end, matching }),
  dailyToolbar: "Daily energy estimate controls",
  filterDaily: "Filter days",
  filterDailyPlaceholder: "Date or Wh",
  noMatchingDays: "No daily estimates match this filter.",
  showingDays: (start: number, end: number, matching: number, total: number) =>
    matching === 0
      ? msg("0 of {total} days", { total })
      : start === 1 && end === matching && matching === total
        ? msg("Showing {total, plural, one {# day} other {# days}}", { total })
        : start === 1 && end === matching
          ? msg("Showing {matching} of {total} days", { matching, total })
          : msg("Showing {start}–{end} of {matching} days", { start, end, matching }),
  estimate: "Energy per day is an estimate from the sampled watts.",
  quietTitle: "Background quiet hours",
  quietNote: "Indexing, Night Shift and benchmarks do not start inside these hours. They are not the phone quiet hours of the alerts.",
  quietUtc: "Quiet hours (UTC)", off: "Quiet hours are off.", clear: "Clear quiet hours",
  quietNow: (from: string, to: string) => msg("Current quiet hours: {from} to {to} UTC.", { from, to }),
  history: "Readings",
  quietFrom: "From (HH:MM)", quietTo: "To (HH:MM)", save: "Save quiet hours",
  badTime: "Enter both times as HH:MM, and not the same time twice.",
  saveFailed: "The background quiet hours could not be saved.",
});
