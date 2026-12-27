// Several live `ragon app-server` of the REAL launcher in one home (tracker #4235), started as the
// desktop app and the editor start theirs: `@Browser` in a new chat of a window turns the browser on
// for that chat, whichever other servers start or end beside it. What counts is what the model is
// offered: the tools in the request the stand-in model server gets.
// Skipped where there is no `ragon` (RAGON_REAL_BIN or PATH), unless RAGON_REQUIRE_REAL=1.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { startStub, type Stub } from "../e2e/real-stub";
import { ChildProcess } from "../../shared/server";
import { browserStatusIn } from "./ask";
import { realRagon, withCleanHome } from "./real-ragon";
import { AppServer } from "./server";

const ragon = realRagon();
// Where no browser can be driven nothing is offered (#2857).
const DRIVES = process.platform !== "win32";
const CLIENT = { clientInfo: { name: "browser-servers-test", title: null, version: "0" }, capabilities: { experimentalApi: true, requestAttestation: false } };

/** Runs a command as process 1 of a new process namespace; not every Linux lets a user make one. */
const NAMESPACE = ["--user", "--map-root-user", "--pid", "--fork", "--mount-proc", "--kill-child"];
const NAMESPACES = process.platform === "linux" && spawnSync("unshare", [...NAMESPACE, "true"]).status === 0;

type Answer = { id?: unknown; result?: { exitCode?: number; thread?: { id?: string } }; error?: unknown };

/** The desktop app's side of one window: the app's own server class, and the messages it hands to the page. */
class Window {
  private readonly answers = new Map<number, (answer: Answer) => void>();
  private ids = 0;
  private said = "";
  private ended: () => void = () => {};
  private readonly end = new Promise<void>((resolve) => { this.ended = resolve; });
  readonly server = new AppServer(null, {
    deliver: ({ channel, payload }) => {
      if (channel === "work://stderr") this.said += `${payload}\n`;
      if (channel === "work://exit") this.ended();
      if (channel === "work://message") this.answers.get((payload as Answer).id as number)?.(payload as Answer);
    },
    busyChanged: () => {},
  });

  async ask(method: string, params: object): Promise<Answer> {
    const id = ++this.ids;
    const answered = new Promise<Answer>((resolve) => this.answers.set(id, resolve));
    await this.server.send({ id, method, params });
    const answer = await Promise.race([answered, this.end.then(() => { throw new Error(`${method}: the server ended: ${this.said.slice(-2000)}`); })]);
    if (answer.error) throw new Error(`${method}: ${JSON.stringify(answer.error)}`);
    return answer;
  }

  async open(): Promise<this> {
    this.server.start();
    await this.ask("initialize", CLIENT);
    await this.server.send({ method: "initialized" });
    return this;
  }

  async close(): Promise<void> {
    if (!this.server.running) return;
    this.server.stop();
    await this.end;
  }

  /** Starts a chat in `cwd` as Work does for a first message that names the browser, and says `text` in it. */
  async newChat(cwd: string, text: string): Promise<string> {
    const started = await this.ask("thread/start", { cwd, model: "stub-model", browserUse: true });
    const threadId = started.result!.thread!.id!;
    await this.ask("turn/start", { threadId, input: [{ type: "text", text, text_elements: [] }] });
    return threadId;
  }
}

describe.skipIf(!ragon)("the browser mention with several app-servers in one home", () => {
  let node: Stub;
  let closing: (() => unknown)[] = [];
  beforeEach(async () => {
    node = await startStub("pong");
  });
  afterEach(() => node.close());

  /** A scratch home with browser use off in the user's settings, and a Work folder in it. */
  async function inHome(composer: boolean, body: (work: string) => Promise<void>): Promise<void> {
    const saved = [process.env.RAGON_BIN, process.env.DREAMFERENCE_VLLM_HOST];
    await withCleanHome(async (home) => {
      process.env.RAGON_BIN = ragon!;
      process.env.DREAMFERENCE_VLLM_HOST = node.url;
      fs.writeFileSync(path.join(process.env.CODEX_HOME!, "config.toml"), `[features]\nbrowser_use = false\nbrowser_composer = ${composer}\n`);
      const work = path.join(home, "work");
      fs.mkdirSync(work);
      closing = [];
      try {
        // The home's first server makes its state files; two that do so at the same moment can fail for that alone.
        await (await desktop()).close();
        await body(work);
      } finally {
        for (const close of closing) await close();
        for (const [at, name] of ["RAGON_BIN", "DREAMFERENCE_VLLM_HOST"].entries()) {
          if (saved[at] === undefined) delete process.env[name];
          else process.env[name] = saved[at];
        }
      }
    });
  }

  const desktop = (): Promise<Window> => {
    const window = new Window();
    closing.push(() => window.close());
    return window.open();
  };

  /** The editor's server, with the extension's arguments (`APP_SERVER_ARGS`, ide/vscode/src/node.ts); resolves once it has answered. */
  const editor = (): Promise<() => void> => new Promise((resolve, reject) => {
    const child = new ChildProcess(
      { file: ragon!, args: ["-c", "features.code_mode_host=true", "app-server"], env: process.env },
      {
        line: (line) => {
          if (line.startsWith("{") && (JSON.parse(line) as Answer).id === 1) resolve(() => child.stop());
        },
        stderr: () => {},
        exit: (code) => reject(new Error(`the editor's server ended (${code})`)),
      },
    );
    closing.push(() => child.stop());
    child.start();
    child.write({ id: 1, method: "initialize", params: CLIENT });
  });

  /** Whether the model is offered the browser's tools in a new chat of `window` that names the browser. */
  async function offered(window: Window, work: string, text: string): Promise<boolean> {
    const thread = await window.newChat(work, text);
    const request = () => node.requests.find((body) => JSON.stringify((body.input as unknown[] | undefined)?.at(-1) ?? "").includes(text) && Array.isArray(body.tools) && body.tools.length > 0);
    await expect.poll(() => request() !== undefined, { timeout: 60_000 }).toBe(true);
    const has = (request()!.tools as { name?: string }[]).some((tool) => tool.name === "browser_open");
    expect(window.server.browserStatus().chats.includes(thread), "what the window is told of this chat").toBe(has);
    return has;
  }

  it("keeps the window identity through startup and out of child processes", () => inHome(true, async (work) => {
    const home = process.env.CODEX_HOME!;
    fs.writeFileSync(path.join(home, ".env"), [
      `RAGON_APP_SERVER_INSTANCE=${"a".repeat(32)}`,
      `CODEX_RAGON_APP_SERVER_INSTANCE=${"b".repeat(32)}`,
    ].join("\n"));
    const window = await desktop();
    expect(await offered(window, work, "@Browser after startup")).toBe(DRIVES);
    const child = await window.ask("command/exec", {
      cwd: work,
      command: [process.execPath, "-e", "process.exit(process.env.CODEX_RAGON_APP_SERVER_INSTANCE === undefined ? 0 : 1)"],
    });
    expect(child.result?.exitCode).toBe(0);
    if (!DRIVES) {
      const dir = path.join(home, "browser");
      expect(fs.existsSync(dir) ? fs.readdirSync(dir).filter((name) => name.startsWith("app-server.")) : []).toEqual([]);
    }
  }), 180_000);

  it("stays with the first window when an editor starts a server after it", () => inHome(true, async (work) => {
    const first = await desktop();
    await editor();
    expect(await offered(first, work, "@Browser first window")).toBe(DRIVES);
  }), 180_000);

  it("stays with the second window when the first one ends", () => inHome(true, async (work) => {
    const first = await desktop();
    const second = await desktop();
    expect(await offered(first, work, "@Browser first of two")).toBe(DRIVES);
    await first.close();
    expect(await offered(second, work, "@Browser the one left")).toBe(DRIVES);
    // A server that starts now clears away what the ended one left, and nothing of the second's.
    await editor();
    expect(await offered(second, work, "@Browser after a third start")).toBe(DRIVES);
  }), 180_000);

  it.skipIf(!DRIVES)("clears a stale instance with a live window's PID and keeps the browser mention", () => inHome(true, async (work) => {
    const home = process.env.CODEX_HOME!;
    const ended = "a".repeat(32);
    fs.writeFileSync(path.join(home, ".env"), `RAGON_APP_SERVER_INSTANCE=${ended}\nCODEX_RAGON_APP_SERVER_INSTANCE=${ended}\n`);
    const window = await desktop();
    const dir = path.join(home, "browser");
    const records = fs.readdirSync(dir).filter((name) => name.startsWith("app-server."));
    expect(records).toHaveLength(1);
    const live = JSON.parse(fs.readFileSync(path.join(dir, records[0]), "utf8"));
    expect(live.instance).toMatch(/^[a-f0-9]{32}$/);
    expect(live.instance).not.toBe(ended);
    const stale = path.join(dir, `app-server.${live.pid}.${ended}.json`);
    fs.writeFileSync(stale, JSON.stringify({ ...live, instance: ended }), { flag: "wx" });

    await editor();
    expect(fs.existsSync(stale)).toBe(false);
    expect(await offered(window, work, "@Browser after same-PID cleanup")).toBe(true);
  }), 180_000);

  it("is there in both windows when both start at once", () => inHome(true, async (work) => {
    const both = await Promise.all([desktop(), desktop()]);
    for (const [at, window] of both.entries()) {
      expect(await offered(window, work, `@Browser together ${at}`), `window ${at}`).toBe(DRIVES);
    }
  }), 180_000);

  it("is gone, and not claimed, once the server's record is", () => inHome(true, async (work) => {
    const window = await desktop();
    expect(await offered(window, work, "@Browser with the record")).toBe(DRIVES);
    fs.rmSync(path.join(process.env.CODEX_HOME!, "browser"), { recursive: true, force: true });
    expect(await offered(window, work, "@Browser without it")).toBe(false);
    expect(window.server.browserStatus()).toMatchObject({ switchable: null, firstRun: null });
  }), 180_000);

  it.skipIf(!NAMESPACES)("is decided for each of two servers with the same process id", () => inHome(true, async () => {
    // Each server is process 1 of its own namespace, as in two containers that share a home (#4384).
    const home = process.env.CODEX_HOME!;
    const start = (instance: string, ...flags: string[]): Promise<() => Promise<void>> => new Promise((resolve, reject) => {
      let ended = () => {};
      const end = new Promise<void>((done) => { ended = done; });
      const child = new ChildProcess(
        { file: "unshare", args: [...NAMESPACE, ragon!, ...flags, "app-server"], env: { ...process.env, CODEX_RAGON_APP_SERVER_INSTANCE: instance } },
        {
          line: (line) => {
            if (line.startsWith("{") && (JSON.parse(line) as Answer).id === 1) resolve(async () => { child.stop(); await end; });
          },
          stderr: () => {},
          exit: (code) => { ended(); reject(new Error(`the server in a namespace ended (${code})`)); },
        },
      );
      closing.push(() => child.stop());
      child.start();
      child.write({ id: 1, method: "initialize", params: CLIENT });
    });
    const [one, other, third] = ["1", "2", "3"].map((digit) => digit.repeat(32));
    const says = (instance: string) => browserStatusIn(home, { pid: 1, instance }).switchable;
    const endOne = await start(one);
    expect(says(one)).toBe(true);
    const endOther = await start(other, "--disable", "browser_use");
    expect([says(one), says(other)], "after the second start").toEqual([true, false]);
    await endOther();
    await start(third, "--disable", "browser_use");
    expect([says(one), says(other), says(third)], "after the second ended and a third started").toEqual([true, null, false]);
    await endOne();
    expect(says(third), "after the first ended").toBe(false);
  }), 180_000);

  it("is in no window while its switch is off", () => inHome(false, async (work) => {
    const both = await Promise.all([desktop(), desktop()]);
    for (const [at, window] of both.entries()) {
      expect(await offered(window, work, `@Browser off ${at}`), `window ${at}`).toBe(false);
    }
  }), 180_000);
});
