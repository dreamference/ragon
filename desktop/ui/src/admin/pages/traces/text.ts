import { formatAdminNumber, localized, msg } from "../../../i18n";
import type { ChartName } from "./traces";

const digits = (value: number, maximumFractionDigits: number) => formatAdminNumber(value, { maximumFractionDigits });

export const tracesText = localized({
  heading: "Traces",
  scope: "Traces kept on the primary. They hold names, times and counts, never message text.",
  days: "Show the last", daysOf: (days: number) => msg("{days, plural, one {# day} other {# days}}", { days }),
  load: "Refresh", loading: "Loading…", failed: "The traces could not be loaded.",
  gone: "This trace is no longer stored, or telemetry was switched off.",
  none: "No traces in this period.",
  listed: (shown: number, total: number) => msg("Showing {shown} of {total, plural, one {# trace} other {# traces}}, newest first.", { shown, total }),
  started: "Started", what: "Operation", duration: "Duration", result: "Result", errors: "Errors", retries: "Retries",
  firstWord: "First word", spans: "Steps", open: "Open", back: "Back to the list",
  noRoot: "First step missing",
  notRecorded: "not recorded",
  traceTitle: (when: string) => msg("Trace from {when}", { when }),
  traceId: "Trace ID", queueWait: "Queue wait", engineFirstToken: "First token from the model server",
  service: "Service", offset: "Starts at", attempt: "Attempt", errorKind: "Kind of error",
  missing: "Missing step", missingWhy: "It was not recorded, was sampled away, or is still running.",
  cut: (shown: number, total: number) => msg("Showing the first {shown} of {total, plural, one {# step} other {# steps}}.", { shown, total }),
  measures: "Measurements", measure: "Measurement", latest: "Latest", course: "Over the period", noSamples: "No samples",
  noNode: "The node monitor did not answer, so its measurements are missing.",
  errorTable: "Errors by service", count: "Count", noErrors: "No errors in this period.",
  store: "Trace storage",
  written: (count: number) => msg("{count, plural, one {# record} other {# records}} written.", { count }),
  dropped: "Not kept, by reason", nothingDropped: "Nothing was left out.", reason: "Reason",
  charts: {
    "ragon.client.first_word": "Time to the first word", "ragon.engine.first_token": "Time to the first token from the model server",
    "ragon.queue.wait": "Queue wait", "ragon.engine.queue_depth": "Requests waiting", "ragon.engine.output_speed": "Output speed",
    "ragon.engine.sessions": "Running sessions", "ragon.node.memory_free": "Free memory", "ragon.node.memory_pressure": "Memory pressure",
    "ragon.node.memory_used": "Used memory", "ragon.node.disk_used": "Used disk space", "ragon.node.temperature": "Temperature",
    "ragon.node.power": "Power", "ragon.operation.errors": "Errors",
  } satisfies Record<ChartName, string>,
});

/** Nanoseconds as milliseconds under a second, else as seconds. */
export function durationText(ns: number): string {
  return ns < 1e9 ? msg("{value} ms", { value: digits(ns / 1e6, ns < 1e7 ? 1 : 0) }) : msg("{value} s", { value: digits(ns / 1e9, 2) });
}

/** A reading in the unit of its instrument. */
export function readingText(value: number, unit: string): string {
  switch (unit) {
    case "s": return durationText(value * 1e9);
    case "By": return msg("{value} GiB", { value: digits(value / 2 ** 30, 1) });
    case "%": return msg("{value} %", { value: digits(value, 1) });
    case "Cel": return msg("{value} °C", { value: digits(value, 0) });
    case "W": return msg("{value} W", { value: digits(value, 0) });
    case "{token}/s": return msg("{value} tokens/s", { value: digits(value, 1) });
    default: return digits(value, 1);
  }
}
