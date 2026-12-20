// English source for the palette until the translation table lands; keys are ready to move in one step.
import { localized, msg } from "../../i18n";
export const palette = localized({
  search: "Search commands", close: "Close",
  title: "Command palette",
  input: "Type a command",
  list: "Commands",
  none: "No command matches.",
  count: (n: number) => msg("{n, plural, one {# command} other {# commands}}", { n }),
  area: (name: string) => msg("Go to {name}", { name }),
  action: (label: string, area: string) => msg("{label} · {area}", { label, area }),
  hint: "Up and down choose, Enter selects, Escape closes.",
  open: "Open the command palette",
  chosen: (label: string) => msg("{label} selected.", { label }),
});
