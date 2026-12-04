// usage: node p11b.mjs <user-data-dir> <site-port> <download-dir>  -- per-target download handling via the Fetch response stage (no download-behavior call), B untouched
import fs from 'node:fs';
const [dir, sp, dl] = process.argv.slice(2);
const [port, path] = fs.readFileSync(dir + '/DevToolsActivePort', 'utf8').trim().split('\n');
const ws = new WebSocket(`ws://127.0.0.1:${port}${path}`);
let id = 0; const pend = new Map(); const events = [];
ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pend.has(d.id)) { pend.get(d.id)(d); pend.delete(d.id); } else events.push(d); };
const send = (method, params = {}, sessionId) => new Promise(r => { const i = ++id; pend.set(i, r); ws.send(JSON.stringify({ id: i, method, params, sessionId })); });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
await new Promise(r => ws.onopen = r);
const mk = async () => { const t = (await send('Target.createTarget', { url: 'about:blank', newWindow: true })).result.targetId; const s = (await send('Target.attachToTarget', { targetId: t, flatten: true })).result.sessionId; await send('Page.enable', {}, s); return [t, s]; };
const [tA, sA] = await mk(), [tB, sB] = await mk();
console.log('Fetch.enable response stage A', JSON.stringify(await send('Fetch.enable', { patterns: [{ urlPattern: '*', requestStage: 'Response' }] }, sA)));
const mode = process.env.DLMODE || 'save';
const pump = setInterval(async () => { while (events.length) { const e = events.shift(); if (e.method === 'Fetch.requestPaused') {
  const hs = e.params.responseHeaders || []; const cd = hs.find(h => h.name.toLowerCase() === 'content-disposition'); const isDl = cd && /attachment/i.test(cd.value);
  console.log('paused', e.sessionId === sA ? 'A' : 'B', e.params.request.url, 'status', e.params.responseStatusCode, 'attachment', !!isDl);
  if (isDl) { if (mode === 'save') { const b = await send('Fetch.getResponseBody', { requestId: e.params.requestId }, e.sessionId); console.log('getResponseBody', JSON.stringify(b.error ?? { len: (b.result.base64Encoded ? Buffer.from(b.result.body, 'base64') : b.result.body).length })); if (b.result) fs.writeFileSync(dl + '/saved-by-agent.bin', Buffer.from(b.result.body, b.result.base64Encoded ? 'base64' : 'utf8')); } console.log('failRequest', JSON.stringify(await send('Fetch.failRequest', { requestId: e.params.requestId, errorReason: 'BlockedByClient' }, e.sessionId))); }
  else await send('Fetch.continueRequest', { requestId: e.params.requestId }, e.sessionId); } else if (e.method?.startsWith('Page.download')) console.log('event', e.sessionId === sA ? 'A' : 'B', e.method, JSON.stringify(e.params).slice(0, 160)); } }, 50);
await send('Page.navigate', { url: `http://127.0.0.1:${sp}/` }, sA); await send('Page.navigate', { url: `http://127.0.0.1:${sp}/` }, sB); await sleep(2000);
for (const [n, s] of [['A', sA], ['B', sB]]) { await send('Runtime.evaluate', { expression: "document.getElementById('dl').click()", userGesture: true }, s); await sleep(2000); console.log('after click', n, 'dl-dir', JSON.stringify(fs.readdirSync(dl)), 'default-dir', JSON.stringify(fs.existsSync(process.env.HOME + '/Downloads') ? fs.readdirSync(process.env.HOME + '/Downloads') : 'absent')); }
clearInterval(pump); await send('Target.closeTarget', { targetId: tA }); await send('Target.closeTarget', { targetId: tB }); ws.close(); setTimeout(() => process.exit(0), 200);
