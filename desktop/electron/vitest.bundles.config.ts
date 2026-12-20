import { defineConfig } from "vitest/config";

// `npm run test:bundles`, after `npm run package`: the credential scan of the built bundles
// (src/credentials.test.ts). It sets RAGON_TEST_BUNDLES so the scan runs, and a bundle that is not
// there fails it: `npm test` leaves the scan out instead of skipping it.
export default defineConfig({
  test: { environment: "node", include: ["src/credentials.test.ts"], env: { RAGON_TEST_BUNDLES: "1" } },
});
