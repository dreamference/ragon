/// <reference types="vitest/config" />
// The Work window is bundled into ragon-app (tauri.conf.json `frontendDist`), never served from a
// network: everything it loads is in dist/, as the window's CSP requires.
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { build, defineConfig, type Plugin } from "vite";
import { safariCompatibility, safariTarget } from "./safari-compat";
import { workspaceStyles } from "./workspace-styles";

// PDF.js also dynamically imports this module when it falls back to running without a Worker.
function pdfWorker(): Plugin {
  const request = "pdfjs-dist/legacy/build/pdf.worker.min.mjs?url";
  const workerUrl = "\0pdf-worker-url";
  let workerId: string;
  return {
    name: "pdf-worker-module-url",
    apply: "build",
    enforce: "pre",
    async resolveId(source, importer) {
      if (source !== request) return;
      const worker = await this.resolve(request.slice(0, -4), importer, { skipSelf: true });
      if (!worker) this.error("Cannot resolve the PDF.js worker");
      workerId = worker.id;
      return workerUrl;
    },
    async load(id) {
      if (id !== workerUrl) return;
      // Safari 15.4 applies child-src to imports made by a module worker. Bundle the
      // worker separately so its lowering helpers stay inside it. Library mode keeps
      // WorkerMessageHandler exported for PDF.js's main-thread fallback.
      this.addWatchFile(workerId);
      const result = await build({
        configFile: false,
        publicDir: false,
        build: {
          lib: { entry: workerId, formats: ["es"] },
          target: safariTarget,
          minify: "oxc",
          write: false,
          rolldownOptions: { output: { codeSplitting: false } },
        },
      });
      const output = Array.isArray(result) ? result[0] : result;
      if (!("output" in output)) this.error("Expected the bundled PDF.js worker");
      const chunk = output.output[0];
      const worker = this.emitFile({ type: "asset", name: "pdf.worker.min.js", source: chunk.code });
      return `export default import.meta.ROLLUP_FILE_URL_${worker}`;
    },
  };
}

const safariApis = fileURLToPath(new URL("./src/safari-apis.ts", import.meta.url));

// Mermaid emits these constructors in its shared styling code and its C4 renderer.
function mermaidSheets(): Plugin {
  return {
    name: "mermaid-stylesheet-factory",
    apply: "build",
    transform(code, id) {
      if (!id.includes("/node_modules/mermaid/dist/") || !code.includes("new CSSStyleSheet()")) return;
      return `import { mermaidStyleSheet } from ${JSON.stringify(safariApis)};\n`
        + code.replaceAll("new CSSStyleSheet()", "mermaidStyleSheet()");
    },
  };
}

export default defineConfig({
  plugins: [react(), workspaceStyles(), pdfWorker(), mermaidSheets(), safariCompatibility(), {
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
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: safariTarget,
    sourcemap: false,
    rolldownOptions: {
      transform: {
        inject: {
          "URL.canParse": [safariApis, "canParseUrl"],
          "Object.groupBy": [safariApis, "groupBy"],
        },
      },
    },
  },
  // `css`: the look's test (src/styles.test.ts) reads the stylesheet as text, which Vitest
  // otherwise empties.
  test: { environment: "node", include: ["src/**/*.test.ts", "src/**/*.test.tsx"], coverage: { provider: "v8", reporter: ["json-summary"], include: ["src/**/*.{ts,tsx}"], exclude: ["src/**/*.test.{ts,tsx}", "src/protocol/**"] }, css: { include: [/(?:styles|design|fonts|admin)\.css/] } },
});
