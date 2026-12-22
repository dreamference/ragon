// A model server for the real-app specs (real-app.e2e.ts): `GET /v1/models` names one model, `POST
// /v1/responses` streams one assistant message and completes, and every request body is kept so a
// spec can see what the real `ragon app-server` sent. The same wire as .github/scripts/stub_model_server.py.
import http from "node:http";
import type { AddressInfo } from "node:net";

export interface Stub {
  /** `http://127.0.0.1:<port>`: what DREAMFERENCE_VLLM_HOST names. */
  url: string;
  /** The JSON body of each `/v1/responses` request, in order. */
  requests: Record<string, unknown>[];
  close(): Promise<void>;
}

const sse = (events: { type: string }[]): string => events.map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join("");

export async function startStub(answer: string | ((body: Record<string, unknown>) => string | Record<string, unknown>)): Promise<Stub> {
  const message = (text: string, id: number) => ({ type: "message", role: "assistant", id: `msg-${id}`, content: [{ type: "output_text", text }] });
  const requests: Record<string, unknown>[] = [];
  const server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("end", () => {
      const path = (req.url ?? "").split("?")[0].replace(/\/$/, "");
      if (req.method === "GET" && path === "/v1/models") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ object: "list", data: [{ id: "stub-model", object: "model", owned_by: "ci", max_model_len: 32768 }] }));
      } else if (req.method === "POST" && path === "/v1/responses") {
        let body: Record<string, unknown> = {};
        try {
          body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
        } catch {
          // Kept as an empty body: the spec sees that a request came.
        }
        requests.push(body);
        const id = requests.length;
        const usage = { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 };
        // A spec that needs more than a message (a tool call) answers with the whole output item.
        const reply = typeof answer === "string" ? answer : answer(body);
        const item = typeof reply === "string" ? message(reply, id) : reply;
        res.writeHead(200, { "Content-Type": "text/event-stream" });
        res.end(
          sse([
            { type: "response.created", response: { id: `resp-${id}` } } as never,
            { type: "response.output_item.done", item } as never,
            { type: "response.completed", response: { id: `resp-${id}`, usage } } as never,
          ]),
        );
      } else {
        res.writeHead(404, { "Content-Type": "application/json" });
        res.end("{}");
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as AddressInfo).port;
  return { url: `http://127.0.0.1:${port}`, requests, close: () => new Promise((resolve) => server.close(() => resolve())) };
}
