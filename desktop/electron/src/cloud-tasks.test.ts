import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { remoteSessionsEnabled } from "./bridge";
import {
  createCloudTask,
  listCloudEnvironments,
  listCloudTasks,
  readCloudAuth,
  readCloudTask,
  validateCloudBaseUrl,
} from "./cloud-tasks";

const tempDirs: string[] = [];

function makeHome(configToml?: string, authJson?: unknown): { home: string; codexHome: string } {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-cloud-tasks-test-"));
  tempDirs.push(home);
  const codexHome = path.join(home, ".ragon");
  fs.mkdirSync(codexHome, { recursive: true });
  if (configToml !== undefined) fs.writeFileSync(path.join(codexHome, "config.toml"), configToml);
  if (authJson !== undefined) fs.writeFileSync(path.join(codexHome, "auth.json"), JSON.stringify(authJson));
  return { home, codexHome };
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop();
    if (dir) fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("remote_sessions switch gate", () => {
  it("stays off by default when missing, false or non-boolean", async () => {
    expect(remoteSessionsEnabled(null)).toBe(false);
    const missing = makeHome();
    expect(remoteSessionsEnabled(missing.codexHome)).toBe(false);
    const explicitOff = makeHome("[features]\nremote_sessions = false\n", { OPENAI_API_KEY: "tok-1" });
    expect(remoteSessionsEnabled(explicitOff.codexHome)).toBe(false);
    const stringVal = makeHome('[features]\nremote_sessions = "true"\n', { OPENAI_API_KEY: "tok-1" });
    expect(remoteSessionsEnabled(stringVal.codexHome)).toBe(false);

    const transport = vi.fn();
    const listed = await listCloudEnvironments(explicitOff.codexHome, explicitOff.home, {
      httpTransport: transport,
      httpsTransport: transport,
    });
    expect(listed).toEqual({ enabled: false, environments: [], error: null });
    await expect(
      createCloudTask(
        explicitOff.codexHome,
        explicitOff.home,
        { environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "fix test" },
        { httpTransport: transport, httpsTransport: transport },
      ),
    ).rejects.toThrow("Remote sessions are switched off.");
    await expect(
      readCloudTask(
        explicitOff.codexHome,
        explicitOff.home,
        { id: "task_1", environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "fix test" },
        { httpTransport: transport, httpsTransport: transport },
      ),
    ).rejects.toThrow("Remote sessions are switched off.");
    expect(transport).not.toHaveBeenCalled();
  });

  it("enables only when [features] remote_sessions = true", () => {
    const on = makeHome("[features]\nremote_sessions = true\n");
    expect(remoteSessionsEnabled(on.codexHome)).toBe(true);
  });
});

describe("cloud base URL and credential rules", () => {
  it("accepts HTTPS primary nodes and loopback HTTP while refusing vendor hosts and remote HTTP", () => {
    expect(validateCloudBaseUrl("https://primary.local:8000/backend-api/")).toBe("https://primary.local:8000/backend-api");
    expect(validateCloudBaseUrl("https://primary.local:8000")).toBe("https://primary.local:8000/backend-api");
    expect(validateCloudBaseUrl("http://127.0.0.1:18080/backend-api")).toBe("http://127.0.0.1:18080/backend-api");
    expect(validateCloudBaseUrl("http://localhost:8000/")).toBe("http://localhost:8000/backend-api");

    for (const bad of [
      "https://chatgpt.com/backend-api",
      "https://chat.openai.com/backend-api",
      "https://api.openai.com/backend-api",
      "http://primary.local:8000/backend-api",
      "https://user:pass@primary.local:8000/backend-api",
      "https://primary.local:8000/backend-api?x=1",
      "https://primary.local:8000/backend-api/../admin",
      "https://primary.local:8000/backend-api/%2E%2e/admin",
      "https://primary.local:8000/backend-api\\..\\admin",
    ]) {
      expect(() => validateCloudBaseUrl(bad), bad).toThrow();
    }
  });

  it("reads active v2 auth.json tokens and requires a pinned CA for HTTPS", async () => {
    const { home, codexHome } = makeHome(
      'chatgpt_base_url = "https://primary.local:8000/backend-api/"\n[features]\nremote_sessions = true\n',
      {
        version: 2,
        active: "node-primary",
        entries: {
          "node-primary": { tokens: { access_token: "jwt-token-abc" } },
        },
      },
    );
    expect(readCloudAuth(codexHome, {})).toEqual({ token: "jwt-token-abc", activeNodeId: "node-primary" });

    // Without nodes/node-primary/ca.pem, HTTPS fails closed before dialling.
    const httpsTransport = vi.fn();
    await expect(
      createCloudTask(
        codexHome,
        home,
        { environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "run" },
        { env: {}, httpsTransport },
      ),
    ).rejects.toThrow("The primary node's certificate is not pinned.");
    expect(httpsTransport).not.toHaveBeenCalled();

    // Pinning the CA allows the HTTPS transport with the pinned PEM and bearer header.
    const pinDir = path.join(codexHome, "nodes", "node-primary");
    fs.mkdirSync(pinDir, { recursive: true });
    const fakePem = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
    fs.writeFileSync(path.join(pinDir, "ca.pem"), fakePem);
    httpsTransport.mockResolvedValueOnce({ status: 200, body: JSON.stringify({ id: "task_abc123" }) });
    const created = await createCloudTask(
      codexHome,
      home,
      { environmentId: "env_1", environmentLabel: "Alpha", branch: "feature/x", prompt: "ship feature" },
      { env: {}, httpsTransport },
    );
    expect(created.id).toBe("task_abc123");
    expect(httpsTransport).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "POST",
        url: "https://primary.local:8000/backend-api/wham/tasks",
        ca: fakePem,
        headers: expect.objectContaining({ Authorization: "Bearer jwt-token-abc" }),
      }),
    );
  });

  // Tracker #2469: a primary shows its machine's own authority at its model port and the cluster's at
  // its door; the launcher keeps the one that is not the pin beside it.
  const pem = (body: string) => `-----BEGIN CERTIFICATE-----\n${body}\n-----END CERTIFICATE-----\n`;
  it.each([
    ["first met at its door, used at its model port", ":8000", { "ca.pem": pem("PIN"), "machine-ca.pem": pem("MACHINE") }, pem("MACHINE")],
    ["first met at its door, used there", "", { "ca.pem": pem("PIN"), "machine-ca.pem": pem("MACHINE") }, pem("PIN")],
    ["first met at its model port, used at its door", "", { "ca.pem": pem("PIN"), "door-ca.pem": pem("DOOR") }, pem("DOOR")],
    ["whose pin is gone", ":8000", { "machine-ca.pem": pem("MACHINE"), "door-ca.pem": pem("DOOR") }, null],
  ])("sends a task to a primary %s, by the authority that port shows", async (_case, port, kept, shown) => {
    const { home, codexHome } = makeHome(
      `chatgpt_base_url = "https://primary.local${port}/backend-api/"\n[features]\nremote_sessions = true\n`,
      { version: 2, active: "node-primary", entries: { "node-primary": { tokens: { access_token: "jwt-token-abc" } } } },
    );
    const folder = path.join(codexHome, "nodes", "node-primary");
    fs.mkdirSync(folder, { recursive: true });
    for (const [file, body] of Object.entries(kept)) fs.writeFileSync(path.join(folder, file), body);
    const httpsTransport = vi.fn(async (_request: { ca: string }) => ({ status: 200, body: JSON.stringify({ id: "task_abc123" }) }));
    const sent = createCloudTask(
      codexHome,
      home,
      { environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "run" },
      { env: {}, httpsTransport },
    );
    if (shown) await sent;
    else await expect(sent).rejects.toThrow("The primary node's certificate is not pinned.");
    expect(httpsTransport.mock.calls.map(([request]) => request.ca)).toEqual(shown ? [shown] : []);
  });
});

describe("end-to-end cloud lifecycle over loopback HTTP", () => {
  it("lists environments, submits a task with environment and branch, and follows status through diff", async () => {
    let pollCount = 0;
    let submittedBody: Record<string, unknown> | null = null;
    const diff = "diff --git a/hello.txt b/hello.txt\nnew file mode 100644\n--- /dev/null\n+++ b/hello.txt\n@@ -0,0 +1 @@\n+from cloud\n";

    const server = http.createServer((req, res) => {
      expect(req.headers.authorization).toBe("Bearer loopback-bearer");
      if (req.method === "GET" && req.url === "/backend-api/wham/environments") {
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify([
            { id: "env_alpha", label: "Alpha Env", is_pinned: false, task_count: 1 },
            { id: "env_beta", label: "Beta Env", is_pinned: true, task_count: 3 },
          ]),
        );
        return;
      }
      if (req.method === "POST" && req.url === "/backend-api/wham/tasks") {
        const chunks: Buffer[] = [];
        req.on("data", (chunk: Buffer) => chunks.push(chunk));
        req.on("end", () => {
          submittedBody = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(JSON.stringify({ task: { id: "task_99" }, id: "task_99" }));
        });
        return;
      }
      if (req.method === "GET" && req.url === "/backend-api/wham/tasks/task_99") {
        pollCount += 1;
        const done = pollCount >= 2;
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(
          JSON.stringify({
            current_user_turn: {
              id: "task_99_u",
              turn_status: "completed",
              input_items: [{ type: "message", role: "user", content: [{ content_type: "text", text: "Add hello.txt" }] }],
              output_items: [],
            },
            current_assistant_turn: {
              id: "task_99_a",
              turn_status: done ? "completed" : "in_progress",
              input_items: [],
              output_items: done
                ? [{ type: "message", role: "assistant", content: [{ content_type: "text", text: "Created hello.txt." }] }]
                : [],
            },
            current_diff_task_turn: done
              ? {
                  id: "task_99_d",
                  turn_status: "completed",
                  output_items: [{ type: "pr", output_diff: { diff } }],
                }
              : null,
          }),
        );
        return;
      }
      res.writeHead(404);
      res.end();
    });

    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", () => resolve()));
    try {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      const { home, codexHome } = makeHome(
        `chatgpt_base_url = "http://127.0.0.1:${port}/backend-api/"\n[features]\nremote_sessions = true\n`,
        { OPENAI_API_KEY: "loopback-bearer" },
      );

      const envs = await listCloudEnvironments(codexHome, home, { env: {} });
      expect(envs).toEqual({
        enabled: true,
        error: null,
        environments: [
          { id: "env_alpha", label: "Alpha Env", isPinned: false, taskCount: 1 },
          { id: "env_beta", label: "Beta Env", isPinned: true, taskCount: 3 },
        ],
      });

      const task = await createCloudTask(
        codexHome,
        home,
        { environmentId: "env_beta", environmentLabel: "Beta Env", branch: "release/0.9.12", prompt: "Add hello.txt" },
        { env: {} },
      );
      expect(submittedBody).toEqual({
        new_task: { environment_id: "env_beta", branch: "release/0.9.12" },
        input_items: [
          { type: "message", role: "user", content: [{ content_type: "text", text: "Add hello.txt" }] },
        ],
      });
      expect(task.status).toBe("pending");

      const running = await readCloudTask(codexHome, home, task, { env: {} });
      expect(running.status).toBe("in_progress");
      expect(running.diff).toBe("");

      const completed = await readCloudTask(codexHome, home, task, { env: {} });
      expect(completed.status).toBe("completed");
      expect(completed.assistantMessages).toEqual(["Created hello.txt."]);
      expect(completed.diff).toBe(diff);
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });
});

describe("the list of earlier tasks", () => {
  const list = async (reply: { status: number; body: unknown } | Error, switchOn = true, cursor: string | null = null) => {
    const { home, codexHome } = makeHome(`[features]\nremote_sessions = ${switchOn}\n`, { OPENAI_API_KEY: "tok-1" });
    const transport = vi.fn(async (_request: { url: string }) => {
      if (reply instanceof Error) throw reply;
      return { status: reply.status, body: JSON.stringify(reply.body) };
    });
    return { answer: await listCloudTasks(codexHome, home, cursor, { env: {}, httpTransport: transport }), transport };
  };
  const row = (id: unknown, turn_status: string, more: object = {}) => ({
    id, title: `Title of ${String(id)}`, task_status_display: { environment_label: "Alpha", latest_turn_status_display: { turn_status } }, ...more,
  });

  it("keeps the primary's order, drops archived and malformed rows, and names a task without a title by its id", async () => {
    const { answer } = await list({ status: 200, body: { items: [
      row("task_2", "in_progress"), row("../x", "completed"), null, row("task_0", "completed", { archived: true }), row("task_1", "completed", { title: " ", task_status_display: null }),
    ], cursor: "20" } });
    expect(answer).toEqual({ enabled: true, error: null, cursor: "20", tasks: [
      { id: "task_2", title: "Title of task_2", environmentLabel: "Alpha", status: "in_progress" },
      { id: "task_1", title: "task_1", environmentLabel: "", status: "pending" },
    ] });
  });

  it("answers with the reason when the primary refuses or cannot be reached, and asks nothing while switched off", async () => {
    expect((await list({ status: 401, body: { error: { message: "Sign in again." } } })).answer).toEqual({ enabled: true, tasks: [], cursor: null, error: "Sign in again." });
    expect((await list(new Error("The primary node could not be reached."))).answer.error).toBe("The primary node could not be reached.");
    const off = await list({ status: 200, body: { items: [row("task_1", "completed")] } }, false);
    expect(off.answer).toEqual({ enabled: false, tasks: [], cursor: null, error: null });
    expect(off.transport).not.toHaveBeenCalled();
  });

  it("asks for the page the primary's cursor names, and says when there is none after it", async () => {
    const page = (cursor: unknown) => ({ status: 200, body: { items: [row("task_1", "completed")], cursor } });
    const asked = async (from: string | null, next: unknown) => {
      const { answer, transport } = await list(page(next), true, from);
      return [new URL(transport.mock.calls[0][0].url).search, answer.cursor];
    };
    expect(await asked(null, "20")).toEqual(["?limit=20", "20"]);
    expect(await asked("20", "40")).toEqual(["?limit=20&cursor=20", "40"]);
    expect(await asked("40", null)).toEqual(["?limit=20&cursor=40", null]);
    expect(await asked("a&limit=1", "b")).toEqual(["?limit=20&cursor=a%26limit%3D1", "b"]);
    // A page that names itself, or no page at all, is not offered.
    for (const next of ["20", "", 40, undefined, "x".repeat(257)]) expect((await asked("20", next))[1]).toBeNull();
  });

  it("a task opened from the list keeps its branch unknown", async () => {
    const { home, codexHome } = makeHome("[features]\nremote_sessions = true\n", { OPENAI_API_KEY: "tok-1" });
    const task = await readCloudTask(codexHome, home, { id: "task_1", environmentId: "", environmentLabel: "Alpha", branch: "", prompt: "Title" }, {
      env: {}, httpTransport: async () => ({ status: 200, body: JSON.stringify({ current_assistant_turn: { turn_status: "completed" } }) }),
    });
    expect(task).toMatchObject({ branch: "", environmentLabel: "Alpha", status: "completed" });
  });
});
