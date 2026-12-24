// src/styles.css is an empty entry; this plugin fills it from the numbered fragments in src/styles/.
// Every Vite config that builds the UI needs it: `ragon web`'s (vite.config.ts) and the desktop
// app's (../electron/vite.renderer.config.ts). Without it the window has no styles, and no error.
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { normalizePath, type Plugin } from "vite";

export function workspaceStyles(): Plugin {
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
