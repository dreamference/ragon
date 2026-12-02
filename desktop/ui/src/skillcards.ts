// Words for the Customize page's cards (app-ui wave 3, cards of area Pages): a skill or plugin is shown by a
// friendly title-cased name and a one-line description, as the Codex app does, not by its identifier.

/** "pdf-search" or "jupyter_notebook" as "Pdf Search" / "Jupyter Notebook". */
export function friendlyName(id: string): string {
  const words = id.replace(/^\$/, "").split(/[-_\s]+/).filter(Boolean);
  return words.map((word) => word.charAt(0).toUpperCase() + word.slice(1)).join(" ") || id;
}

/** The description cut to its first line and, past `max` characters, at a word with an ellipsis. */
export function oneLine(text: string, max = 110): string {
  const flat = (text.split("\n").find((line) => line.trim()) ?? "").trim().replace(/\s+/g, " ");
  if (flat.length <= max) return flat;
  const cut = flat.slice(0, max);
  const at = cut.lastIndexOf(" ");
  return `${(at > max / 2 ? cut.slice(0, at) : cut).replace(/[ ,.;:]+$/, "")}…`;
}

/** The letter drawn in a plugin's badge: the first letter or digit of its name. */
export function badgeLetter(name: string): string {
  return (name.match(/[\p{L}\p{N}]/u)?.[0] ?? "•").toUpperCase();
}

/** Skills split as the page's two sections: the user's and the project's, and the system's. */
export function splitSkills<T extends { scope: string }>(skills: readonly T[]): { installed: T[]; system: T[] } {
  return { installed: skills.filter((skill) => skill.scope !== "system"), system: skills.filter((skill) => skill.scope === "system") };
}
