// English source for the palette until the translation table lands; keys are ready to move in one step.
export const palette = {
  search: "Search commands", close: "Close",
  title: "Command palette",
  input: "Type a command",
  list: "Commands",
  none: "No command matches.",
  count: (n: number) => (n === 1 ? "1 command" : `${n} commands`),
  area: (name: string) => `Go to ${name}`,
  action: (label: string, area: string) => `${label} · ${area}`,
  hint: "Up and down choose, Enter selects, Escape closes.",
  open: "Open the command palette",
  chosen: (label: string) => `${label} selected.`,
};
