import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";
import { JobDrawer, JobsPage } from "./JobsPage";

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
          return { status: 403, body: { error: "The password is wrong." } };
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
