/// <reference types="vitest/config" />
// The Work window is bundled into ragon-app (tauri.conf.json `frontendDist`), never served from a
// network: everything it loads is in dist/, as the window's CSP requires.
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig, normalizePath, type Plugin } from "vite";

function workspaceStyles(): Plugin {
  const entry = normalizePath(fileURLToPath(new URL("./src/styles.css", import.meta.url)));
  const directory = new URL("./src/styles/", import.meta.url);
  const prefix = normalizePath(fileURLToPath(directory));
  const partName = /^p\d{2}-[a-z-]+\.css$/;

  return {
    name: "workspace-styles",
    enforce: "pre",
    load(id) {
      if (id !== entry && id !== `${entry}?raw`) return;
      // Join before parsing. A rule can span a boundary, and URL resolution stays relative to styles.css.
      const css = readdirSync(directory).filter(name => partName.test(name)).sort().map(name => {
        const part = new URL(name, directory);
        this.addWatchFile(fileURLToPath(part));
        return readFileSync(part, "utf8");
      }).join("");
      return id === entry ? css : `export default ${JSON.stringify(css)};`;
    },
    handleHotUpdate({ file, server }) {
      if (!file.startsWith(prefix) || !partName.test(file.slice(prefix.length))) return;
      return [...(server.moduleGraph.getModulesByFile(entry) ?? [])];
    },
  };
}

export default defineConfig({
  plugins: [react(), workspaceStyles(), {
    name: "signed-out-fonts",
    generateBundle() {
      // The public stylesheet also works before the signed-in UI assets are available.
      const source = new URL("./src/fonts.css", import.meta.url);
      const css = readFileSync(source, "utf8").replace(/url\("([^"]+)"\)/g, (_, relative: string) => {
        const font = new URL(relative, source);
        this.addWatchFile(fileURLToPath(font));
        return `url("data:font/woff2;base64,${readFileSync(font).toString("base64")}")`;
      });
      this.addWatchFile(fileURLToPath(source));
      this.emitFile({ type: "asset", fileName: "access-fonts.css", source: css });
    },
  }],
  base: "./",
  build: { outDir: "dist", emptyOutDir: true, target: "es2022", sourcemap: false },
  // `css`: the look's test (src/styles.test.ts) reads the stylesheet as text, which Vitest
  // otherwise empties.
  test: { environment: "node", include: ["src/**/*.test.ts", "src/**/*.test.tsx"], coverage: { provider: "v8", reporter: ["json-summary"], include: ["src/**/*.{ts,tsx}"], exclude: ["src/**/*.test.{ts,tsx}", "src/protocol/**"] }, css: { include: [/(?:styles|design|fonts|admin)\.css/] } },
});
