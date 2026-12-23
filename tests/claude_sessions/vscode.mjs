// vscode.mjs PROFILE PROMPT DONE: opens Claude Code's tab in the VS Code that runs with PROFILE, sends PROMPT
// and says yes to what the extension asks until DONE is on the page. Prints the questions as JSON.
import fs from "node:fs";
import { chromium } from "playwright-core";

const [profile, prompt, done] = process.argv.slice(2);
const START = 180; // seconds: a first start on a busy machine is slow
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const until = async (what, seconds, look) => {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await pause(200)) {
    const found = await look();
    if (found) return found;
  }
  throw new Error(`not seen in ${seconds} s: ${what}`);
};

const port = `${profile}/DevToolsActivePort`;
const address = await until("the editor's port", START, () => fs.existsSync(port) && fs.readFileSync(port, "utf8").split("\n"));
const browser = await chromium.connectOverCDP(`ws://127.0.0.1:${address[0]}${address[1]}`);
let page;
const box = '[contenteditable]:not([contenteditable="false"])';
const text = frame => frame.evaluate(() => document.body?.innerText ?? "").catch(() => "");
try {
  page = await until("the window", START, () => browser.contexts().flatMap(c => c.pages()).find(p => p.url().includes("workbench")));
  await page.locator(".monaco-workbench").waitFor({ timeout: START * 1000 });
  const command = page.locator(".quick-input-widget .monaco-list-row", { hasText: "Open in New Tab" }).first();
  // The palette does not list a command that is registered after it was opened, so open it again.
  await until("the extension's command", START, async () => {
    await page.keyboard.press("Escape");
    await page.keyboard.press("F1");
    await page.keyboard.type("Claude Code: Open in New Tab");
    return command.click({ timeout: 5000 }).then(() => true, () => false);
  });
  const chat = await until("the message box", START, async () => {
    for (const frame of page.frames().filter(f => f.url().startsWith("vscode-webview:")))
      if (await frame.locator(box).count().catch(() => 0)) return frame;
  });
  await chat.locator(box).first().click();
  await page.keyboard.type(prompt);
  await page.keyboard.press("Enter");
  const asked = [];
  const yes = chat.getByRole("button", { name: /^(1\s*)?Yes$/ });
  await until(done, 120, async () => {
    if (await yes.count()) {
      asked.push((await text(chat)).split(prompt).at(-1));
      await yes.first().click();
      await yes.first().waitFor({ state: "detached", timeout: 10000 });
    }
    return (await text(chat)).includes(done);
  });
  console.log(JSON.stringify(asked));
} catch (error) {
  for (const frame of page?.frames() ?? []) console.error(frame.url().slice(0, 60), (await text(frame)).slice(-1500));
  console.error(String(error));
  process.exitCode = 1;
} finally {
  await browser.close();
}
