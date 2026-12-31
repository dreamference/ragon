// English source for the Usage page; the keys move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const usageText = localized({
  title: "Usage", heading: "Fleet usage",
  scope: "Fleet totals from the primary. Dates are in UTC.",
  period: (from: string, to: string, by: string) => msg("{from} through {to} (UTC) · {by}", { from, to, by }),
  from: "From", to: "To", by: "Group by", apply: "Show usage", export: "Export CSV",
  by_user: "User", by_group: "Group", by_day: "Day",
  countsOnly: "Counts only. No message text is stored or shown. Web sessions are shown as the highest count observed each day.",
  since: (time: string) => msg("Requests through the FrontDoor are counted since {time} UTC.", { time }),
  none: "No usage in this period.", badPeriod: "Pick a start date that is not after the end date.",
  failed: "The usage report could not be loaded.",
  devices: "Signed-in devices", sessions: "Web sessions", tokens: "Tokens", keys: "API keys",
  key: "Name", total: "Total", ungrouped: "Ungrouped",
});
