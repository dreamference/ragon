#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,windows scope=shared kit=none tools=npm,node
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5159 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop/electron
cd "$fixture/source/desktop/electron"
unset ELECTRON_SKIP_BINARY_DOWNLOAD ELECTRON_OVERRIDE_DIST_PATH
npm ci --ignore-scripts --no-audit --no-fund > "$RUN_EVIDENCE/npm.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/npm.log"; exit 1; }

npm run setup:electron >> "$RUN_EVIDENCE/npm.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/npm.log"; exit 1; }

# Check the installed files directly. Importing Electron here would trigger its lazy installer.
node <<'JS'
const fs = require("node:fs");
const path = require("node:path");

const electron = path.dirname(require.resolve("electron/package.json"));
const marker = path.join(electron, "path.txt");
if (!fs.existsSync(marker)) {
  console.error("the verified setup left Electron's runtime uninstalled");
  process.exit(1);
}
const executable = fs.readFileSync(marker, "utf8").trim();
fs.accessSync(path.join(electron, "dist", executable), fs.constants.X_OK);
JS

finish_run
