import { chromium } from 'playwright-core';
const out = process.argv[2];
const b = await chromium.launch({ executablePath: '/usr/bin/google-chrome', args: ['--no-sandbox'] });
for (const [w, h] of [[1440, 900], [390, 844]]) for (const scheme of ['light', 'dark']) {
  const ctx = await b.newContext({ viewport: { width: w, height: h }, colorScheme: scheme });
  const p = await ctx.newPage();
  // A stand-in desktop bridge: every message resolves empty, so the page leaves its "not inside the app" state.
  await p.addInitScript(() => { window.ragonWindowType = 'electron'; window.electronBridge = { sendMessageFromView: async () => ({}), subscribeToEvent: () => () => {}, getFragmentProps: () => ({}) }; });
  await p.goto('http://127.0.0.1:5199/?admin-preview'); await p.waitForTimeout(1500);
  await p.screenshot({ path: out + '/admin-' + scheme + '-' + w + 'x' + h + '.png' });
  await p.goto('http://127.0.0.1:5199/'); await p.waitForTimeout(800);
  await p.keyboard.press('Control+,'); await p.waitForTimeout(800);
  await p.screenshot({ path: out + '/settings-' + scheme + '-' + w + 'x' + h + '.png' });
  await ctx.close();
}
await b.close();
