// Drive the shipped Ask UI. Chromium captures the eSpeak NG fixture through its fake microphone.
// browser_speech.wav was generated with: espeak-ng -v en-us -s 150 -w browser_speech.wav
// 'The blue kite is ready to fly.'
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const cfg = JSON.parse(readFileSync(0, "utf8"));
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");
const wav = fileURLToPath(new URL("browser_speech.wav", import.meta.url));
const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.CHROMIUM_EXECUTABLE || undefined,
  args: [
    "--use-fake-ui-for-media-stream",
    "--use-fake-device-for-media-stream",
    `--use-file-for-fake-audio-capture=${wav}`,
  ],
});

try {
  const page = await browser.newPage({ baseURL: cfg.url, locale: "en-US" });
  const signIn = page.locator("#signin-form");
  await page.goto("/");
  await signIn.waitFor();
  await signIn.locator("#username").fill(cfg.user.name);
  await signIn.locator("#password").fill(cfg.user.password);
  const [login] = await Promise.all([
    page.waitForResponse((response) =>
      new URL(response.url()).pathname === "/api/admin/v1/access/logins" &&
      response.request().method() === "POST"),
    signIn.locator("#do-signin").click(),
  ]);
  assert.equal(login.status(), 200, "The seeded browser account should sign in");
  await signIn.waitFor({ state: "detached" });

  const question = page.getByRole("button", { name: "New question", exact: true });
  await question.waitFor();
  // The home is fresh, so the welcome page always opens over Ask.
  await page.getByRole("button", { name: "Not now", exact: true }).click();
  await question.click();
  const composer = page.locator(".composer").getByRole("textbox", { name: "Message", exact: true });

  await composer.fill("Draft:");
  await page.getByRole("button", { name: "Dictate", exact: true }).click();
  const stop = page.getByRole("button", { name: "Stop dictation", exact: true });
  await stop.waitFor();
  // The fake microphone delivers the 2.23 s WAV in real time, just like live capture.
  await page.waitForTimeout(2500);
  const [response] = await Promise.all([
    page.waitForResponse((response) =>
      new URL(response.url()).pathname === "/api/transcribe" &&
      response.request().method() === "POST"),
    stop.click(),
  ]);
  assert.equal(response.status(), 200, "Ask recording upload should be accepted by /api/transcribe");
  await page.waitForFunction(
    () => document.querySelector(".composer textarea")?.value === "Draft: The blue kite is ready to fly.",
  );
  console.log("Ask composer contains the existing draft and the speech transcript");
} finally {
  await browser.close();
}
