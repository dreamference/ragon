import { fileURLToPath } from "node:url";
import { configDefaults, defineConfig } from "vitest/config";
import { retriedTests } from "../../desktop/shared/retried.testkit";

export default defineConfig({
  resolve: {
    alias: {
      "smol-toml": fileURLToPath(new URL("./node_modules/smol-toml/dist/index.js", import.meta.url)),
      vscode: fileURLToPath(new URL("./test/mocks/vscode.ts", import.meta.url)),
    },
  },
  test: {
    environment: "node",
    include: ["src/**/*.test.ts", "test/**/*.test.ts"],
    // The import allowlist test reads every source twice: 4,990 and 5,486 ms on GitHub's machines, over 5 s (#5868).
    testTimeout: 30_000,
    retry: 2,
    reporters: [...configDefaults.reporters, retriedTests],
  },
});
