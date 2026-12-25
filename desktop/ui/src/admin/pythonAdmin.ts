// The Admin pages' controls against the node's real admin runner: a Python child holds a throwaway
// home with real account stores and answers each read and change through `AdminRunner.run`, the same
// call `ragon web` hands a page's request to. Only the web server between them is left out: its
// password step-up is the check in `transport` below. Needs a Python that can import `dreamference`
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
path = Path.home() / ".local" / "share" / "dreamference" / "accounts" / "accounts.db"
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

export function findPython(env: NodeJS.ProcessEnv = process.env, repo: string = REPO): string | undefined {
  const named = env.RAGON_PYTHON?.trim();
  const names = named ? [named] : [path.join(repo, ".venv/bin/python"), "python3", "python"];
  const found = names.find((name) =>
    spawnSync(name, ["-c", "import dreamference.admin.runner"],
      { env: { ...env, PYTHONPATH: repo } }).status === 0);
  if (!found && env.RAGON_REQUIRE_REAL === "1") {
    throw new Error(
      "RAGON_REQUIRE_REAL=1 but no Python can import dreamference.admin.runner (RAGON_PYTHON, .venv, or PATH)",
    );
  }
  return found;
}

interface Spec { inputs: Record<string, string>; risk: Action["risk"]; }
const specs = (catalogue as unknown as { actions: Record<string, Spec> }).actions;

export interface PythonAdmin {
  transport: AdminTransport;
  /** Every request a page's control sent, in order (reads are not listed). */
  sent: Request[];
  /** Runs Python in the runner's process (`store` is its accounts store) and returns `value`. */
  python<T = unknown>(code: string): Promise<T>;
  stop(): void;
}

export function startPythonAdmin(python: string): PythonAdmin {
  const home = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-admin-page-")));
  const child: ChildProcess = spawn(python, ["-c", DRIVER], {
    cwd: home,
    env: { PATH: process.env.PATH, HOME: home, USERPROFILE: home, PYTHONPATH: REPO, PYTHONUTF8: "1" },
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
    stop() {
      child.kill();
      fs.rmSync(home, { recursive: true, force: true });
    },
  };
}
