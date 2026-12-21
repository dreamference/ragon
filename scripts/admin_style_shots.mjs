// Renders every Admin page (the dev preview's sample nodes) and the settings page, light and dark,
// at 1440x900 and 390x844. The page runs as `ragon web` does: the two fetches that make it a local
// admin session are answered here; no desktop bridge is needed. Usage: node admin_style_shots.mjs <out-dir> <label>
import { chromium } from 'playwright-core';
const [out, label] = process.argv.slice(2);
const b = await chromium.launch({ executablePath: process.env.SHOTS_CHROME ?? '/usr/bin/google-chrome', args: ['--no-sandbox'] });
const json = (route, body) => route.fulfill({ contentType: 'application/json', body: JSON.stringify(body) });
for (const [w, h] of [[1440, 900], [390, 844]]) for (const scheme of ['light', 'dark']) {
  const ctx = await b.newContext({ viewport: { width: w, height: h }, colorScheme: scheme });
  const p = await ctx.newPage();
  await p.route('**/ragon/v1/info', r => json(r, { accounts: false }));
  await p.route('**/ragon/v1/setup', r => json(r, { local: true }));
  const tag = `${label}-${scheme}-${w}x${h}`;
  await p.goto('http://127.0.0.1:5199/?admin-preview'); await p.waitForTimeout(1500); await p.evaluate(t => { document.documentElement.dataset.theme = t; }, scheme);
  await p.getByRole('button', { name: 'Admin', exact: true }).first().click(); await p.waitForTimeout(1200);
  if (w < 700) { const m = p.locator('.admin-menu'); if (await m.count()) await m.click(); }
  const names = await p.locator('.admin-shell nav:not(.views) button').allInnerTexts();
  console.log(tag, 'pages', names.length);
  for (let i = 0; i < names.length; i++) {
    if (w < 700) { const m = p.locator('.admin-menu'); if (await m.count() && await p.locator('.admin-shell nav:not(.views) button').count() === 0) await m.click(); }
    await p.locator('.admin-shell nav:not(.views) button').nth(i).click(); await p.waitForTimeout(500);
    await p.screenshot({ path: `${out}/${tag}-admin-${String(i).padStart(2, '0')}-${names[i].toLowerCase().replace(/[^a-z0-9]+/g, '-')}.png` });
  }
  await ctx.close();
}
await b.close();
