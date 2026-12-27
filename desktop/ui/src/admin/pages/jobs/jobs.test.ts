import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AdminLayout } from "../../AdminShell";
import { connectAdmin, webAdminMessage } from "../../production";
import { JobDrawer } from "./JobsPage";
import { parseJobRecord } from "./jobs";
import type { Job, Session } from "../../transport";

const admin: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "ana",
  role: "admin",
  apiKey: false,
};

describe("F7 durable jobs view, drawer cancel/retry, and C12b 423 idle-lock dialog", () => {
  it("C12b shows native password unlock dialog on 423 with real account password wording, preserves area and node, and retries after unlock", async () => {
    let locked = true;
    let runCalls = 0;

    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return {
          status: 200,
          body: {
            primary: "primary",
            nodes: [
              { id: "primary", name: "Primary", state: "online" },
              { id: "member", name: "Member", state: "online" },
            ],
          },
        };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: { "host.check": { risk: "read" } } } };
      }
      if (message.type === "admin/jobs") {
        return { status: 200, body: { jobs: [] } };
      }
      if (message.type === "admin/v1/unlock") {
        if (message.password !== "correct-horse") {
          return { status: 403, body: { error: { code: "policy_refused", message: "The password is wrong.", requestId: "r1" } } };
        }
        locked = false;
        return { status: 200, body: { ok: true } };
      }
      if (message.type === "admin/run") {
        runCalls += 1;
        if (locked) {
          return {
            status: 423,
            body: {
              locked: "idle",
              error: "Admin mode locked after 30 minutes without activity. Type your password to continue.",
            },
          };
        }
        return {
          status: 200,
          body: { ok: true, result: { summary: "All host checks passed.", fields: { ok: true, checks: [] } } },
        };
      }
      return { status: 404, body: {} };
    }, true);

    const pendingRun = transport.run({ node: "member", action: "host.check", inputs: {} });
    await new Promise(resolve => setTimeout(resolve, 0));

    expect(transport.idleLock!().locked).toBe(true);
    expect(runCalls).toBe(1);

    const lockedShellHtml = render(
      h(AdminLayout, {
        session: admin,
        transport,
        modes: null,
        phone: false,
        initialArea: "host",
        initialNode: "member",
      }),
    );
    expect(lockedShellHtml).toContain("Host on Member");
    expect(lockedShellHtml).toContain("Your account password");
    expect(lockedShellHtml).not.toContain("Enter a sample password");
    expect(lockedShellHtml).toContain('data-admin-control="idle-unlock-password"');

    expect(await transport.unlock!("wrong-pass")).toBe(false);
    expect(transport.idleLock!().locked).toBe(true);
    expect(transport.idleLock!().error).toBe("The password is wrong.");

    expect(await transport.unlock!("correct-horse")).toBe(true);
    expect(transport.idleLock!().locked).toBe(false);

    const result = await pendingRun;
    expect(result).toEqual({ summary: "All host checks passed.", fields: { ok: true, checks: [] } });
    expect(runCalls).toBe(2);
  });

});

describe("the idle lock's unlock over v1", () => {
  it("posts the password to the session unlock route with the account token and answers its status", async () => {
    const seen: { url: string; method: string; body: string; headers: Record<string, string> }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => "tok" });
    vi.stubGlobal("fetch", async (url: string, init: { method: string; body: string; headers: Record<string, string> }) => {
      seen.push({ url, ...init });
      return { status: 403, headers: { get: () => "application/json" }, json: async () => ({ error: { code: "policy_refused", message: "Wrong password.", requestId: "r1" } }) };
    });
    const reply = await webAdminMessage({ type: "admin/v1/unlock", password: "pw" });
    vi.unstubAllGlobals();
    expect(reply).toEqual({ status: 403, body: { error: { code: "policy_refused", message: "Wrong password.", requestId: "r1" } } });
    expect(seen[0].url).toBe("/api/admin/v1/session:unlock");
    expect(seen[0].method).toBe("POST");
    expect(JSON.parse(seen[0].body)).toEqual({ password: "pw" });
    expect(seen[0].headers.Authorization).toBe("Bearer tok");
  });
});

// The bootstrap reads and the run that meets the idle lock; `answer` takes every other message.
const boot = (answer: (message: { type: string; [key: string]: unknown }) => { status: number; body: unknown }) =>
  connectAdmin(async message => {
    if (message.type === "admin/nodes") {
      return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
    }
    if (message.type === "admin/catalogue") return { status: 200, body: { actions: { "host.check": { risk: "read" } } } };
    return answer(message);
  }, true);

describe("a v1 refusal of the unlock is shown in the server's own words", () => {
  it.each([
    [429, "step_up_locked", "Too many wrong passwords. Try again in 15 minutes."],
    [403, "no_password", "This account has no password. Set one first."],
  ])("%i %s", async (status, code, said) => {
    const transport = await boot(message =>
      message.type === "admin/v1/unlock"
        ? { status, body: { error: { code, message: said, requestId: "r1" } } }
        : { status: 423, body: { locked: "idle", error: "Admin mode locked." } });
    void transport.run({ node: "primary", action: "host.check", inputs: {} });
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(await transport.unlock!("pw")).toBe(false);
    expect(transport.idleLock!().error).toBe(said);
    expect(transport.idleLock!().locked).toBe(true);
  });
});

describe("a job read over v1", () => {
  const id = "0123456789abcdef";
  const operation = (state: string, extra: object = {}) => ({
    id, node: "primary", action: "host.check", state, submittedAt: "2026-01-01T00:00:00Z", ...extra,
  });

  it.each([
    ["succeeded", {}, "done", undefined],
    ["failed", { error: { code: "action_failed", message: "The check failed." } }, "failed", "The check failed."],
  ])("reads a %s operation", async (state, extra, shown, error) => {
    const transport = await boot(message =>
      message.type === "admin/v1/operation" && message.node === "primary" && message.job === id
        ? { status: 200, body: operation(state, extra) }
        : { status: 404, body: {} });
    const job = await transport.readJob!(id);
    expect([job?.state, job?.error]).toEqual([shown, error]);
    expect(transport.jobs("primary").map(entry => entry.id)).toEqual([id]);
  });

  it("rejects a hidden or missing operation and lists no job for it", async () => {
    const transport = await boot(() => ({ status: 404, body: { error: { code: "not_found", message: "No such operation." } } }));
    await expect(transport.readJob!(id)).rejects.toThrow();
    expect(transport.jobs("primary")).toEqual([]);
  });
});

describe("a box that is locked when the page loads", () => {
  it("shows the lock, then loads the nodes once the password is accepted", async () => {
    let locked = true;
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/v1/unlock") {
        locked = false;
        return { status: 200, body: { ok: true } };
      }
      if (locked) return { status: 423, body: { locked: "idle" } };
      return message.type === "admin/nodes"
        ? { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } }
        : { status: 200, body: { actions: {} } };
    }, true);
    expect(transport.idleLock!()).toMatchObject({ locked: true, bootstrap: true });
    expect(await transport.unlock!("pw")).toBe(true);
    expect(transport.idleLock!().locked).toBe(false);
    expect(transport.nodes.map(node => node.id)).toEqual(["primary"]);
  });
});

const NODES = { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }, { id: "member", name: "Member", state: "online" }] };
const CATALOGUE = { messages: { "admin/v1/operations": {} }, actions: { "dashboard.summary": { risk: "read" }, "diag.bundle": { risk: "read" }, "backup.now": { risk: "change" } } };
const operation = (id: string, node: string, action: string, state: string) =>
  ({ id, node, action, state, cancellable: true, submittedAt: "2026-12-16T09:00:00Z", startedAt: "2026-12-16T09:00:01Z", endedAt: null });

describe("the jobs list and cancel over v1's operations", () => {
  it("lists each node's operations (succeeded is done) and pages them", async () => {
    const asked: string[] = [];
        const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      if (message.type === "admin/v1/operations") {
        asked.push(`${String(message.node)}:${String(message.pageToken ?? "")}`);
        if (message.node === "member") {
          return { status: 200, body: { items: [operation("fedcba9876543210", "member", "backup.now", "succeeded")] } };
        }
        return message.pageToken
          ? { status: 200, body: { items: [operation("0123456789abcdef", "primary", "diag.bundle", "running")] } }
          : { status: 200, body: { items: [], nextPageToken: "more" } };
      }
      return { status: 404, body: {} };
    }, true);
    expect(transport.idleLock!().locked).toBe(false);
    await transport.refreshJobs!();
    expect(asked.slice(1)).toEqual(["primary:", "primary:more", "member:"]);
    expect(transport.jobs("primary")[0].state).toBe("running");
    expect(transport.jobs("member")[0].state).toBe("done");
    expect(transport.jobs("member")[0].label).toBe("Back up now");
  });

  it("opens locked when the load's operations read answers 423", async () => {
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      return message.type === "admin/v1/operations" ? { status: 423, body: { locked: "idle" } } : { status: 404, body: {} };
    }, true);
    expect(transport.idleLock!().locked).toBe(true);
  });

  it("cancels over v1: cancelling on a 202, and the job goes back with the reason on a refusal", async () => {
    let answer: { status: number; body: unknown } = { status: 404, body: { error: { code: "not_found", message: "No such operation." } } };
    const seen: Record<string, unknown>[] = [];
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      if (message.type === "admin/v1/operations") {
        return { status: 200, body: { items: message.node === "primary" ? [operation("0123456789abcdef", "primary", "diag.bundle", "running")] : [] } };
      }
      if (message.type === "admin/v1/cancel") {
        seen.push(message);
        return answer;
      }
      return { status: 404, body: {} };
    }, true);
    await transport.refreshJobs!();
    await expect(transport.cancelJob!("0123456789abcdef")).rejects.toThrow("No such operation.");
    expect(transport.jobs("primary")[0].state).toBe("running");
    expect(transport.jobs("primary")[0].cancelError).toBe("No such operation.");
    answer = { status: 202, body: { ...operation("0123456789abcdef", "primary", "diag.bundle", "cancelling") } };
    await transport.cancelJob!("0123456789abcdef");
    expect(transport.jobs("primary")[0].state).toBe("cancelling");
    expect(seen.map(message => [message.node, message.job, typeof message.nonce])).toEqual([["primary", "0123456789abcdef", "string"], ["primary", "0123456789abcdef", "string"]]);
  });

  it("posts a cancel to the operation's :cancel route with the request's key", async () => {
    const seen: { url: string; method: string; headers: Record<string, string> }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", async (url: string, init: { method: string; headers: Record<string, string> }) => {
      seen.push({ url, ...init });
      return { status: 202, headers: { get: () => "application/json" }, json: async () => ({}) };
    });
    const node = "3f2b8c1e-4d5a-4b6c-8d7e-9f0a1b2c3d4e";
    await webAdminMessage({ type: "admin/v1/cancel", node, job: "0123456789abcdef", nonce: "8d0f7780-8536-41ef-a2e5-6d8f0c2c1a40" });
    await webAdminMessage({ type: "admin/v1/operations", node });
    vi.unstubAllGlobals();
    expect(seen[0]).toMatchObject({ url: `/api/admin/v1/nodes/${node}/operations/0123456789abcdef:cancel`, method: "POST" });
    expect(seen[0].headers["Idempotency-Key"]).toBe("8d0f7780-8536-41ef-a2e5-6d8f0c2c1a40");
    expect(seen[1]).toMatchObject({ url: `/api/admin/v1/nodes/${node}/operations?pageSize=200`, method: "GET" });
  });
});

describe("an operation's log over v1", () => {
  const id = "0123456789abcdef";
  const line = (sequence: number) => ({ sequence, time: "2026-12-16T09:00:01Z", text: `line ${sequence}` });
  const connect = (log: (after: string | undefined) => { status: number; body: unknown }) =>
    connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      if (message.type === "admin/v1/operation") return { status: 200, body: operation(id, "primary", "diag.bundle", "running") };
      if (message.type === "admin/v1/operationLog") return log(message.after as string | undefined);
      return { status: 404, body: {} };
    }, true);

  it("reads every page, then only the lines past the ones held, and the drawer shows them", async () => {
    let written = 2;
    const asked: (string | undefined)[] = [];
    const transport = await connect(after => {
      asked.push(after);
      const from = Number(after ?? 0);
      const to = Math.min(from + 1, written);
      return { status: 200, body: { items: to > from ? [line(to)] : [], nextPageToken: to < written ? String(to) : null } };
    });
    expect((await transport.readJob!(id))?.log).toEqual(["line 1", "line 2"]);
    written = 3;
    const job = await transport.readJob!(id);
    expect(job?.log).toEqual(["line 1", "line 2", "line 3"]);
    expect(asked).toEqual([undefined, "1", "2"]);
    const drawer = render(h(JobDrawer, { transport, job: job!, node: transport.nodes[0], session: admin, close: () => {}, openJob: () => {} }));
    expect(drawer).toContain("line 1\nline 2\nline 3");
  });

  it("keeps the record and the lines already held when the log cannot be read", async () => {
    let status = 200;
    const transport = await connect(() => ({ status, body: { items: [line(1)], nextPageToken: null } }));
    await transport.readJob!(id);
    status = 404;
    const job = await transport.readJob!(id);
    expect([job?.state, job?.log]).toEqual(["running", ["line 1"]]);
  });

  it("says that a job kept no log once it has ended, and not before or when the log cannot be read", async () => {
    let [state, status] = ["running", 200];
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      if (message.type === "admin/v1/operation") return { status: 200, body: operation(id, "primary", "diag.bundle", state) };
      if (message.type === "admin/v1/operations") return { status: 200, body: { items: [operation(id, "primary", "diag.bundle", state)], nextPageToken: null } };
      if (message.type === "admin/v1/operationLog") return { status, body: { items: [], nextPageToken: null } };
      return { status: 404, body: {} };
    }, true);
    const drawer = (job: Job) => render(h(JobDrawer, { transport, job, node: transport.nodes[0], session: admin, close: () => {}, openJob: () => {} }));
    const read = async () => drawer((await transport.readJob!(id))!);
    expect(await read()).toContain("No log output recorded yet.");
    [state, status] = ["succeeded", 404];
    expect(await read()).toContain("No log output recorded yet.");
    status = 200;
    expect(await read()).toContain("No log is kept for this job.");
    // The list, which has no log, does not take it back.
    await transport.refreshJobs!("primary");
    expect(drawer(transport.jobs("primary")[0])).toContain("No log is kept for this job.");
  });

  it("says in the drawer what a cancel did not stop", async () => {
    const said = "The job was cancelled. Its program no longer ran, so nothing was stopped.";
    let state = "running";
    const record = () => ({ ...operation(id, "primary", "diag.bundle", state), ...(state === "cancelled" && { result: { summary: said } }) });
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      if (message.type === "admin/v1/operation") return { status: 200, body: record() };
      if (message.type === "admin/v1/operations") return { status: 200, body: { items: [record()], nextPageToken: null } };
      if (message.type === "admin/v1/cancel") { state = "cancelled"; return { status: 200, body: { state } }; }
      return { status: 404, body: {} };
    }, true);
    await transport.readJob!(id);
    await transport.cancelJob!(id);
    const job = await transport.readJob!(id);
    expect(render(h(JobDrawer, { transport, job: job!, node: transport.nodes[0], session: admin, close: () => {}, openJob: () => {} }))).toContain(said);
  });

  it("asks the operation's log route", async () => {
    const seen: string[] = [];
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", async (url: string) => {
      seen.push(url);
      return { status: 200, headers: { get: () => "application/json" }, json: async () => ({ items: [] }) };
    });
    const node = "3f2b8c1e-4d5a-4b6c-8d7e-9f0a1b2c3d4e";
    await webAdminMessage({ type: "admin/v1/operationLog", node, job: id, after: "200" });
    vi.unstubAllGlobals();
    expect(seen).toEqual([`/api/admin/v1/nodes/${node}/operations/${id}/log?pageSize=200&after=200`]);
  });
});

describe("parseJobRecord carry-over", () => {
  it("drops the running progress and stage once the job is done", () => {
    const running = parseJobRecord({ id: "j1", node: "n1", action: "backup.run", state: "running", progress: 40, stage: "copy" }, id => id);
    expect(running?.progress).toBe(40);
    const done = parseJobRecord({ id: "j1", state: "done", result: { summary: "Backed up" } }, id => id, running ?? undefined);
    expect(done?.state).toBe("done");
    expect(done?.progress).toBeUndefined();
    expect(done?.stage).toBeUndefined();
  });
});

// Tracker #1913: such a job failed, and the version on the node is another one all the same.
describe("a failed rollback says what is installed", () => {
  const line = "The previous version is installed, but version 0.9.12 failed its health check.";
  it.each([
    ["the job record", { state: "failed", result: { ok: false, summary: line, fields: { changed: true } } }],
    ["the v1 operation", { state: "failed", result: { summary: line, changed: true }, error: { code: "operation_failed", message: line } }],
  ])("from %s", (_name, raw) => {
    const job = parseJobRecord({ id: "j1", node: "n1", action: "update.rollback", ...raw }, id => id);
    expect([job?.state, job?.summary, job?.error]).toEqual(["failed", line, line]);
  });
});

describe("a failed cancel is only shown while the job can still be cancelled", () => {
  const previous = { id: "j1", node: "primary", label: "Backup", state: "running" as const, log: [], cancelError: "The cancel did not reach the node." };
  it.each(["done", "failed", "cancelled", "interrupted"] as const)("drops the cancel error once the job is %s", state => {
    const parsed = parseJobRecord({ id: "j1", node: "primary", state }, id => id, previous);
    expect(parsed?.state).toBe(state === "done" ? "done" : state);
    expect(parsed?.cancelError).toBeUndefined();
  });
  it("keeps it while the job still runs", () => {
    expect(parseJobRecord({ id: "j1", node: "primary", state: "running" }, id => id, previous)?.cancelError).toBe(previous.cancelError);
  });
  it("keeps it for a job in an unrecognised state, which counts as active", () => {
    const parsed = parseJobRecord({ id: "j1", node: "primary", state: "bogus-state" }, id => id, previous);
    expect(parsed?.state).toBe("unknown");
    expect(parsed?.cancelError).toBe(previous.cancelError);
  });
});
