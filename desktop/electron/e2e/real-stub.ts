// A model server for the real-app specs (real-app.e2e.ts, real-gate-approval.e2e.ts): `GET /v1/models`
// names one model, `POST /v1/responses` streams one assistant message (or a scripted response item,
// such as a shell tool call) and completes, and every request body is kept so a spec can see what
// the real `ragon app-server` sent. That wire is the one of .github/scripts/stub_model_server.py; on
// top of it, `GET /ragon/v1/info` says a node without accounts, which the app reads before it sends.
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

/** What the model answers a request with: a message's text, or a whole output item (a tool call). A promise keeps the turn running until it resolves. */
export type StubResponder = (request: Record<string, unknown>, index: number) => string | Record<string, unknown> | Promise<string | Record<string, unknown>>;

export interface ShellCallOption {
  command: string;
  sandboxPermissions?: "use_default" | "require_escalated";
  justification?: string;
}

/** True when the latest turn in `request.input` (after the last user message) already carries a tool call's output. */
export function hasCallOutput(request: Record<string, unknown>): boolean {
  const items = request.input;
  if (!Array.isArray(items)) return false;
  let lastUser = -1;
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    if (typeof item === "object" && item !== null && (item as { role?: unknown }).role === "user") {
      lastUser = i;
    }
  }
  return items
    .slice(lastUser + 1)
    .some((item) => typeof item === "object" && item !== null && typeof (item as { type?: unknown }).type === "string" && (item as { type: string }).type.endsWith("call_output"));
}

/** An assistant message item for `response.output_item.done`. */
export function messageItem(text: string, id = "msg-1"): Record<string, unknown> {
  return { type: "message", role: "assistant", id, content: [{ type: "output_text", text }] };
}

/**
 * A function call of whichever shell tool `request.tools` offers (`exec_command`, `shell_command`,
 * or `shell` on Windows), or null when none is offered or a call output has already been returned.
 */
export function shellCallItem(request: Record<string, unknown>, option: ShellCallOption): Record<string, unknown> | null {
  if (hasCallOutput(request)) return null;
  const tools = Array.isArray(request.tools) ? request.tools : [];
  const names = new Set(
    tools
      .filter((tool): tool is { name?: unknown } => typeof tool === "object" && tool !== null)
      .map((tool) => tool.name)
      .filter((name): name is string => typeof name === "string"),
  );
  const extra: Record<string, unknown> = {};
  if (option.sandboxPermissions) extra.sandbox_permissions = option.sandboxPermissions;
  if (option.justification) extra.justification = option.justification;
  let name: string;
  let args: Record<string, unknown>;
  if (names.has("exec_command")) {
    name = "exec_command";
    args = { cmd: option.command, ...extra };
  } else if (names.has("shell_command")) {
    name = "shell_command";
    args = { command: option.command, ...extra };
  } else if (names.has("shell")) {
    name = "shell";
    args = { command: ["powershell.exe", "-NoProfile", "-Command", option.command], ...extra };
  } else {
    return null;
  }
  return { type: "function_call", id: "fc-1", call_id: "call-1", name, arguments: JSON.stringify(args) };
}

const sse = (events: { type: string }[]): string => events.map((event) => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join("");

/** The text of every user message in a request, oldest first. */
export function userTexts(request: Record<string, unknown>): string[] {
  const input = (request.input ?? []) as { role?: string; content?: { text?: string }[] }[];
  return input.filter((item) => item.role === "user").map((item) => (item.content ?? []).map((part) => part.text ?? "").join(""));
}

/** The last output a tool call of this turn gave back, as text ("" before one did). */
export function lastCallOutput(request: Record<string, unknown>): string {
  if (!hasCallOutput(request)) return "";
  const { output } = (request.input as { type?: string; output?: unknown }[]).filter((item) => item.type?.endsWith("call_output")).at(-1)!;
  return typeof output === "string" ? output : ((output as { text?: string }[] | null) ?? []).map((part) => part.text ?? "").join("");
}

/** An `apply_patch` call; `ragon` offers the tool to a server that says `owned_by: "ragon-engine"` (`startStub`). */
export function patchItem(callId: string, body: string[]): Record<string, unknown> {
  return { type: "custom_tool_call", call_id: callId, name: "apply_patch", input: ["*** Begin Patch", ...body, "*** End Patch", ""].join("\n") };
}

/** `endsAfterMs` holds each turn open that long after its answer is out. */
export async function startStub(answer: string | StubResponder, ownedBy = "ci", version?: string, model = "stub-model", endsAfterMs = 0): Promise<Stub> {
  const requests: Record<string, unknown>[] = [];
  const responder: StubResponder = typeof answer === "function" ? answer : () => answer;
  const versionRequests: string[] = [];
  let callCount = 0;
  const server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("end", async () => {
      const path = (req.url ?? "").split("?")[0].replace(/\/$/, "");
      if (req.method === "GET" && path === "/ragon/v1/version") {
        versionRequests.push(path);
        const body = JSON.stringify({ version: version ?? null });
        res.writeHead(200, { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(body) });
        res.end(body);
      } else if (req.method === "GET" && path === "/ragon/v1/info") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ node_id: process.env.RAGON_E2E_STUB_NODE ?? "stub-node", accounts: false }));
      } else if (req.method === "GET" && path === "/v1/models") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ object: "list", data: [{ id: model, object: "model", owned_by: ownedBy, max_model_len: 32768 }] }));
      } else if (req.method === "POST" && path === "/v1/responses") {
        let request: Record<string, unknown> = {};
        try {
          request = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
        } catch {
          request = {};
        }
        const index = requests.length;
        requests.push(request);
        const reply = await responder(request, index);
        const rawItem = typeof reply === "string" ? messageItem(reply) : reply;
        const item =
          rawItem.type === "function_call"
            ? { ...rawItem, id: `fc-${++callCount}`, call_id: `call-${callCount}` }
            : rawItem.type === "message"
              ? { ...rawItem, id: `msg-${index + 1}` }
              : rawItem;
        const usage = { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 };
        res.writeHead(200, { "Content-Type": "text/event-stream" });
        res.write(
          sse([
            { type: "response.created", response: { id: `resp-${index + 1}` } } as never,
            { type: "response.output_item.done", item } as never,
          ]),
        );
        if (endsAfterMs) await new Promise((resolve) => setTimeout(resolve, endsAfterMs));
        res.end(sse([{ type: "response.completed", response: { id: `resp-${index + 1}`, usage } } as never]));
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
