/// <reference types="vitest/config" />
// The Work window is bundled into ragon-app (tauri.conf.json `frontendDist`), never served from a
// network: everything it loads is in dist/, as the window's CSP requires.
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { safariCompatibility } from "./safari-compat";
import { workspaceStyles } from "./workspace-styles";

export default defineConfig({
  plugins: [react(), workspaceStyles(), safariCompatibility(), {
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
