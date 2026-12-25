import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { createServer } from "vite";
import { expect, test } from "vitest";

const electron = path.join(import.meta.dirname, "..");
const styles = path.join(electron, "..", "ui", "src", "styles");

test("the app's own Vite config puts every workspace style fragment in the window's stylesheet", async () => {
  const server = await createServer({
    configFile: path.join(electron, "vite.renderer.config.ts"), logLevel: "error", appType: "custom",
    server: { middlewareMode: true, ws: false, watch: null }, optimizeDeps: { noDiscovery: true },
  });
  try {
    const css = (await server.transformRequest("/src/styles.css?raw"))?.code ?? "";
    const fragments = readdirSync(styles).filter((name) => name.endsWith(".css"));
    expect(fragments.length).toBeGreaterThan(0);
    const missing = fragments.filter((name) => !css.includes(JSON.stringify(readFileSync(path.join(styles, name), "utf8")).slice(1, -1)));
    expect(missing).toEqual([]);
    // What the window imports, not only the text the tests read.
    expect((await server.transformRequest("/src/styles.css"))?.code).toContain(".composer-actions");
  } finally {
    await server.close();
  }
}, 30_000);
