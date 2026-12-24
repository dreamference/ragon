// The handoff against a real `ragon app-server`, its model a stub on the loopback. Runs where
// RAGON_APP_SERVER names the binary: the rollout format and what the server accepts are its own.
// Skipped without it, unless RAGON_REQUIRE_REAL=1 (the Linux desktop job of release-build.yml).
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { afterEach, describe, expect, it } from "vitest";
import { gitEnv } from "./git";
import { receive, send } from "./handoff";
import { requireReal } from "./real-ragon";

const binary = process.env.RAGON_APP_SERVER;
if (!binary && requireReal()) throw new Error("RAGON_REQUIRE_REAL=1 but RAGON_APP_SERVER names no ragon");
const cleanup: (() => void)[] = [];
afterEach(() => {
  for (const undo of cleanup.splice(0).reverse()) undo();
});

/** A Responses API that answers "Echo: <the last user message>" and keeps what each request carried.
 * The app-server also sends requests of its own in the background, at any time: `carrying` finds
 * the turn's request by the prompt it ends on, never by its place in the list. */
async function model() {
  const requests: { said: string | undefined; body: string }[] = [];
  const server = http.createServer((request, response) => {
    let body = "";
    request.on("data", (chunk) => (body += chunk));
    request.on("end", () => {
      if (request.url?.endsWith("/models")) {
        response.writeHead(200, { "content-type": "application/json" });
        response.end(JSON.stringify({ object: "list", data: [{ id: "stub", object: "model", max_model_len: 131072 }] }));
        return;
      }
      if (!request.url?.endsWith("/responses")) {
        response.writeHead(404).end();
        return;
      }
      const input = (JSON.parse(body) as { input: { role?: string; content?: { text?: string }[] }[] }).input;
      const said = input.filter((item) => item.role === "user").at(-1)?.content?.at(-1)?.text;
      requests.push({ said, body });
      const n = requests.length;
      const item = { type: "message", role: "assistant", id: "msg_" + n, content: [{ type: "output_text", text: "Echo: " + said?.slice(0, 80) }] };
      const events = [
        { type: "response.created", response: { id: "resp_" + n } },
        { type: "response.output_item.done", output_index: 0, item },
        { type: "response.completed", response: { id: "resp_" + n, usage: { input_tokens: 1, output_tokens: 1, total_tokens: 2 } } },
      ];
      response.writeHead(200, { "content-type": "text/event-stream" });
      response.end(events.map((event) => "event: " + event.type + "\ndata: " + JSON.stringify(event) + "\n\n").join(""));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  cleanup.push(() => server.close());
  const carrying = (prompt: string): string => {
    const found = requests.filter((request) => request.said === prompt).at(-1);
    if (!found) throw new Error(`no request ends on the prompt "${prompt}"`);
    return found.body;
  };
  return { port: (server.address() as { port: number }).port, carrying };
}

async function computer(root: string, name: string, port: number) {
  const home = path.join(root, "home-" + name);
  const codexHome = path.join(home, ".ragon");
  fs.mkdirSync(codexHome, { recursive: true });
  fs.writeFileSync(path.join(codexHome, "config.toml"), [
    'model = "stub"', 'model_provider = "stub"',
    "[model_providers.stub]", 'name = "stub"', `base_url = "http://127.0.0.1:${port}/v1"`, 'wire_api = "responses"',
    "[features]", "remote_sessions = true", "",
  ].join("\n"));
  const child = spawn(binary!, ["app-server"], {
    cwd: home,
    env: { PATH: process.env.PATH, HOME: home, CODEX_HOME: codexHome, DREAMFERENCE_VLLM_HOST: `127.0.0.1:${port}` },
    stdio: ["pipe", "pipe", "ignore"],
  });
  cleanup.push(() => child.kill("SIGKILL"));
  const replies = new Map<number, (reply: unknown) => void>();
  const notifications: { method: string; params: { threadId?: string } }[] = [];
  createInterface({ input: child.stdout }).on("line", (line) => {
    const message = JSON.parse(line) as { id?: number; method?: string; params: { threadId?: string } };
    if (message.method === undefined) replies.get(message.id!)?.(message);
    else notifications.push({ method: message.method, params: message.params });
  });
  let next = 0;
  const request = (method: string, params: unknown) => new Promise<unknown>((resolve) => {
    const id = ++next;
    replies.set(id, resolve);
    child.stdin.write(JSON.stringify({ id, method, params }) + "\n");
  });
  const ok = async <T>(method: string, params: unknown): Promise<T> => {
    const reply = (await request(method, params)) as { result?: T; error?: unknown };
    if (reply.result === undefined) throw new Error(method + ": " + JSON.stringify(reply.error));
    return reply.result;
  };
  await ok("initialize", { clientInfo: { name: "handoff-test", version: "1" }, capabilities: { experimentalApi: true } });
  child.stdin.write(JSON.stringify({ method: "initialized" }) + "\n");
  const turn = async (threadId: string, text: string) => {
    const done = () => notifications.filter((n) => n.method === "turn/completed" && n.params.threadId === threadId).length;
    const before = done();
    await ok("turn/start", { threadId, input: [{ type: "text", text }] });
    while (done() === before) await new Promise((resolve) => setTimeout(resolve, 20));
  };
  const said = async (threadId: string) => {
    const { thread } = await ok<{ thread: { historyMode: string; turns: { items: { type: string; content?: { text?: string }[] }[] }[] } }>(
      "thread/read", { threadId, includeTurns: true });
    expect(thread.historyMode).toBe("paginated");
    return thread.turns.flatMap((t) => t.items.filter((i) => i.type === "userMessage").map((i) => i.content![0].text));
  };
  return { codexHome, request, ok, turn, said };
}

function checkouts(root: string) {
  const git = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, env: gitEnv(), stdio: "pipe" });
  const seed = path.join(root, "origin");
  fs.mkdirSync(seed);
  git(seed, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(seed, "code.txt"), "original\n");
  git(seed, "add", ".");
  git(seed, "-c", "user.name=Handoff Test", "-c", "user.email=handoff@example.invalid", "commit", "-qm", "Initial project");
  return ["a", "b"].map((name) => {
    git(root, "clone", "-q", "--no-local", seed, name);
    const checkout = path.join(root, name);
    git(checkout, "config", "user.name", "Handoff Test");
    git(checkout, "config", "user.email", "handoff@example.invalid");
    return checkout;
  });
}

describe.skipIf(!binary)("handoff against a real ragon app-server", () => {
  it("carries a paginated chat and its fork A -> B -> turn -> B -> A", async () => {
    const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-handoff-server-")));
    cleanup.push(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }));
    const [a, b] = checkouts(root);
    const stub = await model();
    const A = await computer(root, "a", stub.port);
    const B = await computer(root, "b", stub.port);
    const started = await A.ok<{ thread: { id: string } }>("thread/start", { cwd: a });
    await A.turn(started.thread.id, "first prompt");
    // A fork keeps only a reference to its parent's records: the handoff must carry them too.
    const fork = await A.ok<{ thread: { id: string } }>("thread/fork", { threadId: started.thread.id, excludeTurns: true });
    await A.turn(fork.thread.id, "after the fork");

    const file = path.join(root, "chat.ragon-handoff");
    await send(A.codexHome, A.request, fork.thread.id, a, file);
    const onB = await receive(B.codexHome, B.request, b, file);
    expect(await B.said(onB)).toEqual(["first prompt", "after the fork"]);
    await B.turn(onB, "on the second computer");
    const onSecond = stub.carrying("on the second computer");
    expect(onSecond).toContain("first prompt");
    expect(onSecond).toContain("Echo: after the fork");

    const forkOnB = await B.ok<{ thread: { id: string } }>("thread/fork", { threadId: onB, excludeTurns: true });
    await B.turn(forkOnB.thread.id, "forked there too");
    const back = path.join(root, "back.ragon-handoff");
    await send(B.codexHome, B.request, forkOnB.thread.id, b, back);
    const onA = await receive(A.codexHome, A.request, a, back);
    const all = ["first prompt", "after the fork", "on the second computer", "forked there too"];
    expect(await A.said(onA)).toEqual(all);
    await A.turn(onA, "home again");
    expect(await A.said(onA)).toEqual([...all, "home again"]);
    const homeAgain = stub.carrying("home again");
    for (const text of all) expect(homeAgain).toContain(text);
  }, 120_000);
});
