import { defineConfig } from "vitest/config";

// On Windows a stand-in `ragon` starts through cmd.exe and a fresh Node, and the first start of a
// newly written script can wait seconds on the virus scanner: a Windows QA run timed out one
// spawning test at vitest's 5 s while the same tree passed three times in under 1 s. The limit
// there is above `night.ts`'s 30 s `execFile` timeout, so a child that really hangs reports itself.
// A Mac has the same limit: cases that start Git and stand-in programs one after another passed 5 s
// there while other suites ran beside them (#1668).
// The Automations bridge's real `ragon web` starts on an empty home, where nobody is signed in: those
// tests are about the scheduler, so the node they start has accounts off, by the node's own switch.
// app-session.real.test.ts starts it with accounts on, as a node is by default.
const ACCOUNTS_OFF_FILE = "src/automations.real.test.ts";

export default defineConfig({
  test: {
    environment: "node",
    projects: [
      { extends: true, test: { name: "app", include: ["src/**/*.test.ts"], exclude: [ACCOUNTS_OFF_FILE] } },
      { extends: true, test: { name: "accounts-off", include: [ACCOUNTS_OFF_FILE], env: { DREAMFERENCE_ACCOUNTS_ENABLED: "0" } } },
    ],
    coverage: { provider: "v8", reporter: ["json-summary"], include: ["src/**/*.ts"], exclude: ["src/**/*.test.ts"] },
    testTimeout: process.platform === "linux" ? 5_000 : 45_000,
  },
});
