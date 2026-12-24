// The panel's bundle (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3): desktop/ui for the host "ide", built
// into media/ as main.js, main.css and fonts/. `node scripts/panel.mjs` builds it (part of `npm run build`);
// `node scripts/panel.mjs --check` only checks the files that are there (scripts/package.sh, before packing).
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

/** What a real panel has and the old one-line placeholder, or a half-written build, does not. */
const LEAST_SCRIPT = 200_000;
const LEAST_STYLE = 20_000;

/**
 * What is wrong with a panel, one line each; empty when it is whole.
 *
 * @param {(name: string) => string | undefined} read The text of a file under media/, or undefined.
 * @returns {string[]}
 */
export function panelProblems(read) {
  const problems = [];
  const script = read("main.js");
  const style = read("main.css");
  if (script === undefined) problems.push("media/main.js is missing");
  else if (script.length < LEAST_SCRIPT) problems.push(`media/main.js is not the panel (${script.length} characters)`);
  else if (!/getElementById\([`"']root[`"']\)/.test(script)) problems.push("media/main.js does not fill the page's #root");
  if (style === undefined) problems.push("media/main.css is missing");
  else if (style.length < LEAST_STYLE) problems.push(`media/main.css is not the panel's (${style.length} characters)`);
  else {
    for (const [, file] of style.matchAll(/url\(["']?([^"')]+)["']?\)/g)) {
      if (!/^(?:\.\/)?fonts\/[\w-]+\.woff2$/.test(file)) problems.push(`media/main.css names ${file.slice(0, 80)}, which the page may not load`);
      else if (read(file.replace(/^\.\//, "")) === undefined) problems.push(`media/${file.replace(/^\.\//, "")} is missing`);
    }
  }
  return problems;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const root = join(dirname(fileURLToPath(import.meta.url)), "..");
  const media = join(root, "media");
  const ui = join(root, "..", "..", "desktop", "ui");
  const fail = (words) => {
    console.error(`❌ the panel: ${words}`);
    process.exit(1);
  };
  if (!process.argv.includes("--check")) {
    // A panel left by an earlier build never stands in for one that fails now.
    for (const name of ["main.js", "main.css", "fonts"]) rmSync(join(media, name), { recursive: true, force: true });
    const vite = join(ui, "node_modules", "vite", "bin", "vite.js");
    if (!existsSync(vite)) fail("its build tools are not installed: run `npm ci --ignore-scripts` in desktop/ui first");
    const built = spawnSync(process.execPath, [vite, "build", "--config", "vite.ide.config.ts"], { cwd: ui, stdio: "inherit" });
    if (built.status !== 0) fail("desktop/ui did not build");
  }
  const problems = panelProblems((name) => (existsSync(join(media, name)) ? readFileSync(join(media, name), "latin1") : undefined));
  if (problems.length) fail(problems.join("; "));
  console.log(`✓ the panel: media/main.js, media/main.css and ${readdirSync(join(media, "fonts")).length} fonts`);
}
