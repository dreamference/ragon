// Draws the Admin viewer's overview from the document runs/184.d/check.py recorded and saves a
// picture of it. The component, its parser and its styles are the product's; the node's web server is
// not in the run. Needs `npm ci` in desktop/ui and playwright from desktop/electron.
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { join, resolve } from "node:path";

const out = resolve(process.argv[2]);
const ui = fileURLToPath(new URL("../../desktop/ui/", import.meta.url));
const here = join(ui, ".run184");
const require = createRequire(join(ui, "package.json"));
const { createServer } = await import(require.resolve("vite"));
const { chromium } = createRequire(join(ui, "../electron/package.json"))("playwright");
const { charts } = JSON.parse(await readFile(join(out, "series.json"), "utf8"));
const overview = { traces: [], total: 0, charts: {}, nodeCharts: charts, errors: [], written: 0, dropped: {} };

await mkdir(here, { recursive: true });
await writeFile(join(here, "index.html"), '<!doctype html><meta charset="utf-8"><div id="root"></div><script type="module" src="./main.tsx"></script>');
await writeFile(join(here, "main.tsx"), `
import "../../../ragon-rs/web/static/design.css";
import "../src/styles.css";
import "../src/admin/admin.css";
import { createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { TraceOverview } from "../src/admin/pages/traces/TracesPage";
import { parseOverview } from "../src/admin/pages/traces/traces";
createRoot(document.getElementById("root")!).render(h("main", { style: { padding: 24, maxWidth: 760 } },
  h(TraceOverview, { overview: parseOverview(${JSON.stringify(overview)}), open: () => {} })));
`);
let server, browser;
try {
  server = await createServer({ root: ui, configFile: join(ui, "vite.config.ts"), server: { port: 0, hmr: false }, logLevel: "error" });
  await server.listen();
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
  const page = await browser.newPage({ viewport: { width: 1100, height: 900 }, bypassCSP: true });
  const problems = [];
  page.on("pageerror", error => problems.push(error.message));
  await page.goto(new URL(".run184/index.html", server.resolvedUrls.local[0]).href);
  await page.locator("th[scope=row]").first().waitFor({ timeout: 60000 });
  if (problems.length) throw new Error(problems.join("; "));
  await page.screenshot({ path: join(out, "viewer.png"), fullPage: true });
  console.log(`viewer: ${join(out, "viewer.png")}`);
} finally {
  await browser?.close();
  await server?.close();
  await rm(here, { recursive: true, force: true });
}
