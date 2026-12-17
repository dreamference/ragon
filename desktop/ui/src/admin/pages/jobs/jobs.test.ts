import { StrictMode, act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";
import { isJobRetryable } from "./jobs";
import { JobDrawer, JobsPage, jobsSnapshotKey } from "./JobsPage";

const admin: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "ana",
  role: "admin",
  apiKey: false,
};
const noop = () => {};

describe("F7 durable jobs view, drawer cancel/retry, and C12b 423 idle-lock dialog", () => {
  it("F7 loads durable node job inventory after reload, shows human action names/progress/results, and feeds Dashboard job count", async () => {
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
        return {
          status: 200,
          body: {
            messages: { "admin/jobs": {}, "admin/job": {}, "admin/cancel": {} },
            actions: {
              "dashboard.summary": { risk: "read" },
              "diag.bundle": { risk: "read" },
              "backup.now": { risk: "change" },
              "host.setup": { risk: "risky" },
            },
          },
        };
      }
      if (message.type === "admin/jobs") {
        return {
          status: 200,
          body: {
            jobs: [
              {
                id: "0123456789abcdef",
                node: "primary",
                action: "diag.bundle",
                admin: { id: "u1", username: "ana" },
                started: "2026-12-16T09:00:00Z",
                ended: null,
                state: "running",
              },
              {
                id: "fedcba9876543210",
                node: "member",
                action: "backup.now",
                admin: { id: "u1", username: "ana" },
                started: "2026-12-16T08:30:00Z",
                ended: "2026-12-16T08:35:00Z",
                state: "done",
              },
            ],
          },
        };
      }
      if (message.type === "admin/job" && message.job === "0123456789abcdef") {
        return {
          status: 200,
          body: {
            job: {
              id: "0123456789abcdef",
              node: "primary",
              action: "diag.bundle",
              admin: { id: "u1", username: "ana" },
              started: "2026-12-16T09:00:00Z",
              ended: null,
              state: "running",
              progress: 65,
              stage: "Collecting scrubbed logs",
              log: ["Gathering host checks", "Scrubbing secrets"],
            },
          },
        };
      }
      return { status: 404, body: {} };
    }, true);

    expect(transport.jobs("primary")).toHaveLength(1);
    expect(transport.jobs("primary")[0].label).toBe("Make a support bundle");
    expect(transport.jobs("member")).toHaveLength(1);
    expect(transport.jobs("member")[0].label).toBe("Back up now");

    const dashboardHtml = render(
      h(AdminPage, {
        area: "dashboard",
        node: transport.nodes[0],
        session: admin,
        transport,
        openJob: noop,
      }),
    );
    expect(dashboardHtml).toContain("2 job(s)");

    const jobsHtml = render(
      h(JobsPage, {
        node: transport.nodes[0],
        session: admin,
        transport,
        openJob: noop,
      }),
    );
    expect(jobsHtml).toContain("Make a support bundle");
    expect(jobsHtml).not.toContain(">diag.bundle<");
    expect(jobsHtml).toContain("2026-12-16T09:00:00Z");

    const detailed = await transport.readJob!("0123456789abcdef");
    expect(detailed?.progress).toBe(65);
    expect(detailed?.log).toEqual(["Gathering host checks", "Scrubbing secrets"]);

    const drawerHtml = render(
      h(JobDrawer, {
        job: detailed!,
        node: transport.nodes[0],
        session: admin,
        transport,
        close: noop,
        openJob: noop,
      }),
    );
    expect(drawerHtml).toContain("65%");
    expect(drawerHtml).toContain("Collecting scrubbed logs");
    expect(drawerHtml).toContain("Gathering host checks");
  });

  it("F7 keeps drawer open with Cancelling... until acknowledged, retains log and offers Retry on cancel or job failure", async () => {
    let cancelAttempts = 0;
    let releaseFirstCancel!: (answer: { status: number; body: unknown }) => void;
    const firstCancelGate = new Promise<{ status: number; body: unknown }>(resolve => {
      releaseFirstCancel = resolve;
    });
    let retriedAction = "";

    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
      }
      if (message.type === "admin/catalogue") {
        return {
          status: 200,
          body: {
            messages: { "admin/jobs": {}, "admin/job": {}, "admin/cancel": {} },
            actions: { "host.setup": { risk: "change" }, "diag.bundle": { risk: "read" } },
          },
        };
      }
      if (message.type === "admin/jobs") {
        return {
          status: 200,
          body: {
            jobs: [
              {
                id: "0123456789abcdef",
                node: "primary",
                action: "diag.bundle",
                admin: { id: "u1", username: "ana" },
                started: "2026-12-16T09:10:00Z",
                ended: null,
                state: "running",
              },
              {
                id: "1111222233334444",
                node: "primary",
                action: "host.setup",
                admin: { id: "u1", username: "ana" },
                started: "2026-12-16T08:00:00Z",
                ended: "2026-12-16T08:01:00Z",
                state: "failed",
              },
            ],
          },
        };
      }
      if (message.type === "admin/job" && message.job === "0123456789abcdef") {
        return {
          status: 200,
          body: {
            job: {
              id: "0123456789abcdef",
              node: "primary",
              action: "diag.bundle",
              started: "2026-12-16T09:10:00Z",
              state: "running",
              log: ["Bundle step 1", "Bundle step 2"],
            },
          },
        };
      }
      if (message.type === "admin/job" && message.job === "1111222233334444") {
        return {
          status: 200,
          body: {
            job: {
              id: "1111222233334444",
              node: "primary",
              action: "host.setup",
              inputs: {},
              started: "2026-12-16T08:00:00Z",
              ended: "2026-12-16T08:01:00Z",
              state: "failed",
              note: "AppArmor setup exited 1.",
              log: ["Checking profile", "Failed to load profile"],
            },
          },
        };
      }
      if (message.type === "admin/cancel") {
        cancelAttempts += 1;
        if (cancelAttempts === 1) return firstCancelGate;
        return { status: 200, body: { ok: true, job: "0123456789abcdef", state: "cancelled" } };
      }
      if (message.type === "admin/run") {
        retriedAction = String(message.action);
        return { status: 202, body: { ok: true, job: "9999888877776666" } };
      }
      return { status: 404, body: {} };
    }, false);

    await transport.readJob!("0123456789abcdef");
    const firstCancel = transport.cancelJob!("0123456789abcdef");
    const pendingJob = transport.jobs("primary").find(item => item.id === "0123456789abcdef")!;
    expect(pendingJob.state).toBe("cancelling");

    const cancellingDrawer = render(
      h(JobDrawer, {
        job: pendingJob,
        node: transport.nodes[0],
        session: admin,
        transport,
        close: noop,
        openJob: noop,
      }),
    );
    expect(cancellingDrawer).toContain("Cancelling");
    expect(cancellingDrawer).toContain("Bundle step 1");

    releaseFirstCancel({ status: 502, body: { error: "The job unit did not stop." } });
    await expect(firstCancel).rejects.toThrow("The job unit did not stop.");

    const afterFailedCancel = transport.jobs("primary").find(item => item.id === "0123456789abcdef")!;
    expect(afterFailedCancel.state).toBe("running");
    expect(afterFailedCancel.log).toEqual(["Bundle step 1", "Bundle step 2"]);
    expect(afterFailedCancel.cancelError).toBe("The job unit did not stop.");

    const failedCancelDrawer = render(
      h(JobDrawer, {
        job: afterFailedCancel,
        node: transport.nodes[0],
        session: admin,
        transport,
        close: noop,
        openJob: noop,
      }),
    );
    expect(failedCancelDrawer).toContain("The job unit did not stop.");
    expect(failedCancelDrawer).toContain("Retry cancel");

    await transport.cancelJob!("0123456789abcdef");
    const cancelledJob = transport.jobs("primary").find(item => item.id === "0123456789abcdef")!;
    expect(cancelledJob.state).toBe("cancelled");
    expect(cancelledJob.cancelError).toBeUndefined();
    expect(cancelledJob.log).toEqual(["Bundle step 1", "Bundle step 2"]);

    const failedDetail = await transport.readJob!("1111222233334444");
    const failedJobDrawer = render(
      h(JobDrawer, {
        job: failedDetail!,
        node: transport.nodes[0],
        session: admin,
        transport,
        close: noop,
        openJob: noop,
      }),
    );
    expect(failedJobDrawer).toContain("AppArmor setup exited 1.");
    expect(failedJobDrawer).toContain("Retry job");
    void retriedAction;
  });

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
      if (message.type === "admin/unlock") {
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

  it("C12b handles 423 at page load without failing connectAdmin, shows unlock dialog, and loads nodes/catalogue/jobs on unlock", async () => {
    let locked = true;
    let jobPollCount = 0;

    const transport = await connectAdmin(async message => {
      if (message.type === "admin/unlock") {
        if (message.password !== "correct-horse") {
          return { status: 403, body: { error: "The password is wrong." } };
        }
        locked = false;
        return { status: 200, body: { ok: true } };
      }
      if (locked) {
        if (message.type === "admin/job") jobPollCount += 1;
        return {
          status: 423,
          body: {
            locked: "idle",
            error: "Admin mode locked after 30 minutes without activity. Type your password to continue.",
          },
        };
      }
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
        return {
          status: 200,
          body: {
            actions: {
              "host.check": { risk: "read" },
              "diag.bundle": { risk: "change", long: true },
            },
            messages: { "admin/jobs": {}, "admin/job": {}, "admin/cancel": {}, "admin/unlock": {} },
          },
        };
      }
      if (message.type === "admin/jobs") {
        return {
          status: 200,
          body: {
            jobs: [
              {
                id: "0123456789abcdef",
                node: "member",
                action: "diag.bundle",
                state: "running",
                started: "2026-12-16T11:00:00Z",
              },
            ],
          },
        };
      }
      if (message.type === "admin/job") {
        jobPollCount += 1;
        return {
          status: 200,
          body: {
            job: {
              id: "0123456789abcdef",
              node: "member",
              action: "diag.bundle",
              state: "running",
              inputs: { node: "member" },
              log: ["step 1"],
            },
          },
        };
      }
      return { status: 404, body: {} };
    }, true);

    expect(transport.idleLock!().locked).toBe(true);
    expect(transport.idleLock!().bootstrap).toBe(true);

    const bootstrapLockedHtml = render(
      h(AdminLayout, {
        session: admin,
        transport,
        modes: null,
        phone: false,
        initialArea: "host",
        initialNode: "member",
      }),
    );
    expect(bootstrapLockedHtml).toContain('data-admin-control="idle-unlock-password"');
    expect(bootstrapLockedHtml).not.toContain("Host on Primary");

    // Repeated readJob polls while already locked do not hit send() or pile up duplicate waiters.
    const pollA = transport.readJob!("0123456789abcdef");
    const pollB = transport.readJob!("0123456789abcdef");
    expect(jobPollCount).toBe(0);

    expect(await transport.unlock!("wrong-pass")).toBe(false);
    expect(transport.idleLock!().locked).toBe(true);
    expect(transport.idleLock!().bootstrap).toBe(true);

    expect(await transport.unlock!("correct-horse")).toBe(true);
    expect(transport.idleLock!().locked).toBe(false);
    expect(transport.idleLock!().bootstrap).toBeUndefined();
    expect(transport.nodes.map(n => n.id)).toEqual(["primary", "member"]);
    expect(transport.jobs("member")).toHaveLength(1);

    const [resA, resB] = await Promise.all([pollA, pollB]);
    expect(resA?.id).toBe("0123456789abcdef");
    expect(resB?.id).toBe("0123456789abcdef");
    expect(jobPollCount).toBe(1);

    const unlockedHtml = render(
      h(AdminLayout, {
        session: admin,
        transport,
        modes: null,
        phone: false,
        initialArea: "host",
        initialNode: "member",
      }),
    );
    expect(unlockedHtml).toContain("Host on Member");
  });

  it("F7 updates jobsSnapshotKey past 200 log lines, requires inputs before Retry job, and preserves terminal state on late cancel", async () => {
    let logTick = 0;
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
      }
      if (message.type === "admin/catalogue") {
        return {
          status: 200,
          body: {
            actions: { "host.setup": { risk: "change", long: true } },
            messages: { "admin/jobs": {}, "admin/job": {}, "admin/cancel": {} },
          },
        };
      }
      if (message.type === "admin/jobs") {
        return {
          status: 200,
          body: {
            jobs: [
              { id: "aaaa1111bbbb2222", node: "primary", action: "host.setup", state: "failed" },
              { id: "cccc3333dddd4444", node: "primary", action: "host.setup", state: "running" },
            ],
          },
        };
      }
      if (message.type === "admin/job") {
        if (message.job === "aaaa1111bbbb2222") {
          return {
            status: 200,
            body: {
              job: {
                id: "aaaa1111bbbb2222",
                node: "primary",
                action: "host.setup",
                state: "failed",
                inputs: { profile: "strict" },
                log: ["failed"],
              },
            },
          };
        }
        logTick += 1;
        const lines = Array.from({ length: 200 }, (_, idx) => `line-${logTick + idx}`);
        return {
          status: 200,
          body: {
            job: {
              id: "cccc3333dddd4444",
              node: "primary",
              action: "host.setup",
              state: "running",
              log: lines,
            },
          },
        };
      }
      if (message.type === "admin/cancel") {
        return { status: 200, body: { ok: true, job: "cccc3333dddd4444", state: "done" } };
      }
      return { status: 404, body: {} };
    }, false);

    // Index row has no inputs yet: not retryable until readJob populates inputs.
    const indexFailed = transport.jobs("primary").find(j => j.id === "aaaa1111bbbb2222")!;
    expect(indexFailed.inputs).toBeUndefined();
    expect(isJobRetryable(indexFailed)).toBe(false);
    const indexDrawerHtml = render(
      h(JobDrawer, { job: indexFailed, node: transport.nodes[0], session: admin, transport, close: noop, openJob: noop }),
    );
    expect(indexDrawerHtml).not.toContain('data-admin-control="job-retry"');

    const loadedFailed = await transport.readJob!("aaaa1111bbbb2222");
    expect(isJobRetryable(loadedFailed!)).toBe(true);

    // 200-line log tail shifting to a new 200-line window changes jobsSnapshotKey.
    await transport.readJob!("cccc3333dddd4444");
    const key1 = jobsSnapshotKey(transport);
    await transport.readJob!("cccc3333dddd4444");
    const key2 = jobsSnapshotKey(transport);
    expect(transport.jobs("primary").find(j => j.id === "cccc3333dddd4444")!.log).toHaveLength(200);
    expect(key2).not.toBe(key1);

    // Late cancel when job had already ended "done" records "done", not "cancelled".
    await transport.cancelJob!("cccc3333dddd4444");
    expect(transport.jobs("primary").find(j => j.id === "cccc3333dddd4444")!.state).toBe("done");
  });

  it("X8 returns focus to the View job opener (or the Jobs list when opener is gone) on Escape, Close, and completed cancel", async () => {
    const env = installMinimalDom();
    try {
      let releaseCancelA!: (answer: { status: number; body: unknown }) => void;
      const cancelGateA = new Promise<{ status: number; body: unknown }>(resolve => {
        releaseCancelA = resolve;
      });
      const jobStates: Record<string, string> = {
        "1722091e4f057321": "queued",
        "28331a2f5e168432": "running",
      };
      let omitJobA = false;

      const transport = await connectAdmin(async message => {
        if (message.type === "admin/nodes") {
          return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
        }
        if (message.type === "admin/catalogue") {
          return {
            status: 200,
            body: {
              actions: { "diag.bundle": { risk: "change", long: true } },
              messages: { "admin/jobs": {}, "admin/job": {}, "admin/cancel": {} },
            },
          };
        }
        if (message.type === "admin/jobs") {
          const list = [
            ...(omitJobA
              ? []
              : [
                  {
                    id: "1722091e4f057321",
                    node: "primary",
                    action: "diag.bundle",
                    state: jobStates["1722091e4f057321"],
                    started: "2026-12-16T12:00:00Z",
                  },
                ]),
            {
              id: "28331a2f5e168432",
              node: "primary",
              action: "diag.bundle",
              state: jobStates["28331a2f5e168432"],
              started: "2026-12-16T12:01:00Z",
            },
          ];
          return { status: 200, body: { jobs: list } };
        }
        if (message.type === "admin/job") {
          const id = String(message.job);
          return {
            status: 200,
            body: {
              job: {
                id,
                node: "primary",
                action: "diag.bundle",
                state: jobStates[id] ?? "queued",
                inputs: { node: "primary" },
                log: ["Queued support bundle"],
              },
            },
          };
        }
        if (message.type === "admin/cancel") {
          const id = String(message.job);
          if (id === "1722091e4f057321") {
            const ans = await cancelGateA;
            jobStates[id] = "cancelled";
            return ans;
          }
          jobStates[id] = "cancelled";
          return { status: 200, body: { ok: true, job: id, state: "cancelled" } };
        }
        return { status: 404, body: {} };
      }, false);

      const container = env.document.createElement("div");
      env.document.body.appendChild(container);
      const root = createRoot(container as unknown as HTMLElement);

      await act(async () => {
        root.render(
          h(
            StrictMode,
            null,
            h(AdminLayout, {
              session: admin,
              transport,
              modes: null,
              phone: true,
              initialArea: "jobs",
              initialNode: "primary",
            }),
          ),
        );
      });

      const openerA = env.document.querySelector('[data-admin-control="job-open-1722091e4f057321"]')!;
      expect(openerA).toBeTruthy();
      expect(env.document.activeElement).toBe(env.document.body);

      // 1. Android touch tap (pointerdown + click without pre-focusing opener), Tab, hardware Escape -> exact opener.
      await act(async () => {
        env.touchTap(openerA);
      });
      const dialog1 = env.document.querySelector("dialog");
      expect(dialog1).toBeTruthy();
      const closeBtn1 = env.document.querySelector('[data-admin-control="job-drawer-close"]')!;
      expect(dialog1!.contains(env.document.activeElement)).toBe(true);
      closeBtn1.focus();
      expect(env.document.activeElement).toBe(closeBtn1);

      await act(async () => {
        env.pressKey(closeBtn1, "Escape");
      });
      expect(env.document.querySelector("dialog")).toBeNull();
      expect(openerA.isConnected).toBe(true);
      expect(env.document.activeElement).toBe(openerA);

      // 2. Close button -> exact opener (and transient refresh omission while open does not clear jobId).
      env.document.body.focus();
      await act(async () => {
        env.touchTap(openerA);
      });
      omitJobA = true;
      await act(async () => {
        await transport.refreshJobs!();
      });
      expect(env.document.querySelector("dialog")).toBeNull();
      omitJobA = false;
      await act(async () => {
        await transport.refreshJobs!();
      });
      expect(env.document.querySelector("dialog")).toBeTruthy();
      const reopenedOpenerA = env.document.querySelector('[data-admin-control="job-open-1722091e4f057321"]')!;
      const closeBtn2 = env.document.querySelector('[data-admin-control="job-drawer-close"]')!;
      await act(async () => {
        env.touchTap(closeBtn2);
      });
      expect(env.document.querySelector("dialog")).toBeNull();
      expect(env.document.activeElement).toBe(reopenedOpenerA);

      // 3. Completed cancel -> stays open while cancelling, closes when acknowledged, returns focus to exact opener.
      env.document.body.focus();
      await act(async () => {
        env.touchTap(reopenedOpenerA);
      });
      const cancelBtnA = env.document.querySelector('[data-admin-control="job-cancel"]')!;
      await act(async () => {
        env.touchTap(cancelBtnA);
      });
      // Still open in "cancelling" before node acknowledges.
      expect(env.document.querySelector("dialog")).toBeTruthy();
      expect(env.document.querySelector('[data-admin-control="job-cancelling-status"]')).toBeTruthy();

      await act(async () => {
        releaseCancelA({ status: 200, body: { ok: true, job: "1722091e4f057321", state: "cancelled" } });
        await Promise.resolve();
      });
      expect(env.document.querySelector("dialog")).toBeNull();
      expect(reopenedOpenerA.isConnected).toBe(true);
      expect(env.document.activeElement).toBe(reopenedOpenerA);

      // 4. Filter = "active" so a completed cancel removes the row & opener -> focus falls back to the Jobs list, not BODY.
      const filterSelect = env.document.querySelector('[data-admin-control="jobs-filter-state"]')!;
      await act(async () => {
        env.changeSelect(filterSelect, "active");
      });
      const openerB = env.document.querySelector('[data-admin-control="job-open-28331a2f5e168432"]')!;
      expect(openerB).toBeTruthy();
      env.document.body.focus();
      await act(async () => {
        env.touchTap(openerB);
      });
      const cancelBtnB = env.document.querySelector('[data-admin-control="job-cancel"]')!;
      await act(async () => {
        env.touchTap(cancelBtnB);
        await Promise.resolve();
      });
      expect(env.document.querySelector("dialog")).toBeNull();
      expect(openerB.isConnected).toBe(false);
      const jobsSection = env.document.querySelector(".admin-jobs-page")!;
      expect(env.document.activeElement).toBe(jobsSection);
      expect(env.document.activeElement).not.toBe(env.document.body);

      await act(async () => {
        root.unmount();
      });
    } finally {
      env.restore();
    }
  });
});

interface MinimalEvent {
  type: string;
  bubbles: boolean;
  cancelable: boolean;
  defaultPrevented: boolean;
  target: MinimalElement | null;
  currentTarget: MinimalElement | MinimalDocument | null;
  key?: string;
  code?: string;
  isTrusted?: boolean;
  _stopped?: boolean;
  _immediateStopped?: boolean;
  preventDefault(): void;
  stopPropagation(): void;
  stopImmediatePropagation(): void;
}

class MinimalNode {
  nodeType: number;
  nodeName: string;
  ownerDocument: MinimalDocument;
  parentNode: MinimalElement | null = null;
  childNodes: MinimalNode[] = [];
  nodeValue: string | null = null;

  constructor(nodeType: number, nodeName: string, ownerDocument: MinimalDocument) {
    this.nodeType = nodeType;
    this.nodeName = nodeName;
    this.ownerDocument = ownerDocument;
  }

  get parentElement(): MinimalElement | null {
    return this.parentNode;
  }

  get firstChild(): MinimalNode | null {
    return this.childNodes[0] ?? null;
  }

  get lastChild(): MinimalNode | null {
    return this.childNodes[this.childNodes.length - 1] ?? null;
  }

  get nextSibling(): MinimalNode | null {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx >= 0 ? (this.parentNode.childNodes[idx + 1] ?? null) : null;
  }

  get previousSibling(): MinimalNode | null {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx > 0 ? (this.parentNode.childNodes[idx - 1] ?? null) : null;
  }

  get isConnected(): boolean {
    let cur: MinimalNode | null = this;
    while (cur) {
      if (cur === this.ownerDocument.documentElement) return true;
      cur = cur.parentNode;
    }
    return false;
  }

  contains(other: unknown): boolean {
    let cur = other instanceof MinimalNode ? other : null;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }
}

class MinimalText extends MinimalNode {
  data: string;
  constructor(text: string, ownerDocument: MinimalDocument) {
    super(3, "#text", ownerDocument);
    this.data = text;
    this.nodeValue = text;
  }
  get textContent(): string {
    return this.data;
  }
  set textContent(val: string) {
    this.data = String(val);
    this.nodeValue = this.data;
  }
}

type ListenerEntry = { fn: (ev: MinimalEvent) => void; capture: boolean };

class MinimalElement extends MinimalNode {
  tagName: string;
  namespaceURI: string;
  attributes = new Map<string, string>();
  listeners = new Map<string, ListenerEntry[]>();
  style: Record<string, string> = {};
  open = false;
  private _value: string | undefined = undefined;
  checked = false;
  selected = false;
  defaultSelected = false;
  private _prevFocus: MinimalElement | null = null;

  constructor(tagName: string, ownerDocument: MinimalDocument, ns = "http://www.w3.org/1999/xhtml") {
    const upper = ns === "http://www.w3.org/1999/xhtml" ? tagName.toUpperCase() : tagName;
    super(1, upper, ownerDocument);
    this.tagName = upper;
    this.namespaceURI = ns;
  }

  get children(): MinimalElement[] {
    return this.childNodes.filter((n): n is MinimalElement => n instanceof MinimalElement);
  }

  get id(): string {
    return this.attributes.get("id") ?? "";
  }
  set id(val: string) {
    this.setAttribute("id", val);
  }

  get className(): string {
    return this.attributes.get("class") ?? "";
  }
  set className(val: string) {
    this.setAttribute("class", val);
  }

  get disabled(): boolean {
    return this.attributes.has("disabled");
  }
  set disabled(val: boolean) {
    if (val) this.setAttribute("disabled", "");
    else this.removeAttribute("disabled");
  }

  get tabIndex(): number {
    if (this.attributes.has("tabindex")) return Number(this.attributes.get("tabindex"));
    if (["BUTTON", "INPUT", "SELECT", "TEXTAREA"].includes(this.tagName)) return 0;
    return -1;
  }
  set tabIndex(val: number) {
    this.setAttribute("tabindex", String(val));
  }

  get options(): MinimalElement[] {
    return this.children.filter(c => c.tagName === "OPTION");
  }

  get value(): string {
    if (this._value !== undefined) return this._value;
    if (this.attributes.has("value")) return this.attributes.get("value")!;
    if (this.tagName === "OPTION") return this.textContent;
    if (this.tagName === "SELECT") {
      const sel = this.options.find(o => o.selected) ?? this.options[0];
      return sel ? sel.value : "";
    }
    return "";
  }
  set value(val: string) {
    this._value = String(val);
    if (this.tagName === "SELECT") {
      for (const opt of this.options) {
        opt.selected = opt.value === this._value;
      }
    }
  }

  get type(): string {
    return this.attributes.get("type") ?? (this.tagName === "BUTTON" ? "submit" : "");
  }
  set type(val: string) {
    this.setAttribute("type", val);
  }

  get textContent(): string {
    return this.childNodes.map(n => (n instanceof MinimalElement || n instanceof MinimalText ? n.textContent : "")).join("");
  }
  set textContent(val: string) {
    for (const c of this.childNodes) c.parentNode = null;
    this.childNodes = val ? [new MinimalText(String(val), this.ownerDocument)] : [];
  }

  setAttribute(name: string, value: string): void {
    this.attributes.set(name, String(value));
  }
  getAttribute(name: string): string | null {
    return this.attributes.get(name) ?? null;
  }
  hasAttribute(name: string): boolean {
    return this.attributes.has(name);
  }
  removeAttribute(name: string): void {
    this.attributes.delete(name);
  }

  appendChild<T extends MinimalNode>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }

  insertBefore<T extends MinimalNode>(child: T, refNode: MinimalNode | null): T {
    if (!refNode) return this.appendChild(child);
    if (child.parentNode) child.parentNode.removeChild(child);
    const idx = this.childNodes.indexOf(refNode);
    child.parentNode = this;
    if (idx === -1) this.childNodes.push(child);
    else this.childNodes.splice(idx, 0, child);
    return child;
  }

  removeChild<T extends MinimalNode>(child: T): T {
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) {
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
      if (child.contains(this.ownerDocument.activeElement)) {
        this.ownerDocument.activeElement = this.ownerDocument.body;
      }
    }
    return child;
  }

  addEventListener(type: string, fn: (ev: MinimalEvent) => void, options?: boolean | { capture?: boolean }): void {
    const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
    const list = this.listeners.get(type) ?? [];
    list.push({ fn, capture });
    this.listeners.set(type, list);
  }

  removeEventListener(type: string, fn: (ev: MinimalEvent) => void, options?: boolean | { capture?: boolean }): void {
    const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
    const list = this.listeners.get(type);
    if (!list) return;
    this.listeners.set(
      type,
      list.filter(item => !(item.fn === fn && item.capture === capture)),
    );
  }

  dispatchEvent(event: MinimalEvent): boolean {
    event.target = this;
    const path: (MinimalElement | MinimalDocument)[] = [];
    let cur: MinimalElement | null = this;
    while (cur) {
      path.push(cur);
      cur = cur.parentNode;
    }
    path.push(this.ownerDocument);

    for (let i = path.length - 1; i >= 1; i -= 1) {
      if (event._stopped) break;
      const node = path[i];
      const entries = [...(node.listeners.get(event.type) ?? [])];
      for (const entry of entries) {
        if (!entry.capture) continue;
        event.currentTarget = node;
        entry.fn(event);
        if (event._immediateStopped) break;
      }
    }
    if (!event._stopped) {
      const targetEntries = [...(this.listeners.get(event.type) ?? [])];
      for (const entry of targetEntries) {
        event.currentTarget = this;
        entry.fn(event);
        if (event._immediateStopped) break;
      }
    }
    if (event.bubbles && !event._stopped) {
      for (let i = 1; i < path.length; i += 1) {
        if (event._stopped) break;
        const node = path[i];
        const entries = [...(node.listeners.get(event.type) ?? [])];
        for (const entry of entries) {
          if (entry.capture) continue;
          event.currentTarget = node;
          entry.fn(event);
          if (event._immediateStopped) break;
        }
      }
    }
    return !event.defaultPrevented;
  }

  isFocusable(): boolean {
    if (!this.isConnected || this.disabled) return false;
    if (this === this.ownerDocument.body) return true;
    if (["BUTTON", "INPUT", "SELECT", "TEXTAREA"].includes(this.tagName)) return true;
    return this.attributes.has("tabindex");
  }

  focus(): void {
    if (!this.isFocusable()) return;
    if (this !== this.ownerDocument.body) {
      const openModal = this.ownerDocument.querySelector("dialog[open]");
      if (openModal && !openModal.contains(this)) return;
    }
    this.ownerDocument.activeElement = this;
  }

  blur(): void {
    if (this.ownerDocument.activeElement === this) {
      this.ownerDocument.activeElement = this.ownerDocument.body;
    }
  }

  showModal(): void {
    this._prevFocus = this.ownerDocument.activeElement;
    this.open = true;
    this.setAttribute("open", "");
    const first = this.querySelector("button:not(:disabled)");
    if (first) first.focus();
  }

  close(): void {
    if (!this.open) return;
    this.open = false;
    this.removeAttribute("open");
    if (this.isConnected && this._prevFocus?.isConnected) {
      this._prevFocus.focus();
    }
    this._prevFocus = null;
  }

  closest(selector: string): MinimalElement | null {
    let cur: MinimalElement | null = this;
    while (cur) {
      if (matchesSelector(cur, selector)) return cur;
      cur = cur.parentNode;
    }
    return null;
  }

  querySelector(selector: string): MinimalElement | null {
    for (const child of this.children) {
      if (matchesSelector(child, selector)) return child;
      const found = child.querySelector(selector);
      if (found) return found;
    }
    return null;
  }
}

function matchesSelector(el: MinimalElement, selector: string): boolean {
  if (selector === "dialog") return el.tagName === "DIALOG";
  if (selector === "dialog[open]") return el.tagName === "DIALOG" && el.open;
  if (selector === "button:not(:disabled)") return el.tagName === "BUTTON" && !el.disabled;
  if (selector.startsWith(".")) {
    const cls = selector.slice(1);
    return el.className.split(/\s+/).includes(cls);
  }
  const attrMatch = /^\[([a-zA-Z0-9_-]+)="([^"]*)"\]$/.exec(selector);
  if (attrMatch) {
    return el.getAttribute(attrMatch[1]) === attrMatch[2];
  }
  return el.tagName === selector.toUpperCase();
}

class MinimalDocument {
  nodeType = 9;
  nodeName = "#document";
  documentElement: MinimalElement;
  body: MinimalElement;
  activeElement: MinimalElement;
  listeners = new Map<string, ListenerEntry[]>();
  defaultView: unknown = null;

  constructor() {
    this.documentElement = new MinimalElement("html", this);
    this.body = new MinimalElement("body", this);
    this.documentElement.appendChild(this.body);
    this.activeElement = this.body;
  }

  createElement(tag: string): MinimalElement {
    return new MinimalElement(tag, this);
  }

  createElementNS(ns: string, tag: string): MinimalElement {
    return new MinimalElement(tag, this, ns);
  }

  createTextNode(text: string): MinimalText {
    return new MinimalText(text, this);
  }

  createComment(text: string): MinimalNode {
    const c = new MinimalNode(8, "#comment", this);
    c.nodeValue = text;
    return c;
  }

  addEventListener(type: string, fn: (ev: MinimalEvent) => void, options?: boolean | { capture?: boolean }): void {
    const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
    const list = this.listeners.get(type) ?? [];
    list.push({ fn, capture });
    this.listeners.set(type, list);
  }

  removeEventListener(type: string, fn: (ev: MinimalEvent) => void, options?: boolean | { capture?: boolean }): void {
    const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
    const list = this.listeners.get(type);
    if (!list) return;
    this.listeners.set(
      type,
      list.filter(item => !(item.fn === fn && item.capture === capture)),
    );
  }

  querySelector(selector: string): MinimalElement | null {
    return this.documentElement.querySelector(selector);
  }
}

function makeEvent(type: string, extra: Partial<MinimalEvent> = {}): MinimalEvent {
  return {
    type,
    bubbles: true,
    cancelable: true,
    defaultPrevented: false,
    target: null,
    currentTarget: null,
    isTrusted: true,
    ...extra,
    preventDefault() {
      if (this.cancelable) this.defaultPrevented = true;
    },
    stopPropagation() {
      this._stopped = true;
    },
    stopImmediatePropagation() {
      this._stopped = true;
      this._immediateStopped = true;
    },
  };
}

function installMinimalDom() {
  const g = globalThis as Record<string, unknown>;
  const saved = {
    window: g.window,
    document: g.document,
    HTMLElement: g.HTMLElement,
    HTMLButtonElement: g.HTMLButtonElement,
    HTMLSelectElement: g.HTMLSelectElement,
    HTMLDialogElement: g.HTMLDialogElement,
    HTMLIFrameElement: g.HTMLIFrameElement,
    Node: g.Node,
    IS_REACT_ACT_ENVIRONMENT: g.IS_REACT_ACT_ENVIRONMENT,
  };
  class MinimalIFrameElement extends MinimalElement {}
  const doc = new MinimalDocument();
  const win = {
    document: doc,
    navigator: { userAgent: "node" },
    HTMLElement: MinimalElement,
    HTMLButtonElement: MinimalElement,
    HTMLSelectElement: MinimalElement,
    HTMLDialogElement: MinimalElement,
    HTMLIFrameElement: MinimalIFrameElement,
    Node: MinimalNode,
    setInterval: globalThis.setInterval.bind(globalThis),
    clearInterval: globalThis.clearInterval.bind(globalThis),
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
    addEventListener: () => {},
    removeEventListener: () => {},
    matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }),
  };
  doc.defaultView = win;
  g.window = win;
  g.document = doc;
  g.Node = MinimalNode;
  g.HTMLElement = MinimalElement;
  g.HTMLButtonElement = MinimalElement;
  g.HTMLSelectElement = MinimalElement;
  g.HTMLDialogElement = MinimalElement;
  g.HTMLIFrameElement = MinimalIFrameElement;
  g.IS_REACT_ACT_ENVIRONMENT = true;

  return {
    document: doc,
    touchTap(el: MinimalElement) {
      el.dispatchEvent(makeEvent("pointerdown"));
      el.dispatchEvent(makeEvent("click"));
    },
    pressKey(el: MinimalElement, key: string) {
      const ok = el.dispatchEvent(makeEvent("keydown", { key, code: key }));
      if (ok && key === "Escape") {
        const dialog = el.closest("dialog");
        if (dialog && dialog.open) {
          dialog.dispatchEvent(makeEvent("cancel", { bubbles: false }));
        }
      }
    },
    changeSelect(el: MinimalElement, nextValue: string) {
      el.value = nextValue;
      el.dispatchEvent(makeEvent("change"));
    },
    restore() {
      for (const [key, value] of Object.entries(saved)) {
        if (value === undefined) delete g[key];
        else g[key] = value;
      }
    },
  };
}
