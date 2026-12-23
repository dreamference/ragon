// The Admin sources the Ask reference reads in tests: the raw text of every module, and the modules the shell
// mounts (AdminShell.tsx and everything it imports, transitively). Imported by tests only.

/** Every Admin module's source text by path relative to this folder; tests excluded. */
export const sources = import.meta.glob(["../**/*.ts", "../**/*.tsx", "!../**/*.test.ts", "!../**/*.test.tsx"],
  { query: "?raw", import: "default", eager: true }) as Record<string, string>;

/** The Admin modules the shell mounts: AdminShell.tsx and every module it imports, transitively. */
export function mounted(): string[] {
  const seen = new Set<string>();
  const walk = (path: string) => {
    if (seen.has(path) || !(path in sources)) return;
    seen.add(path);
    const folder = path.slice(0, path.lastIndexOf("/"));
    for (const [, spec] of sources[path].matchAll(/from "(\.{1,2}\/[^"]+)"/g)) {
      const parts = `${folder}/${spec}`.split("/");
      const resolved: string[] = [];
      for (const part of parts) {
        if (part === ".." && resolved.length && resolved[resolved.length - 1] !== "..") resolved.pop();
        else if (part === "..") resolved.push(part);
        else if (part !== ".") resolved.push(part);
      }
      const base = resolved.join("/");
      for (const candidate of [base, `${base}.ts`, `${base}.tsx`, `${base}/index.ts`]) walk(candidate);
    }
  };
  walk("../AdminShell.tsx");
  return Array.from(seen).sort();
}

/**
 * The form controls of mounted page modules that carry no Ask anchor, as `path:line <tag>`. The Ask box itself
 * (`../ask/`) is not a page, and `exempt` lists the shell's own controls (file, text inside the tag).
 */
export function unregisteredControls(files: Record<string, string>, exempt: readonly (readonly [string, string])[]): string[] {
  const missing: string[] = [];
  for (const [path, text] of Object.entries(files)) {
    if (!path.endsWith(".tsx") || path.startsWith("../ask/")) continue;
    for (const match of text.matchAll(/<(input|select|textarea)\b([^>]*?)(\/?>)/gs)) {
      const tag = match[2];
      const shell = exempt.some(([file, inside]) => path === file && tag.includes(inside));
      if (!shell && !/askAnchor\(|\{\.\.\.anchor\}|data-ask-part=/.test(tag)) {
        missing.push(`${path}:${text.slice(0, match.index).split("\n").length} <${match[1]}>`);
      }
    }
  }
  return missing;
}

/** The source text of the mounted modules only: a page the shell never mounts registers nothing. */
export const mountedSources = (): Record<string, string> =>
  Object.fromEntries(mounted().map(path => [path, sources[path]]));
