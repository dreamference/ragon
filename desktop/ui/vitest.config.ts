// How `npm test` runs here: the app's own configuration (vite.config.ts, with its `test` block) and what only a test
// run needs. It is a file of its own so that a build of the app loads neither Vitest nor the tests' helper.
import { configDefaults, defineConfig, mergeConfig } from "vitest/config";
import { retriedTests } from "../shared/retried.testkit";
import app from "./vite.config";

export default mergeConfig(app, defineConfig({
  test: {
    // Cases that draw the whole window took 2.9 to 3.0 s on GitHub's Mac and Windows machines and one that also runs
    // Git 5,266 ms, against Vitest's 5 s (#6978).
    testTimeout: 30_000,
    retry: 2,
    reporters: [...configDefaults.reporters, retriedTests],
  },
}));
