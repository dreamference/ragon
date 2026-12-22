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
  versionRequests: string[];
  close(): Promise<void>;
}

const sse = (events: { type: string }[]): string => events.map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join("");

type Output = Record<string, unknown> & { type: string };

export async function startStub(answer: string | ((body: Record<string, unknown>) => Output), version?: string): Promise<Stub> {
  const requests: Record<string, unknown>[] = [];
  const versionRequests: string[] = [];
  const server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("end", () => {
      const path = (req.url ?? "").split("?")[0].replace(/\/$/, "");
      if (req.method === "GET" && path === "/ragon/v1/version") {
        versionRequests.push(path);
        const body = JSON.stringify({ version: version ?? null });
        res.writeHead(200, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) });
        res.end(body);
      } else if (req.method === "GET" && path === "/v1/models") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ object: "list", data: [{ id: "stub-model", object: "model", owned_by: "ci", max_model_len: 32768 }] }));
      } else if (req.method === "POST" && path === "/v1/responses") {
        try {
          requests.push(JSON.parse(Buffer.concat(chunks).toString("utf8")));
        } catch {
          requests.push({});
        }
        const body = requests.at(-1) ?? {};
        const item = typeof answer === "function"
          ? answer(body)
          : { type: "message", role: "assistant", id: "msg-1", content: [{ type: "output_text", text: answer }] };
        const usage = { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 };
        res.writeHead(200, { "Content-Type": "text/event-stream" });
        res.end(
          sse([
            { type: "response.created", response: { id: "resp-1" } } as never,
            { type: "response.output_item.done", item } as never,
            { type: "response.completed", response: { id: "resp-1", usage } } as never,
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
  return { url: `http://127.0.0.1:${port}`, requests, versionRequests, close: () => new Promise((resolve) => server.close(() => resolve())) };
}
