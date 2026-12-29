#!/usr/bin/env bash
# Builds the site and exercises the language menu and redirects in Node.
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -u
export PATH="$HOME/.local/bin:/usr/local/bin:$PATH"
root=$(cd "$(dirname "$0")/.." && pwd)
python=${PYTHON:-$root/.venv/bin/python}
[ -x "$python" ] || python=python3
node_bin=${NODE:-$(command -v node 2>/dev/null || true)}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

failed=0
fail() { echo "FAIL: $1" >&2; failed=1; }

if [ -z "$node_bin" ] || [ ! -x "$node_bin" ]; then
    fail "node is required to execute website/next/next.js"
else
    site="$work/site"
    mkdir -p "$site"
    for item in assets demo copy.js style.css init.js; do
        [ -e "$root/website/$item" ] && ln -s "$root/website/$item" "$site/$item"
    done

    "$python" - "$root" "$site" >"$work/build.out" 2>"$work/build.err" <<'PY'
import importlib.util
import pathlib
import sys

root = pathlib.Path(sys.argv[1])
site = pathlib.Path(sys.argv[2])
spec = importlib.util.spec_from_file_location("wb", root / "website/src/website_builder.py")
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
builder = mod.WebsiteBuilder
builder.build_front(site)

PY
    [ $? -eq 0 ] || fail "website build or budget check failed: $(cat "$work/build.err")"

    "$python" "$root/website/src/site_static_check.py" "$site" >"$work/static.out" 2>"$work/static.err"
    [ $? -eq 0 ] || fail "site_static_check failed: $(cat "$work/static.out" "$work/static.err")"

    "$node_bin" - "$site" >"$work/node.out" 2>"$work/node.err" <<'JS'
const assert = require("assert");
const fs = require("fs");
const path = require("path");
const vm = require("vm");

const site = process.argv[2];
const code = fs.readFileSync(path.join(site, "next", "next.js"), "utf8");
const rootHtml = fs.readFileSync(path.join(site, "index.html"), "utf8");
const privHtml = fs.readFileSync(path.join(site, "de", "privacy", "index.html"), "utf8");

// The language menu's links only: other links on the page also carry hreflang.
const extractHrefs = (h) => {
  const menus = [...h.matchAll(/<div class="[^"]*\btop-lang-list\b[^"]*"[^>]*>([\s\S]*?)<\/div>/g)];
  assert.strictEqual(menus.length, 1);
  return [...menus[0][1].matchAll(/<a href="([^"]+)"[^>]*hreflang=/g)].map((m) => m[1]);
};
const hrefsRoot = extractHrefs(rootHtml);
const hrefsPriv = extractHrefs(privHtml);
assert.strictEqual(hrefsRoot.length, 20);
assert.strictEqual(hrefsPriv.length, 20);

function runFixture({ pathname = "/", search = "", hash = "", languages = ["en-US"], storage = {}, blockStorage = false, hrefs = hrefsRoot }) {
  const replaced = [];
  let focusedHref = null;
  const makeLink = (href) => {
    const handlers = {};
    return {
      getAttribute: (k) => (k === "href" ? href : null),
      addEventListener: (ev, fn) => { handlers[ev] = fn; },
      click: () => { if (handlers.click) handlers.click({ preventDefault() {} }); },
      focus() { focusedHref = href; },
    };
  };
  const links = hrefs.map(makeLink);
  const summary = { focus() {} };
  const menuHandlers = {};
  const menu = {
    open: false,
    querySelectorAll: (s) => (s === ".top-lang-list a" ? links : []),
    querySelector: (s) => (s === "summary" ? summary : null),
    addEventListener: (ev, fn) => { menuHandlers[ev] = fn; },
  };

  const doc = {
    documentElement: { getAttribute: () => "light", setAttribute() {} },
    querySelectorAll: () => [],
    querySelector: (s) => (s === ".top-langmenu" ? menu : null),
    getElementById: () => null,
    addEventListener() {},
  };
  const win = {
    document: doc,
    location: { pathname, search, hash, replace: (u) => replaced.push(u) },
    navigator: { languages, language: languages[0] || "" },
    matchMedia: () => ({ matches: false, addEventListener() {} }),
  };
  if (blockStorage === "getter") {
    Object.defineProperty(win, "localStorage", { get() { throw new Error("SecurityError"); } });
  } else if (blockStorage === "methods") {
    win.localStorage = {
      getItem() { throw new Error("SecurityError"); },
      setItem() { throw new Error("QuotaExceededError"); },
    };
  } else {
    win.localStorage = {
      getItem: (k) => (Object.prototype.hasOwnProperty.call(storage, k) ? storage[k] : null),
      setItem: (k, v) => { storage[k] = String(v); },
    };
  }
  const ctx = vm.createContext({
    window: win,
    document: doc,
    navigator: win.navigator,
    location: win.location,
    matchMedia: win.matchMedia,
    setTimeout: () => 1,
    clearTimeout() {},
  });
  vm.runInContext(code, ctx);
  return {
    replaced, links, menu, summary, menuHandlers,
    getFocusedHref: () => focusedHref,
  };
}

(async () => {
  // #4881: query + fragment kept, legacy install kept, chosen language wins, blocked storage safe.
  assert.deepStrictEqual(
    runFixture({ pathname: "/", search: "?ref=docs", hash: "#benchmarks", languages: ["en-US"] }).replaced,
    ["/en/?ref=docs#benchmarks"]
  );
  assert.deepStrictEqual(
    runFixture({ pathname: "/index.html", hash: "#fit", languages: ["de-DE", "en-US"] }).replaced,
    ["/de/#fit"]
  );
  assert.deepStrictEqual(
    runFixture({ pathname: "/en/", hash: "#install-macos" }).replaced,
    ["/docs/get-started/installation/#install-macos"]
  );

  // An old install link on the root: one navigation, the incoming query kept.
  assert.deepStrictEqual(
    runFixture({ pathname: "/", search: "?ref=docs", hash: "#install-macos", languages: ["en-US"] }).replaced,
    ["/docs/get-started/installation/?ref=docs#install-macos"]
  );

  const store = {};
  const de = runFixture({ pathname: "/de/", languages: ["de-DE"], storage: store });
  de.links.find((l) => l.getAttribute("href") === "/en/").click();
  assert.strictEqual(store.lang, "en");
  assert.deepStrictEqual(
    runFixture({ pathname: "/", hash: "#features", languages: ["de-DE"], storage: store }).replaced,
    ["/en/#features"]
  );

  const subStore = {};
  const priv = runFixture({ pathname: "/de/privacy/", languages: ["de-DE"], storage: subStore, hrefs: hrefsPriv });
  priv.links.find((l) => l.getAttribute("href") === "/fr/privacy/").click();
  assert.deepStrictEqual(
    runFixture({ pathname: "/", search: "?a=1", hash: "#companies", languages: ["de-DE"], storage: subStore }).replaced,
    ["/fr/?a=1#companies"]
  );

  // The root leaves at once, so the menu is used on the page it lands on, storage still blocked.
  assert.deepStrictEqual(
    runFixture({ pathname: "/", hash: "#benchmarks", languages: ["de-DE"], blockStorage: "getter" }).replaced,
    ["/de/#benchmarks"]
  );
  const blocked = runFixture({ pathname: "/de/", languages: ["de-DE"], blockStorage: "getter" });
  blocked.links[0].click();
  blocked.menuHandlers.keydown({ key: "ArrowDown", target: blocked.summary, preventDefault() {} });
  assert.deepStrictEqual(blocked.replaced, []);
  assert.strictEqual(blocked.menu.open, true);
  assert.strictEqual(blocked.getFocusedHref(), hrefsRoot[0]);
  assert.deepStrictEqual(
    runFixture({ pathname: "/", search: "?q=1", hash: "#fit", languages: ["ja-JP"], blockStorage: "methods" }).replaced,
    ["/ja/?q=1#fit"]
  );

})().catch((err) => {
  console.error(err);
  process.exit(1);
});
JS
    [ $? -eq 0 ] || fail "node behaviour check failed: $(cat "$work/node.err")"
fi

result=PASS
[ "$failed" -eq 0 ] || result=FAIL
echo "RUN-RESULT issue=${RUN_ISSUE:-4881} result=$result platform=$(uname -s)-$(uname -m) head=$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown) needs=none"
exit "$failed"
