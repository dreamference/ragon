// usage: node connect.mjs <user-data-dir> [timeout_s]  -- reads DevToolsActivePort, connects, sends Browser.getVersion
import fs from 'node:fs';
const [dir, t='20'] = process.argv.slice(2);
const [port, path] = fs.readFileSync(dir + '/DevToolsActivePort', 'utf8').trim().split('\n');
const url = `ws://127.0.0.1:${port}${path}`;
const t0 = Date.now();
const ws = new WebSocket(url);
const el = () => ((Date.now() - t0) / 1000).toFixed(1) + 's';
ws.onopen = () => { console.log(el(), 'open'); ws.send(JSON.stringify({id:1, method:'Browser.getVersion'})); };
ws.onmessage = (m) => { console.log(el(), 'msg', String(m.data).slice(0, 300)); };
ws.onerror = (e) => console.log(el(), 'error', e.message ?? e.type);
ws.onclose = (e) => { console.log(el(), 'close', e.code, e.reason); process.exit(0); };
setTimeout(() => { console.log(el(), 'timeout, still no reply'); process.exit(0); }, Number(t) * 1000);
