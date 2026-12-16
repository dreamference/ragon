// Records a Playwright page's requests as the trace lines trace_check.py reads: method, path,
// query names and whether an Idempotency-Key was sent. No header, body or query value is kept.
import { appendFileSync } from "node:fs";

const KINDS = { document: "document", stylesheet: "asset", script: "asset", font: "asset", image: "asset" };

export function entry(screen, origin, { url, method, type, headers = {} }) {
  const target = new URL(url);
  const own = new URL(origin);
  return {
    screen,
    kind: type === "websocket" ? "socket" : (KINDS[type] ?? "fetch"),
    method,
    path: target.pathname,
    query: [...new Set(target.searchParams.keys())],
    idempotencyKey: "idempotency-key" in headers,
    crossOrigin: target.host !== own.host,
  };
}

/** Appends every request of `page` to `file`; `screen()` names the screen being shown. */
export function record(page, { origin, file, screen }) {
  const write = (seen) => appendFileSync(file, `${JSON.stringify(entry(screen(), origin, seen))}\n`);
  page.on("request", (request) => {
    const form = request.resourceType() === "document" && request.method() !== "GET";
    write({ url: request.url(), method: request.method(), type: form ? "fetch" : request.resourceType(), headers: request.headers() });
  });
  page.on("websocket", (socket) => write({ url: socket.url(), method: "GET", type: "websocket" }));
}
