// usage: node p11.mjs <user-data-dir> <site-port> <download-dir>  -- P0.11 / P0.12 probe on an attached browser (consent clicked by the harness)
import fs from 'node:fs';
const [dir, sp, dl] = process.argv.slice(2);
const [port, path] = fs.readFileSync(dir + '/DevToolsActivePort', 'utf8').trim().split('\n');
const ws = new WebSocket(`ws://127.0.0.1:${port}${path}`);
let id = 0; const pend = new Map(); const events = [];
ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pend.has(d.id)) { pend.get(d.id)(d); pend.delete(d.id); } else events.push(d); };
const send = (method, params = {}, sessionId) => new Promise(r => { const i = ++id; pend.set(i, r); ws.send(JSON.stringify({ id: i, method, params, sessionId })); });
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const show = (label, r) => console.log(label, JSON.stringify(r.error ?? r.result ?? r).slice(0, 260));
await new Promise(r => ws.onopen = r);
show('version', await send('Browser.getVersion'));
const base = `http://127.0.0.1:${sp}/`;
show('targets-before', await send('Target.getTargets'));
// agent's own target in the DEFAULT context (user's cookies), own window
let r = await send('Target.createTarget', { url: 'about:blank', newWindow: true });
show('createTarget(newWindow)', r); const tA = r.result.targetId;
r = await send('Target.createTarget', { url: 'about:blank', newWindow: true }); const tB = r.result.targetId; // control target B
const sA = (await send('Target.attachToTarget', { targetId: tA, flatten: true })).result.sessionId;
const sB = (await send('Target.attachToTarget', { targetId: tB, flatten: true })).result.sessionId;
// P0.11 request interception on A only
show('A Fetch.enable', await send('Fetch.enable', { patterns: [{ urlPattern: '*/api*' }] }, sA));
await send('Page.enable', {}, sA); await send('Page.enable', {}, sB);
const handled = [];
const pump = setInterval(() => { while (events.length) { const e = events.shift(); if (e.method === 'Fetch.requestPaused') { handled.push([e.sessionId === sA ? 'A' : e.sessionId === sB ? 'B' : '?', e.params.request.url]); send('Fetch.fulfillRequest', { requestId: e.params.requestId, responseCode: 200, body: Buffer.from('api-fake').toString('base64'), responseHeaders: [{ name: 'Content-Type', value: 'text/plain' }] }, e.sessionId); } else if (e.method?.startsWith('Page.download') || e.method?.startsWith('Browser.download')) console.log('event', e.method, JSON.stringify(e.params).slice(0, 200)); else if (e.method?.startsWith('Autofill.')) console.log('event', e.method, JSON.stringify(e.params).slice(0, 700)); } }, 50);
await send('Page.navigate', { url: base }, sA); await send('Page.navigate', { url: base }, sB); await sleep(2000);
for (const [n, s] of [['A', sA], ['B', sB]]) { const t = await send('Runtime.evaluate', { expression: 'document.title' }, s); console.log('title', n, JSON.stringify(t.result?.result?.value)); }
console.log('Fetch handled', JSON.stringify(handled));
// P0.11 downloads: per-target
show('A Page.setDownloadBehavior', await send('Page.setDownloadBehavior', { behavior: process.env.DLMODE || 'allow', downloadPath: dl }, sA));
await sleep(300);
for (const [n, s] of [['A', sA], ['B', sB]]) { await send('Runtime.evaluate', { expression: "document.getElementById('dl').click()" , userGesture: true }, s); await sleep(1500); console.log('after click', n, JSON.stringify(fs.readdirSync(dl))); }
// P0.12 autofill
show('Autofill.enable', await send('Autofill.enable', {}, sA));
show('Autofill.setAddresses', await send('Autofill.setAddresses', { addresses: [{ fields: [{ name: 'NAME_FULL', value: 'Test Person' }, { name: 'ADDRESS_HOME_STREET_ADDRESS', value: '1 Test Way' }, { name: 'ADDRESS_HOME_CITY', value: 'Testville' }, { name: 'ADDRESS_HOME_ZIP', value: '12345' }, { name: 'ADDRESS_HOME_COUNTRY', value: 'US' }, { name: 'EMAIL_ADDRESS', value: 'a@example.invalid' }] }] }, sA));
const doc = await send('DOM.getDocument', {}, sA); const q = await send('DOM.querySelector', { nodeId: doc.result.root.nodeId, selector: '#name' }, sA);
const bn = await send('DOM.describeNode', { nodeId: q.result.nodeId }, sA);
show('Autofill.trigger', await send('Autofill.trigger', { fieldId: bn.result.node.backendNodeId, address: { fields: [{ name: 'NAME_FULL', value: 'Test Person' }, { name: 'ADDRESS_HOME_STREET_ADDRESS', value: '1 Test Way' }, { name: 'ADDRESS_HOME_CITY', value: 'Testville' }, { name: 'ADDRESS_HOME_ZIP', value: '12345' }, { name: 'EMAIL_ADDRESS', value: 'a@example.invalid' }] } }, sA));
await sleep(1500);
const vals = await send('Runtime.evaluate', { expression: "JSON.stringify([...document.querySelectorAll('input')].map(i=>[i.id,i.type,i.value]))" }, sA);
console.log('values after trigger', vals.result?.result?.value);
clearInterval(pump);
await send('Target.closeTarget', { targetId: tA }); await send('Target.closeTarget', { targetId: tB });
ws.close(); setTimeout(() => process.exit(0), 200);
