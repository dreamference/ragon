// The panel of the VS Code extension: this app for the host "ide", built into ide/vscode/media by that
// extension's `npm run build` (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3). The webview's page has two plain
// tags and a policy without `connect-src` or inline code, so the output is one classic script, one
// stylesheet and the font files, with fixed names and nothing embedded as a data: address.
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";
import { workspaceStyles } from "./workspace-styles";
import { REMOVED_ADDRESSES, takeOut } from "./src/ide/addresses";

const absent = fileURLToPath(new URL("./src/ide/absent.tsx", import.meta.url));

/** What the panel does not carry: see src/ide/absent.tsx. */
const ABSENT =
  /^(?:mermaid|pdfjs-dist(?:\/.*)?|\.\/(?:TerminalView|SettingsDialog|ExtensionsView|ScheduledView|WelcomeDialog|PetView|QuickView|docslink)|\.\/admin\/(?:AdminShell|transport|production|ask\/connect))$/;

function editorPanel(): Plugin {
  return {
    name: "editor-panel",
    enforce: "pre",
    resolveId(source) {
      if (ABSENT.test(source)) return absent;
      // The panel's own words are English, as the desktop app's are by default: no other table is carried.
      return /\/i18n\/(?!en\.)[a-z]+\.json$/.test(source) ? "\0no-table" : null;
    },
    load: (id) => (id === "\0no-table" ? "export default {};" : null),
    generateBundle(_options, bundle) {
      for (const file of Object.values(bundle)) {
        if (file.type !== "chunk") continue;
        for (const address of REMOVED_ADDRESSES) {
          const before = file.code.length;
          file.code = takeOut(file.code, address);
          if (file.code.length === before) this.error(`the panel no longer has ${address}: take it off REMOVED_ADDRESSES`);
          this.info(`took out ${address}`);
        }
      }
    },
  };
}

export default defineConfig({
  plugins: [editorPanel(), react(), workspaceStyles()],
  base: "./",
  build: {
    outDir: "../../ide/vscode/media",
    // media/ also holds the extension's own preload.js and icon; scripts/panel.mjs clears the rest.
    emptyOutDir: false,
    target: "es2022",
    assetsInlineLimit: 0,
    cssCodeSplit: false,
    modulePreload: false,
    rolldownOptions: {
      input: "src/main.tsx",
      transform: { define: { "import.meta": "{}" }, inject: { fetch: [absent, "fetch"] } },
      output: {
        format: "iife",
        codeSplitting: false,
        entryFileNames: "main.js",
        assetFileNames: (asset) => (asset.names[0]?.endsWith(".css") ? "main.css" : "fonts/[name][extname]"),
      },
    },
  },
});
