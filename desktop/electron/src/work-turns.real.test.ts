// Work turns that go wrong or ask something, through the app's own server class, a real `ragon app-server`
// and the page's own state (ui/src/store.ts). Only the model is a stand-in. The other tests of these paths
// hand the page messages written by hand, so a change in what the server really says goes unseen there.
// No test here is about the sandbox, which not every build machine lets a process make: commands run without it.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { patchItem, shellCallItem, startStub, type Stub } from "../e2e/real-stub";
import { Asked } from "../../ui/src/approval-scope";
import { initialState, reduce, type WorkState } from "../../ui/src/store";
import { listSnapshots, undo } from "./desk-undo";
import { realRagon, withCleanHome } from "./real-ragon";
import { AppServer } from "./server";
import { create } from "./worktree";

const ragon = realRagon();
const CLIENT = { clientInfo: { name: "work-turns-test", title: null, version: "0" }, capabilities: { experimentalApi: true, requestAttestation: false } };
const LIMIT = { timeout: 90_000 };

interface Message {
  id?: number | string;
  method?: string;
  params?: Record<string, unknown>;
  result?: Record<string, unknown>;
  error?: unknown;
}

/** One window of the app: the app's server class, and the page's state fed with what that hands over. */
class Window {
  state: WorkState = initialState;
  readonly methods: string[] = [];
  readonly requests: Message[] = [];
  /** What the page keeps to say what an approval card showed (ui/src/App.tsx, `answer`). */
  private readonly asked = new Asked();
  private readonly answers = new Map<number, (answer: Message) => void>();
  private ids = 0;
  private said = "";
  readonly server = new AppServer(null, {
    deliver: ({ channel, payload }) => {
      if (channel === "work://stderr") this.said += `${payload}\n`;
      if (channel === "work://exit") this.state = reduce(this.state, { type: "server", status: "exited" });
      if (channel !== "work://message") return;
      const message = payload as Message;
      this.asked.take(message);
      if (message.method === undefined) return this.answers.get(message.id as number)?.(message);
      this.methods.push(message.method);
      if (message.id === undefined) this.state = reduce(this.state, { type: "notification", notification: message as never });
      else {
        this.requests.push(message);
        this.state = reduce(this.state, { type: "serverRequest", request: message as never });
      }
    },
    busyChanged: () => {},
  });

  async ask(method: string, params: object): Promise<Record<string, unknown>> {
    const id = ++this.ids;
    const answered = new Promise<Message>((resolve) => this.answers.set(id, resolve));
    await this.server.send({ id, method, params });
    let timer: NodeJS.Timeout | undefined;
    const late = new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${method} was not answered: ${this.said.slice(-2000)}`)), 30_000);
    });
    const answer = await Promise.race([answered, late]).finally(() => clearTimeout(timer));
    if (answer.error) throw new Error(`${method}: ${JSON.stringify(answer.error)}`);
    return answer.result!;
  }

  async open(): Promise<this> {
    this.server.start();
    await this.ask("initialize", CLIENT);
    await this.server.send({ method: "initialized" });
    return this;
  }

  /** A new thread in `cwd`, shown by the page. */
  async thread(cwd: string, params: object = {}): Promise<string> {
    const { thread } = await this.ask("thread/start", { cwd, model: "stub-model", ...params });
    this.state = reduce(this.state, { type: "opened", thread: thread as never });
    return (thread as { id: string }).id;
  }

  async say(threadId: string, text: string): Promise<void> {
    await this.ask("turn/start", { threadId, input: [{ type: "text", text, text_elements: [] }] });
  }

  /** Answers a request as the page does: with what its card showed. */
  async answer(request: Message, result: object): Promise<void> {
    await this.server.send({ id: request.id, result, seen: this.asked.seen(request.id) });
  }

  turn(threadId: string) {
    return this.state.threads[threadId]?.turns.at(-1);
  }

  /** Waits for the page to show the thread's last turn ended, however it ended. */
  async ended(threadId: string) {
    await expect.poll(() => this.turn(threadId) && this.turn(threadId)!.status !== "inProgress" && !this.state.threads[threadId].activeTurnId, LIMIT).toBe(true);
    return this.turn(threadId)!;
  }

  async request(method: string): Promise<Message> {
    await expect.poll(() => this.requests.some((request) => request.method === method), LIMIT).toBe(true);
    return this.requests.find((request) => request.method === method)!;
  }
}

describe.skipIf(!ragon || process.platform !== "linux")("Work turns against a real ragon app-server", () => {
  const closing: (() => unknown)[] = [];
  afterEach(async () => {
    for (const close of closing.splice(0).reverse()) await close();
  });

  async function model(responder: Parameters<typeof startStub>[0]): Promise<Stub> {
    const stub = await startStub(responder, "ragon-engine");
    closing.push(() => stub.close());
    return stub;
  }

  /** A scratch home whose app talks to the node at `url`, with a project folder in it. */
  async function inHome(url: string, config: string, body: (project: string, window: () => Promise<Window>, home: string) => Promise<void>): Promise<void> {
    const saved = [process.env.RAGON_BIN, process.env.DREAMFERENCE_VLLM_HOST];
    await withCleanHome(async (home) => {
      process.env.RAGON_BIN = ragon!;
      process.env.DREAMFERENCE_VLLM_HOST = url;
      fs.writeFileSync(path.join(process.env.CODEX_HOME!, "config.toml"), config);
      const project = path.join(home, "project");
      fs.mkdirSync(project);
      const windows: Window[] = [];
      try {
        await body(project, async () => {
          const window = new Window();
          windows.push(window);
          return window.open();
        }, home);
      } finally {
        for (const window of windows) {
          await window.server.stop();
          await window.server.allStopped();
        }
        for (const [at, name] of ["RAGON_BIN", "DREAMFERENCE_VLLM_HOST"].entries()) {
          if (saved[at] === undefined) delete process.env[name];
          else process.env[name] = saved[at];
        }
      }
    });
  }

  it("shows a turn whose model server refuses it as failed, with the server's reason", { timeout: 180_000 }, async () => {
    const node = await model("unused");
    const broken = await refusingNode(node.url);
    closing.push(() => broken.close());
    await inHome(broken.url, "", async (project, open) => {
      const window = await open();
      const threadId = await window.thread(project);
      await window.say(threadId, "hello");
      const turn = await window.ended(threadId);
      expect(turn.status).toBe("failed");
      expect(JSON.stringify(turn.error)).toContain("the weights are gone");
    });
  });

  it("ends the turn on the page when the app-server dies during it, and reads the thread again after a restart", { timeout: 180_000 }, async () => {
    let answer: (text: string) => void = () => {};
    const held = new Promise<string>((resolve) => { answer = resolve; });
    closing.push(() => answer("too late"));
    const node = await model(() => held);
    await inHome(node.url, "", async (project, open) => {
      const window = await open();
      const threadId = await window.thread(project);
      await window.say(threadId, "hello");
      await expect.poll(() => node.requests.length, LIMIT).toBeGreaterThan(0);
      expect(window.state.threads[threadId].activeTurnId).not.toBeNull();

      process.kill((window.server as unknown as { child: { pid: number } }).child.pid, "SIGKILL");
      await expect.poll(() => window.server.running, LIMIT).toBe(false);
      expect(window.state.threads[threadId].activeTurnId).toBeNull();

      answer("too late");
      const again = await open();
      const { thread } = await again.ask("thread/resume", { threadId });
      again.state = reduce(again.state, { type: "opened", thread: thread as never });
      expect(again.state.threads[threadId].activeTurnId).toBeNull();
      expect(again.turn(threadId)!.status).toBe("interrupted");
      expect(JSON.stringify(again.turn(threadId)!.items)).toContain("hello");
    });
  });

  it("writes a file the user allows and not one the user declines", { timeout: 180_000 }, async () => {
    const node = await model((request) => {
      const text = JSON.stringify((request.input as unknown[]).at(-1));
      if (text.includes("call_output")) return "done";
      const name = text.includes("refused") ? "refused.txt" : "allowed.txt";
      return patchItem(`call-${name}`, [`*** Add File: ${name}`, "+written"]);
    });
    await inHome(node.url, "", async (project, open) => {
      const window = await open();
      const threadId = await window.thread(project, { approvalPolicy: "untrusted", sandbox: "danger-full-access" });
      for (const [name, decision] of [["allowed", "accept"], ["refused", "decline"]] as const) {
        window.requests.length = 0;
        await window.say(threadId, `write ${name}`);
        const request = await window.request("item/fileChange/requestApproval");
        expect(window.state.requests.map((pending) => pending.id)).toContain(request.id);
        expect(fs.existsSync(path.join(project, `${name}.txt`))).toBe(false);
        await window.answer(request, { decision });
        expect((await window.ended(threadId)).status).toBe("completed");
        expect(window.state.requests).toEqual([]);
      }
      expect(fs.readFileSync(path.join(project, "allowed.txt"), "utf8")).toBe("written\n");
      expect(fs.existsSync(path.join(project, "refused.txt"))).toBe(false);
    });
  });

  it("drops an approval that was open when the app was closed, and never runs its command", { timeout: 180_000 }, async () => {
    const node = await model((request) => {
      const latest = JSON.stringify((request.input as unknown[]).at(-1));
      if (latest.includes("continue after restart")) return "ready again";
      return shellCallItem(request, { command: "touch ran.txt", sandboxPermissions: "require_escalated", justification: "to test" }) ?? "done";
    });
    await inHome(node.url, "", async (project, open) => {
      const window = await open();
      const threadId = await window.thread(project, { approvalPolicy: "on-request" });
      await window.say(threadId, "make the file");
      await window.request("item/commandExecution/requestApproval");
      expect(window.state.requests).toHaveLength(1);
      await window.server.stop();
      await window.server.allStopped();

      const again = await open();
      const { thread } = await again.ask("thread/resume", { threadId });
      again.state = reduce(again.state, { type: "opened", thread: thread as never });
      expect(again.state.threads[threadId].activeTurnId).toBeNull();
      expect(again.turn(threadId)!.status).toBe("interrupted");
      const interruptedId = again.turn(threadId)!.id;
      await again.say(threadId, "continue after restart");
      await expect.poll(() => again.turn(threadId)?.id ?? interruptedId, LIMIT).not.toBe(interruptedId);
      const next = await again.ended(threadId);
      expect(next.status).toBe("completed");
      expect(JSON.stringify(next.items)).toContain("ready again");
      expect(again.requests).toEqual([]);
      expect(again.state.requests).toEqual([]);
      expect(fs.existsSync(path.join(project, "ran.txt"))).toBe(false);
    });
  });

  it("runs a worktree thread's commands in its worktree and leaves the project alone", { timeout: 180_000 }, async () => {
    const node = await model((request) => shellCallItem(request, { command: "pwd > where.txt" }) ?? "done");
    await inHome(node.url, "", async (project, open, home) => {
      const git = (...args: string[]) => execFileSync("git", ["-C", project, "-c", "user.name=t", "-c", "user.email=t@example.invalid", ...args], { encoding: "utf8" });
      git("init", "-q");
      fs.writeFileSync(path.join(project, "kept.txt"), "kept\n");
      git("add", "kept.txt");
      git("commit", "-qm", "start");
      const made = await create({ sourceCwd: project, base: null, withChanges: false, worktreeRoot: path.join(home, "worktrees") });

      const window = await open();
      const threadId = await window.thread(made.cwd, { approvalPolicy: "never", sandbox: "danger-full-access" });
      await window.say(threadId, "where are you");
      expect((await window.ended(threadId)).status).toBe("completed");
      expect(fs.readFileSync(path.join(made.cwd, "where.txt"), "utf8").trim()).toBe(fs.realpathSync(made.cwd));
      expect(made.cwd).not.toBe(project);
      expect(git("status", "--porcelain", "--untracked-files=all")).toBe("");
    });
  });

  it("undoes a desk task's change with the real `ragon desk undo`", { timeout: 180_000 }, async () => {
    const node = await model((request) => shellCallItem(request, { command: "printf 'after\\n' > note.txt" }) ?? "done");
    await inHome(node.url, "[features]\ndesk_work = true\n", async (project, open, home) => {
      const note = path.join(project, "note.txt");
      fs.writeFileSync(note, "before\n");
      const window = await open();
      const threadId = await window.thread(project, { approvalPolicy: "never", sandbox: "danger-full-access" });
      await window.say(threadId, "change the note");
      expect((await window.ended(threadId)).status).toBe("completed");
      expect(fs.readFileSync(note, "utf8")).toBe("after\n");

      const snapshots = await listSnapshots(ragon!, project, home);
      expect(snapshots.map((snapshot) => snapshot.task_id)).toContain(threadId);
      await undo(ragon!, project, threadId, "change", home);
      expect(fs.readFileSync(note, "utf8")).toBe("before\n");
    });
  });
});

/** The node at `upstream`, except that its model refuses every request. */
async function refusingNode(upstream: string): Promise<{ url: string; close(): Promise<void> }> {
  const server = http.createServer((req, res) => {
    req.resume();
    req.on("end", async () => {
      if (req.method === "POST") {
        res.writeHead(400, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ error: { message: "the weights are gone", type: "invalid_request_error" } }));
        return;
      }
      const answer = await fetch(`${upstream}${req.url}`);
      res.writeHead(answer.status, { "Content-Type": "application/json" });
      res.end(await answer.text());
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    close: () => new Promise((resolve) => server.close(() => resolve())),
  };
}
