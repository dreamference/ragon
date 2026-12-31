// The Admin pages' controls against the node's real admin runner: a Python child holds a throwaway
// home with real account stores and answers each read and change through `AdminRunner.run`, the same
// call `ragon web` hands a page's request to. Only the web server between them is left out: its
// password step-up is the check in `transport` below. Needs a Python that can import the dreamference package
// (RAGON_PYTHON, the checkout's .venv, or python3/python); the tests are skipped without one,
// unless RAGON_REQUIRE_REAL=1 (release-build.yml), where a missing one fails the run.
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";

import catalogue from "../../../../dreamference/admin/admin_actions.json";
import { mockPrimary, type Action, type AdminTransport, type Request, type Result } from "./transport";

export const ADMIN_PASSWORD = "strong-admin-pass";

const REPO = path.resolve(process.cwd(), "../..");

const DRIVER = `
import json, sys, time
from pathlib import Path
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.admin.runner import AdminRunner

journal = []
AccountsStore._journal = lambda _self, line: journal.append(line)
path = Path.home() / ".local/share/dreamference/accounts/accounts.db"
opened = lambda: AccountsStore(path, audit_sink=journal.append)
store = opened()
root = store.create_user("root", "${ADMIN_PASSWORD}")
store.create_user("ana", "member-pass")
scope = {"store": store, "time": time}
admin = {"id": root["user_id"], "username": "root"}
for line in sys.stdin:
    message = json.loads(line)
    try:
        if "code" in message:
            exec(message["code"], scope)
            reply = {"value": scope.pop("value", None)}
        else:
            request = dict(message["request"], admin=admin)
            reply = {"value": AdminRunner.run(request, platform="linux", airgapped=False)}
    except Exception as error:
        reply = {"error": f"{type(error).__name__}: {error}"}
    print("\\x1e" + json.dumps(reply), flush=True)
`;

/** The interpreters findPython tries, in order: the checkout's venv (Windows lays it out as Scripts/python.exe), then PATH. */
export function pythonCandidates(
  env: NodeJS.ProcessEnv, repo: string, platform: NodeJS.Platform = process.platform,
): string[] {
  const named = env.RAGON_PYTHON?.trim();
  if (named) return [named];
  const posix = path.join(repo, ".venv", "bin", "python");
  const windows = path.join(repo, ".venv", "Scripts", "python.exe");
  return [...(platform === "win32" ? [windows, posix] : [posix, windows]), "python3", "python"];
}

const canImportRunner = (name: string, env: NodeJS.ProcessEnv, repo: string): boolean =>
  spawnSync(name, ["-c", "import dreamference.admin.runner"], { env: { ...env, PYTHONPATH: repo } }).status === 0;

export function findPython(
  env: NodeJS.ProcessEnv = process.env,
  repo: string = REPO,
  probe: (name: string, env: NodeJS.ProcessEnv, repo: string) => boolean = canImportRunner,
  platform: NodeJS.Platform = process.platform,
): string | undefined {
  const found = pythonCandidates(env, repo, platform).find((name) => probe(name, env, repo));
  if (!found && env.RAGON_REQUIRE_REAL === "1") {
    throw new Error(
      "RAGON_REQUIRE_REAL=1 but no Python can import dreamference.admin.runner (RAGON_PYTHON, .venv, or PATH)",
    );
  }
  return found;
}

/** The few variables Windows needs to start a program, copied by name; nothing else of the person's environment. */
const WINDOWS_NEEDS = ["SystemRoot", "windir", "ComSpec", "PATHEXT"];

export function runnerEnv(
  source: NodeJS.ProcessEnv, home: string, platform: NodeJS.Platform = process.platform,
): Record<string, string> {
  const env: Record<string, string> = {
    PATH: source.PATH ?? "", HOME: home, USERPROFILE: home, PYTHONPATH: REPO, PYTHONUTF8: "1",
  };
  if (platform === "win32") {
    // Windows names are case-insensitive. PATH keeps the one name, so that the child never gets two of them; it is
    // often spelled `Path` in a copy of `process.env` (#3805). The others keep the source's own spelling.
    const spelled = Object.keys(source).find((have) => have.toLowerCase() === "path");
    if (spelled) env.PATH = source[spelled] ?? "";
    for (const want of WINDOWS_NEEDS) {
      const key = Object.keys(source).find((have) => have.toLowerCase() === want.toLowerCase());
      if (key && source[key] !== undefined) env[key] = source[key]!;
    }
    env.TEMP = home;
    env.TMP = home;
  }
  return env;
}

/** Ends `child` and runs `remove` once it has exited (Windows cannot delete a folder a process still holds);
 * after `limitMs` the child is killed hard and `remove` runs anyway. */
export async function stopChild(child: ChildProcess, remove: () => void, limitMs = 5000): Promise<void> {
  if (child.exitCode === null && child.signalCode === null) {
    const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
    child.kill();
    let timer: NodeJS.Timeout | undefined;
    const late = new Promise<void>((resolve) => { timer = setTimeout(resolve, limitMs); });
    await Promise.race([exited, late]);
    clearTimeout(timer);
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  }
  remove();
}

/** Deletes `folder`. A virtual environment's Python on Windows is a second program that works in the folder a moment
 * longer than the one the test ended: it is tried again until that has ended (rmSync's own maxRetries is not, #2712). */
export async function removeFolder(folder: string, limitMs = 10_000): Promise<void> {
  for (const end = Date.now() + limitMs; ;) {
    try {
      return fs.rmSync(folder, { recursive: true, force: true });
    } catch (error) {
      if (!["EBUSY", "EPERM", "ENOTEMPTY"].includes((error as NodeJS.ErrnoException).code ?? "") || Date.now() > end) throw error;
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  }
}

interface Spec { inputs: Record<string, string>; risk: Action["risk"]; }
const specs = (catalogue as unknown as { actions: Record<string, Spec> }).actions;

export interface PythonAdmin {
  transport: AdminTransport;
  /** Every request a page's control sent, in order (reads are not listed). */
  sent: Request[];
  /** Runs Python in the runner's process (`store` is its accounts store) and returns `value`. */
  python<T = unknown>(code: string): Promise<T>;
  /** Ends the runner, waits (within a limit) for it to exit, then removes its scratch home. */
  stop(): Promise<void>;
}

export function startPythonAdmin(python: string): PythonAdmin {
  const home = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-admin-page-")));
  const child: ChildProcess = spawn(python, ["-c", DRIVER], {
    cwd: home,
    env: runnerEnv(process.env, home),
    stdio: ["pipe", "pipe", "inherit"],
  });
  const waiting: ((reply: { value?: unknown; error?: string }) => void)[] = [];
  createInterface({ input: child.stdout! }).on("line", line => {
    if (line.startsWith("\x1e")) waiting.shift()!(JSON.parse(line.slice(1)));
  });
  child.on("exit", () => { for (const answer of waiting.splice(0)) answer({ error: "the admin runner ended" }); });

  const ask = <T>(message: object) => new Promise<T>((resolve, reject) => {
    waiting.push(reply => reply.error ? reject(new Error(reply.error)) : resolve(reply.value as T));
    child.stdin!.write(`${JSON.stringify(message)}\n`);
  });
  const run = (action: string, inputs: object, stepUp?: boolean) =>
    ask<Result & { refused?: string }>({ request: { action, inputs, ...(stepUp && { stepUp }) } });

  const actions = Object.entries(specs).map(([id, spec]): Action => ({
    id, area: "accounts", label: id, risk: spec.risk, effect: () => id, command: () => id,
    inputs: Object.fromEntries(Object.entries(spec.inputs).map(([name, kind]) => [name, { kind, label: name }])),
  } as Action));
  const sent: Request[] = [];
  const transport: AdminTransport = {
    ...mockPrimary(),
    catalogue: () => actions,
    fetchPicks: undefined,
    async read(_node, action, inputs) {
      const answer = await run(action, inputs);
      if (answer.ok === false) throw new Error(answer.summary);
      return (answer as unknown as { fields: unknown }).fields;
    },
    async stepUp(_request, proof) {
      if (proof !== ADMIN_PASSWORD) throw new Error("wrong password");
      return "stepped-up";
    },
    async run(request, token) {
      sent.push(request);
      const answer = await run(request.action, request.inputs, token === "stepped-up");
      if (answer.refused === "step_up") return { stepUp: "required", risk: "danger" };
      return answer;
    },
  };
  return {
    transport,
    sent,
    python: code => ask({ code }),
    stop: async () => {
      await stopChild(child, () => {});
      await removeFolder(home);
    },
  };
}
