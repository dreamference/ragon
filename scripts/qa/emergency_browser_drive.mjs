import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const { origin, modules, scratch, python, fixture, code, passphrase, member } =
  JSON.parse(readFileSync(0, "utf8"));
const { chromium } = createRequire(resolve(modules, "package.json"))("playwright");
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_EXECUTABLE || undefined,
  env: { ...process.env, HOME: scratch },
});
try {
  const page = await browser.newPage();
  await page.route("**/*", route => new URL(route.request().url()).origin === origin
    ? route.continue() : route.abort());
  page.setDefaultTimeout(30_000);
  const result = () => page.locator("#emergency-result").textContent();
  const waitForResult = prefix => page.waitForFunction(
    text => document.getElementById("emergency-result").textContent.startsWith(text), prefix,
  );

  const statusPromise = page.waitForResponse(origin + "/api/emergency");
  assert.equal((await page.goto(origin + "/emergency")).status(), 200);
  const status = await statusPromise;
  assert.equal(status.status(), 200, "emergency status through ragon-admin");
  assert.equal((await status.json()).secondary, true);
  await page.waitForFunction(id => document.getElementById("emergency-node").textContent === id, member);

  async function submit(verb, oneTimeCode) {
    const form = page.locator(`#emergency-${verb}`);
    await form.locator("[name=code]").fill(oneTimeCode);
    if (verb === "promote") {
      await form.locator("[name=passphrase]").fill(passphrase);
      await form.locator("[name=understood]").check();
    }
    const [response] = await Promise.all([
      page.waitForResponse(r => r.url() === `${origin}/api/emergency/${verb}` && r.request().method() === "POST"),
      form.locator("[type=submit]").click(),
    ]);
    return response;
  }

  const restarted = await submit("restart", code);
  assert.equal(restarted.status(), 200, "restart through ragon-admin and the rendered helper");
  assert.equal((await restarted.json()).ok, true);
  await waitForResult("The model server on port 43123");

  const replay = await submit("restart", code);
  assert.equal(replay.status(), 403, "the rendered helper refuses a used code");
  await waitForResult("That code does not match");

  const nextCode = execFileSync(python, ["-I", fixture, "mint"], {
    env: { HOME: scratch, PATH: "/usr/bin:/bin" }, encoding: "utf8", timeout: 10_000,
  }).trim();
  const promoted = await submit("promote", nextCode);
  assert.equal(promoted.status(), 200, "promote through ragon-admin and the rendered helper");
  const answer = await promoted.json();
  assert.equal(answer.ok, true);
  assert.ok(answer.restored, "the primary's backup was restored");
  await waitForResult("This node is the primary now.");
  assert.equal(await result(), answer.summary);
  assert.equal(await page.locator("#emergency-primary").textContent(), "This node");
  for (const id of ["#emergency-restart button", "#emergency-promote button", "#emergency-refresh"]) {
    assert.equal(await page.locator(id).isDisabled(), true, id);
  }
} finally {
  await browser.close();
}
