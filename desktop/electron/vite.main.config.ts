// The main process: `src/early-bootstrap.ts` and what it imports, bundled to `.vite/build/`.
import { defineConfig } from "vite";

export default defineConfig({
  build: {
    sourcemap: false,
    rollupOptions: {
      // Electron and Node's modules stay external. Forge names Node's from `builtinModules`, which on
      // Node 22 leaves out the ones that exist only under `node:` (node:sqlite, the message board's):
      // unnamed, Vite bundles an empty stub for them ("DatabaseSync is not a constructor").
      external: ["electron", /^node:/],
    },
  },
});
