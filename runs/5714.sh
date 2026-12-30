#!/bin/bash
# Builds the same bundle the signed-in web server embeds and checks its Safari 15.4 syntax.
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=node,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5714 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The production build typechecks test files too, including these shared fixtures.
copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors \
    contracts conformance/admin-api dreamference/admin/admin_actions.json website/src/languages.json || exit 1
cd "$fixture/source/desktop/ui"
export HOME="$fixture" npm_config_cache="$fixture/npm-cache"
npm ci --no-audit --no-fund >"$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
npm test -- src/imports.test.ts src/safari-compat.test.ts | tee "$RUN_EVIDENCE/short-paths.log"
npm run build 2>&1 | tee "$RUN_EVIDENCE/build.log"
grep -Fq 'Safari 15.4 syntax check passed for all JavaScript bundles' "$RUN_EVIDENCE/build.log"
# The syntax check does not see library calls: no newer function may be left, and PDF.js and its worker carry
# their own Promise.withResolvers.
if grep -rqE 'URL\.canParse\(|Object\.groupBy\(' dist/assets; then echo 'a function newer than Safari 15.4 is called'; exit 1; fi
for name in 'pdf-*.js' 'pdf.worker.min-*js'; do
    find dist/assets -name "$name" -size +100k -exec grep -lF 'withResolvers:function' {} + | grep -q . || exit 1
done
# Monterey checks module-worker imports against child-src. The PDF worker must load alone.
node --input-type=module <<'JS'
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { parseAst } from "vite";
const assets = "dist/assets";
const workers = readdirSync(assets).filter(name => /^pdf\.worker\.min-.*\.js$/.test(name));
assert.equal(workers.length, 1, "expected one production PDF worker");
const module = parseAst(readFileSync(assets + "/" + workers[0], "utf8"));
assert.deepEqual(module.body.filter(node => node.type === "ImportDeclaration").map(node => node.source.value), [],
  "the production PDF worker must not request helper modules on Safari 15.4");
JS
npm test -- src/safari-apis.test.ts | tee "$RUN_EVIDENCE/safari-apis.log"
finish_run
