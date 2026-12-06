/**
 * Real-editor run only (`npm run test:e2e`): writes the generated stand-in `ragon` and its home to
 * the file `run.mjs` names, so VS Code's user settings can point `ragon.executable` at it. Skipped in
 * every other run.
 */
import { mkdtempSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "vitest";
import { writeStandIn } from "../../../../desktop/electron/e2e/stand-in";

test.skipIf(!process.env.RAGON_E2E_OUT)("writes the stand-in path for the real-editor run", () => {
  const home = mkdtempSync(path.join(os.tmpdir(), "ragon-vscode-standin-"));
  writeFileSync(process.env.RAGON_E2E_OUT!, JSON.stringify({ ragonPath: writeStandIn(home, home), home }));
});
