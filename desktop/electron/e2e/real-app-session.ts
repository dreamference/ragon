// What the packaged-app specs that hold a session share (real-app-*.e2e.ts): where the packaged app
// is, and starting it on a scratch profile against our model server.
import { expect, type Page } from "@playwright/test";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";
import { launchOverCdp, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";

const out = path.join(__dirname, "..", "out");

/** The packaged executable: RAGON_GATE_APP, else the Linux build `npm run package` left. */
export function packagedExe(): string {
  if (process.env.RAGON_GATE_APP) return process.env.RAGON_GATE_APP;
  const dir = (fs.existsSync(out) ? fs.readdirSync(out) : []).find((name) => name.startsWith("Ragon-linux-"));
  if (!dir) throw new Error("no packaged app: run `npm run package` first");
  return path.join(out, dir, "Ragon");
}

/** The launcher bundled with the packaged Electron executable. */
export function packagedRagon(executable = packagedExe(), platform: NodeJS.Platform = process.platform): string {
  const dir = path.dirname(executable);
  const resources = platform === "darwin" ? path.join(dir, "..", "Resources") : path.join(dir, "resources");
  return path.join(resources, platform === "win32" ? "ragon.exe" : "ragon");
}

/** The scratch profile's preferences: the first-run page (its own spec) is marked seen. */
export function welcomed(home: string): void {
  const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
  fs.mkdirSync(prefs, { recursive: true });
  fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
  fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
}

/** What the app is started with: `modelUrl` is the only model server it can reach. */
// TMPDIR: the scratch profile is in the temporary folder, and `ragon` refuses to make its sandbox helper
// under a CODEX_HOME there, so a terminal or an agent's command would fail for that reason alone.
export const appEnv = (modelUrl: string): Record<string, string> => ({ DREAMFERENCE_VLLM_HOST: modelUrl, RAGON_HIDDEN: "1", TMPDIR: "/var/tmp" });

export function startApp(modelUrl: string, prepare: (home: string) => void = welcomed): Promise<DrivenApp> {
  return launchOverCdp(packagedExe(), appEnv(modelUrl), 90_000, prepare);
}

/** Every file under `root` that holds `text`, as paths relative to it. */
export function filesHolding(root: string, text: string): string[] {
  const found: string[] = [];
  const walk = (dir: string) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile() && fs.readFileSync(full).includes(text)) found.push(path.relative(root, full));
    }
  };
  walk(root);
  return found;
}

export interface SeededChat {
  /** The checkout the chat was held in, a git repository with one commit. */
  repo: string;
  /** What the chat's first message says: its row in the sidebar. */
  title: string;
  home: string;
}

/** `welcomed`, and a git checkout for a Work chat (`openWorkChat` holds it). */
export function welcomedWithChat(home: string): SeededChat {
  welcomed(home);
  const repo = path.join(fs.realpathSync(home), "checkout");
  fs.mkdirSync(repo);
  const git = (...args: string[]) => execFileSync("git", ["-C", repo, "-c", "user.name=e2e", "-c", "user.email=e2e@example.invalid", ...args], { stdio: "ignore" });
  git("init", "-b", "main");
  fs.writeFileSync(path.join(repo, "greeting.txt"), "hello\n");
  git("add", "-A");
  git("commit", "-m", "start");
  fs.writeFileSync(path.join(home, ".ragon", "config.toml"), `[projects."${repo}"]\ntrust_level = "trusted"\n`);
  return { repo, title: "the seeded work chat", home };
}

/** One turn in `chat.repo` through the bundled app-server, as the app's own chats are made. */
export function holdTurn(modelUrl: string, chat: SeededChat): Promise<void> {
  const ragon = packagedRagon();
  const env = { ...process.env, ...homeEnv(chat.home), CODEX_HOME: path.join(chat.home, ".ragon"), ...appEnv(modelUrl) };
  const server = spawn(ragon, ["app-server"], { cwd: chat.repo, env, stdio: ["pipe", "pipe", "ignore"] });
  const send = (message: object) => server.stdin.write(`${JSON.stringify(message)}\n`);
  return new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("the seeding turn did not complete")), 120_000);
    server.once("exit", (code) => reject(new Error(`the seeding app-server exited (${code})`)));
    readline.createInterface({ input: server.stdout }).on("line", (line) => {
      const message = JSON.parse(line);
      if (message.error) reject(new Error(`the seeding app-server: ${JSON.stringify(message.error)}`));
      if (message.id === 1) {
        send({ method: "initialized" });
        send({ id: 2, method: "thread/start", params: { cwd: chat.repo } });
      }
      if (message.id === 2) send({ id: 3, method: "turn/start", params: { threadId: message.result.thread.id, input: [{ type: "text", text: chat.title }] } });
      if (message.method === "turn/completed") {
        clearTimeout(timer);
        resolve();
      }
    });
    send({ id: 1, method: "initialize", params: { clientInfo: { name: "e2e", title: null, version: "0" } } });
  }).finally(() => server.kill());
}

/** A second `ragon app-server` in the app's home, as the editor starts one beside the window; resolves, once it has answered, to what ends it. */
export function startServerBeside(home: string, modelUrl: string): Promise<() => void> {
  const ragon = packagedRagon();
  const env = { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), ...appEnv(modelUrl) };
  const server = spawn(ragon, ["-c", "features.code_mode_host=true", "app-server"], { cwd: home, env, stdio: ["pipe", "pipe", "ignore"] });
  return new Promise((resolve, reject) => {
    server.once("exit", (code) => reject(new Error(`the server beside the app exited (${code})`)));
    readline.createInterface({ input: server.stdout }).on("line", (line) => {
      if (JSON.parse(line).id === 1) resolve(() => void server.kill());
    });
    server.stdin.write(`${JSON.stringify({ id: 1, method: "initialize", params: { clientInfo: { name: "e2e-beside", title: null, version: "0" } } })}\n`);
  });
}

/** Switches the window to Work. */
export async function workMode(page: Page): Promise<void> {
  await page.getByRole("button", { name: "Mode", exact: true }).click({ timeout: 90_000 });
  await page.getByRole("menuitemradio", { name: /^Work/ }).click();
}

/** Holds a saved chat in `chat.repo` on the real server, then opens it in the app's Work mode. Call once the app is up. */
export async function openWorkChat(page: Page, modelUrl: string, chat: SeededChat): Promise<void> {
  await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  await holdTurn(modelUrl, chat);
  await page.reload();
  await workMode(page);
  await page.locator(".thread", { hasText: chat.title }).click({ timeout: 60_000 });
  await expect(page.getByText("pong").first()).toBeVisible({ timeout: 60_000 });
}

/** How many processes of this machine have `args` (NUL-separated, as /proc keeps them) in their command line. */
export function processesRunning(args: string): number {
  return fs.readdirSync("/proc").filter((pid) => {
    if (!/^\d+$/.test(pid)) return false;
    try {
      return fs.readFileSync(`/proc/${pid}/cmdline`, "utf8").startsWith(args);
    } catch {
      return false;
    }
  }).length;
}

/** The answers of a real app-server over `home`, started once the app is closed: a result, or null where it refused. */
export async function serverAnswers(modelUrl: string, home: string, calls: { method: string; params: object }[]): Promise<(Record<string, unknown> | null)[]> {
  const ragon = packagedRagon();
  const env = { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), ...appEnv(modelUrl) };
  const server = spawn(ragon, ["app-server"], { cwd: home, env, stdio: ["pipe", "pipe", "ignore"] });
  const lines = readline.createInterface({ input: server.stdout })[Symbol.asyncIterator]();
  const ask = async (id: number, method: string, params: object) => {
    server.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
    for (;;) {
      const { value, done } = await lines.next();
      if (done) throw new Error(`the app-server ended before it answered ${method}`);
      const message = JSON.parse(value) as { id?: number; method?: string; result?: Record<string, unknown> };
      if (message.id === id && !message.method) return message.result ?? null;
    }
  };
  try {
    await ask(0, "initialize", { clientInfo: { name: "e2e", title: null, version: "0" } });
    server.stdin.write(`${JSON.stringify({ method: "initialized" })}\n`);
    const answers: (Record<string, unknown> | null)[] = [];
    for (const [index, call] of calls.entries()) answers.push(await ask(index + 1, call.method, call.params));
    return answers;
  } finally {
    server.kill();
  }
}
