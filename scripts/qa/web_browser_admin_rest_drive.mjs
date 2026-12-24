#!/usr/bin/env node
// Browser end-to-end driver for Admin REST route generation and request dispatch
// (ragon-rs/web/tests/browser_e2e.rs, fake-tests audit row 65 / tracker #14):
// compiles desktop/ui/src/admin/generated/routes.ts + desktop/ui/src/admin/restRequest.ts
// live from source, loads the production builder into a real Chromium tab signed into a
// real `ragon web` + real accounts service + real `ragon-admin` runtime, and dispatches
// generated requests over fetch (reads, inline and async actions + operation status,
// path parameters, bodyless DELETEs, and refusals).
//
// Also supports `--inspect-routes <repo-root>` for tests/test_admin_ts_routes.py so the
// fast Python route check exercises the real restRequest.ts builder too.
import { readFileSync } from "node:fs";
import * as moduleNs from "node:module";
import { resolve } from "node:path";
import { createInterface } from "node:readline";

const { createRequire } = moduleNs;

function stripTs(source, filename, modulesDir) {
  if (typeof moduleNs.stripTypeScriptTypes === "function") {
    return moduleNs.stripTypeScriptTypes(source, { mode: "strip" });
  }
  if (modulesDir) {
    const req = createRequire(resolve(modulesDir, "package.json"));
    const ts = req("typescript");
    return ts.transpileModule(source, {
      fileName: filename,
      compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
    }).outputText;
  }
  throw new Error("Node lacks stripTypeScriptTypes and no TypeScript module directory was given");
}

function bundleAdminRest(repoRoot, modulesDir) {
  const routesPath = resolve(repoRoot, "desktop/ui/src/admin/generated/routes.ts");
  const restPath = resolve(repoRoot, "desktop/ui/src/admin/restRequest.ts");
  const routesJs = stripTs(readFileSync(routesPath, "utf8"), routesPath, modulesDir).replace(
    /^\s*export\s+(?=(?:const|function)\s+)/gm,
    "",
  );
  const restJs = stripTs(readFileSync(restPath, "utf8"), restPath, modulesDir)
    .replace(/^\s*import\s*\{[^}]*\}\s*from\s*["']\.\/generated\/routes["'];?\s*$/gm, "")
    .replace(/^\s*export\s+(?=(?:const|function)\s+)/gm, "");
  return `(() => {\n"use strict";\n${routesJs}\n${restJs}\nreturn { ADMIN_ROUTES, PREFIX, restRequest, buildRequest };\n})()`;
}

if (process.argv[2] === "--inspect-routes") {
  const repoRoot = resolve(process.argv[3] || ".");
  const modulesDir = process.argv[4] ? resolve(process.argv[4]) : "";
  const api = new Function(`return ${bundleAdminRest(repoRoot, modulesDir)};`)();
  const sampleNode = "11111111-1111-4111-8111-111111111111";
  const sampleNonce = "00000000-0000-4000-8000-000000000001";
  const out = {};
  for (const [operation, route] of Object.entries(api.ADMIN_ROUTES)) {
    const params = {};
    let needsNode = false;
    for (const match of route.path.matchAll(/\{(\w+)\}/g)) {
      if (match[1] === "nodeId") needsNode = true;
      else params[match[1]] = match[1] === "list" ? "node.list" : "item-1";
    }
    const call = { operation };
    if (needsNode) call.node = sampleNode;
    if (Object.keys(params).length > 0) call.params = params;
    if (route.confirmHeader) call.confirmTarget = "target-1";
    if (route.method !== "GET" && route.method !== "DELETE") {
      call.nonce = sampleNonce;
      call.inputs = {};
    }
    out[operation] = api.restRequest(call);
  }
  const querySample = api.restRequest({
    operation: "node.status",
    node: sampleNode,
    inputs: { name: ["box-a", "box-b"] },
  });
  process.stdout.write(JSON.stringify({ prefix: api.PREFIX, built: out, querySample }) + "\n");
  process.exit(0);
}

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const next = async () => JSON.parse((await lines.next()).value);
const emit = o => process.stdout.write(JSON.stringify(o) + "\n");
const check = (name, ok, detail = "") =>
  emit({ check: name, ok: Boolean(ok), detail: String(detail).slice(0, 300) });
const probe = async name => {
  emit({ probe: name });
  return (await next()).value;
};

const cfg = await next();
const bundleCode = bundleAdminRest(cfg.root, cfg.modules);
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE || undefined });

try {
  const context = await browser.newContext({ baseURL: cfg.url });
  const page = await context.newPage();
  page.setDefaultTimeout(30_000);

  await page.goto("/signin");
  await page.waitForSelector("#signin:not([hidden])");
  await page.fill("#username", cfg.ann.name);
  await page.fill("#password", cfg.ann.password);
  await page.click("#do-signin");
  await page.waitForSelector("#done:not([hidden])");

  await page.evaluate(`window.__ragonAdminRest = ${bundleCode};`);

  const getToken = () =>
    page.evaluate(() => {
      const raw = localStorage.getItem("ragon.session");
      return raw ? JSON.parse(raw).access_token : null;
    });

  const dispatch = call =>
    page.evaluate(async c => {
      const raw = localStorage.getItem("ragon.session");
      const token = raw ? JSON.parse(raw).access_token : null;
      const built = window.__ragonAdminRest.restRequest(c);
      const headers = { ...built.headers, Accept: "application/json" };
      if (token) headers.Authorization = `Bearer ${token}`;
      const init = {
        method: built.method,
        headers,
        credentials: "same-origin",
        cache: "no-store",
        redirect: "error",
      };
      if (built.body !== undefined) init.body = built.body;
      const reply = await fetch(built.url, init);
      const ct = reply.headers.get("content-type") || "";
      const body = ct.includes("application/json")
        ? await reply.json().catch(() => null)
        : await reply.text().catch(() => null);
      return {
        built: {
          method: built.method,
          url: built.url,
          headers: built.headers,
          hasBody: Object.prototype.hasOwnProperty.call(built, "body") && built.body !== undefined,
        },
        status: reply.status,
        body,
      };
    }, call);

  // 1. Read: discover nodes and read experimental switches on the compiled server.
  const nodesRes = await dispatch({ operation: "nodes" });
  const primary = Array.isArray(nodesRes.body?.items)
    ? nodesRes.body.items.find(n => n.id === cfg.node_id)
    : null;
  check(
    "65 read nodes dispatches production restRequest URL to the compiled server",
    nodesRes.status === 200 &&
      nodesRes.built.url === "/api/admin/v1/nodes" &&
      primary?.role === "primary",
    `${nodesRes.status} ${nodesRes.built.url}`,
  );

  const labsBefore = await dispatch({ operation: "labs.list", node: cfg.node_id, inputs: {} });
  const switchBefore = Array.isArray(labsBefore.body?.items)
    ? labsBefore.body.items.find(s => s.name === "diffusion_sidecar")
    : null;
  check(
    "65 catalogue read labs.list reads real node switch state",
    labsBefore.status === 200 &&
      labsBefore.built.url === `/api/admin/v1/nodes/${cfg.node_id}/experiments` &&
      switchBefore?.on === false,
    `${labsBefore.status} ${labsBefore.built.url}`,
  );

  // 2. Path parameter read: choices substitutes both {nodeId} and {list}.
  const choicesRes = await dispatch({
    operation: "choices",
    node: cfg.node_id,
    params: { list: "node.list" },
  });
  const choiceIds = Array.isArray(choicesRes.body?.items)
    ? choicesRes.body.items.map(i => i.id)
    : [];
  check(
    "65 path-param read choices resolves {nodeId} and {list} against live runner",
    choicesRes.status === 200 &&
      choicesRes.built.url === `/api/admin/v1/nodes/${cfg.node_id}/choices/node.list` &&
      choiceIds.includes(cfg.node_id),
    `${choicesRes.status} ${choicesRes.built.url} items=${JSON.stringify(choiceIds)}`,
  );

  // 3. Inline action + readback status: labs.set persists to config.toml and updates labs.list.
  const labsSet = await dispatch({
    operation: "labs.set",
    node: cfg.node_id,
    inputs: { switch: "diffusion_sidecar", on: true },
    nonce: crypto.randomUUID(),
  });
  const labsAfter = await dispatch({ operation: "labs.list", node: cfg.node_id, inputs: {} });
  const switchAfter = Array.isArray(labsAfter.body?.items)
    ? labsAfter.body.items.find(s => s.name === "diffusion_sidecar")
    : null;
  const diskLabsOn = await probe("labs_on");
  check(
    "65 inline action labs.set mutates real node config and readback reflects status",
    labsSet.status === 200 &&
      labsSet.body?.changed === true &&
      switchAfter?.on === true &&
      diskLabsOn === true,
    `set=${labsSet.status} after=${switchAfter?.on} disk=${diskLabsOn}`,
  );

  // 4. Refusals + async operation action and its status via getOperation ({id} path parameter).
  const unconfirmed = await dispatch({
    operation: "clear.tensorize-cache",
    node: cfg.node_id,
    inputs: {},
    nonce: crypto.randomUUID(),
  });
  const unstepped = await dispatch({
    operation: "clear.tensorize-cache",
    node: cfg.node_id,
    inputs: {},
    nonce: crypto.randomUUID(),
    confirm: true,
  });
  const stillThereAfterRefusals = await probe("tensorizer_exists");
  check(
    "65 refusal rejects unconfirmed and unstepped destructive action without running it",
    unconfirmed.status === 428 &&
      unstepped.status === 428 &&
      stillThereAfterRefusals === true,
    `unconfirmed=${unconfirmed.status} unstepped=${unstepped.status} exists=${stillThereAfterRefusals}`,
  );

  const emptyInputsHash = await page.evaluate(async () => {
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode("{}"));
    return Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("");
  });
  const stepUpRes = await dispatch({
    operation: "stepUp",
    inputs: {
      action: "clear.tensorize-cache",
      node: cfg.node_id,
      inputsHash: emptyInputsHash,
      password: cfg.ann.password,
    },
  });
  const stepUpToken = stepUpRes.body?.token;
  const clearStart = await dispatch({
    operation: "clear.tensorize-cache",
    node: cfg.node_id,
    inputs: {},
    nonce: crypto.randomUUID(),
    confirm: true,
    stepUp: stepUpToken,
  });
  const jobId = typeof clearStart.body?.id === "string" ? clearStart.body.id : "";
  check(
    "65 async action clear.tensorize-cache starts operation after step-up",
    stepUpRes.status === 200 && clearStart.status === 202 && jobId.length > 0,
    `stepUp=${stepUpRes.status} start=${clearStart.status} job=${jobId}`,
  );

  let opRes = null;
  for (let i = 0; i < 80 && jobId; i += 1) {
    opRes = await dispatch({
      operation: "getOperation",
      node: cfg.node_id,
      params: { id: jobId },
    });
    if (opRes.body?.state === "succeeded" || opRes.body?.state === "failed") break;
    await new Promise(r => setTimeout(r, 100));
  }
  const cacheCleared = (await probe("tensorizer_exists")) === false;
  check(
    "65 operation-status getOperation polls {id} path param to succeeded and side effect holds",
    opRes?.status === 200 &&
      opRes?.built.url === `/api/admin/v1/nodes/${cfg.node_id}/operations/${jobId}` &&
      opRes?.body?.state === "succeeded" &&
      cacheCleared,
    `status=${opRes?.status} state=${opRes?.body?.state} cleared=${cacheCleared}`,
  );

  // 5. Bodyless DELETE + {id} path parameter + refusal on wrong confirmation target.
  const keyName = "dispatch-e2e";
  const minted = await dispatch({ operation: "newKey", inputs: { name: keyName } });
  const keysListed = await dispatch({ operation: "ownKeys" });
  const hasKey = r =>
    Array.isArray(r.body?.items) && r.body.items.some(k => k.id === keyName || k.name === keyName);

  const badDelete = await dispatch({
    operation: "revokeOwnKey",
    params: { id: keyName },
    confirmTarget: "wrong-target",
  });
  const afterBadDelete = await dispatch({ operation: "ownKeys" });
  check(
    "65 refusal on bodyless DELETE with wrong confirmTarget keeps API key active",
    minted.status === 200 &&
      hasKey(keysListed) &&
      badDelete.built.method === "DELETE" &&
      badDelete.built.hasBody === false &&
      badDelete.status >= 400 &&
      hasKey(afterBadDelete),
    `badDelete=${badDelete.status} kept=${hasKey(afterBadDelete)}`,
  );

  const goodDelete = await dispatch({
    operation: "revokeOwnKey",
    params: { id: keyName },
    confirmTarget: keyName,
  });
  const afterGoodDelete = await dispatch({ operation: "ownKeys" });
  const token = await getToken();
  const upstreamKeys = await fetch(`${cfg.accounts}/ragon/v1/users/me/keys`, {
    headers: { Authorization: `Bearer ${token}` },
  }).then(r => r.json());
  const upstreamGone =
    Array.isArray(upstreamKeys.keys) && !upstreamKeys.keys.some(k => k.name === keyName);
  check(
    "65 bodyless-delete revokeOwnKey sends empty-body DELETE with {id} path param and revokes key",
    goodDelete.built.method === "DELETE" &&
      goodDelete.built.hasBody === false &&
      goodDelete.built.url === `/api/admin/v1/account/keys/${keyName}` &&
      goodDelete.built.headers["Admin-Confirm-Target"] === keyName &&
      goodDelete.status === 200 &&
      goodDelete.body?.changed === true &&
      !hasKey(afterGoodDelete) &&
      upstreamGone,
    `delete=${goodDelete.status} url=${goodDelete.built.url} upstreamGone=${upstreamGone}`,
  );

  const signOutRes = await dispatch({ operation: "signOut" });
  check(
    "65 bodyless-delete signOut dispatches DELETE /access/session without a body",
    signOutRes.built.method === "DELETE" &&
      signOutRes.built.hasBody === false &&
      signOutRes.built.url === "/api/admin/v1/access/session" &&
      signOutRes.status === 200,
    `${signOutRes.status} ${signOutRes.built.url}`,
  );

  await context.close();
  emit({ done: true });
} finally {
  await browser.close();
}
process.exit(0);
