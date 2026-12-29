"""A delayed system browser must never return a finished login's device code."""

import shutil
import subprocess
from pathlib import Path

import pytest

# The source is TypeScript with parameter properties: node needs this flag (22.7 to 25).
NODE_RUNS_IT = shutil.which("node") is not None and (
    subprocess.run(
        ["node", "--experimental-transform-types", "-e", "0"], capture_output=True, check=False
    ).returncode
    == 0
)


@pytest.mark.skipif(not NODE_RUNS_IT, reason="node cannot transform TypeScript")
def test_delayed_browser_returns_only_the_live_login():
    source = Path(__file__).resolve().parents[1] / "desktop/electron/src/company-login.ts"
    subprocess.run(
        [
            "node",
            "--experimental-transform-types",
            "--input-type=module",
            "-",
            source.as_uri(),
        ],
        input="""
import assert from "node:assert/strict";
const { CompanyLogin } = await import(process.argv[2]);
for (const end of ["refused", "expired", "disconnected", "closed", "replaced"]) {
  const opening = Promise.withResolvers(), opened = Promise.withResolvers();
  let starts = 0;
  const server = { async request(method) {
    if (method.endsWith("/cancel")) return {};
    return {result: {type:"chatgptDeviceCode", loginId:String(++starts),
      userCode:"sample", verificationUrl:"https://example.test/verify"}};
  }};
  const expired = Promise.withResolvers();
  const login = new CompanyLogin(async () => {
    if (starts === 1) { opened.resolve(); await opening.promise; }
  }, end === "expired" ? 5 : 60000, () => expired.resolve());
  const first = login.start(server);
  await opened.promise;
  if (end === "refused") login.finished("1");
  if (end === "expired") await expired.promise;
  if (end === "disconnected") login.finished(null);
  if (end === "closed") await login.cancel(server);
  if (end === "replaced") assert.equal((await login.start(server)).ok, true);
  opening.resolve();
  const result = await first;
  assert.equal(result.ok, false, end);
  assert.equal(result.messageKey, end === "expired" ? "CompanyTimedOut" : "CompanyDenied", end);
  assert.equal(Object.hasOwn(result, "userCode"), false);
  assert.equal(login.waiting, end === "replaced");
  await login.cancel(server);
}
""",
        text=True,
        check=True,
        timeout=15,
    )
