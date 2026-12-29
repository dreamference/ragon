import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { AdminTransport } from "./admin-forward";
import { remoteSessionsEnabled } from "./bridge";
import {
  createCloudTask,
  listCloudEnvironments,
  listCloudTasks,
  readCloudAuth,
  readCloudTask,
  validateCloudBaseUrl,
} from "./cloud-tasks";
import { sha256Of, writeSignIn, type TestSignIn } from "./test-sign-in";

const tempDirs: string[] = [];

const pem = (body: string) => `-----BEGIN CERTIFICATE-----\n${body}\n-----END CERTIFICATE-----\n`;
const KEY: TestSignIn = { primary: "node-primary", authority: pem("MIIB"), key: "tok-1" };
const ACCOUNT: TestSignIn = { primary: "node-primary", authority: pem("MIIB"), accessToken: "jwt-token-abc" };

function makeHome(configToml?: string, signIn?: TestSignIn): { home: string; codexHome: string } {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-cloud-tasks-test-"));
  tempDirs.push(home);
  const codexHome = path.join(home, ".ragon");
  fs.mkdirSync(codexHome, { recursive: true });
  if (configToml !== undefined) fs.writeFileSync(path.join(codexHome, "config.toml"), configToml);
  if (signIn) writeSignIn(codexHome, signIn);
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
    const explicitOff = makeHome("[features]\nremote_sessions = false\n", KEY);
    expect(remoteSessionsEnabled(explicitOff.codexHome)).toBe(false);
    const stringVal = makeHome('[features]\nremote_sessions = "true"\n', KEY);
    expect(remoteSessionsEnabled(stringVal.codexHome)).toBe(false);

    const transport = vi.fn();
    const listed = await listCloudEnvironments(explicitOff.codexHome, explicitOff.home, {
      transport,
    });
    expect(listed).toEqual({ enabled: false, environments: [], error: null });
    await expect(
      createCloudTask(
        explicitOff.codexHome,
        explicitOff.home,
        { environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "fix test" },
        { transport },
      ),
    ).rejects.toThrow("Remote sessions are switched off.");
    await expect(
      readCloudTask(
        explicitOff.codexHome,
        explicitOff.home,
        { id: "task_1", environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "fix test" },
        { transport },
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

  const RUN = { environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "run" };
  const on = (base: string) => `chatgpt_base_url = "${base}/backend-api/"\n[features]\nremote_sessions = true\n`;
  const answers = () => vi.fn<AdminTransport>(async () => ({ status: 200, body: JSON.stringify({ id: "task_abc123" }) }));

  it("sends the stored sign-in only to the primary of its record, proven by the kept certificate", async () => {
    const { home, codexHome } = makeHome(on("https://primary.local:8000"), ACCOUNT);
    expect(readCloudAuth(codexHome, {})).toMatchObject({ token: "jwt-token-abc", primary: { id: "node-primary" } });
    const transport = answers();
    const send = (env: NodeJS.ProcessEnv = {}) => createCloudTask(codexHome, home, RUN, { env, transport });
    expect((await send()).id).toBe("task_abc123");
    expect(transport).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      method: "POST", url: "https://primary.local:8000/backend-api/wham/tasks", ca: pem("MIIB"), node: "node-primary", operatorCa: false,
      headers: expect.objectContaining({ Authorization: "Bearer jwt-token-abc" }),
    }));

    // A certificate a person names is for the key they name: it proves nobody to the stored sign-in.
    transport.mockClear();
    const named = path.join(home, "named.pem");
    fs.writeFileSync(named, pem("NAMED"));
    await send({ CODEX_CA_CERTIFICATE: named });
    expect(transport.mock.calls[0][0]).toMatchObject({ ca: pem("MIIB"), operatorCa: false });
    transport.mockClear();
    fs.writeFileSync(path.join(codexHome, "nodes", "node-primary", "ca.pem"), pem("NAMED"));
    await expect(send({ CODEX_CA_CERTIFICATE: named })).rejects.toThrow("The primary node's certificate is not pinned.");
    fs.rmSync(path.join(codexHome, "primary.json"));
    await expect(send({ CODEX_CA_CERTIFICATE: named })).rejects.toThrow("Not signed in.");
    expect(transport).not.toHaveBeenCalled();
  });

  it("asks a loopback gate over HTTPS, by this machine's own certificate when the record names it", async () => {
    const { home, codexHome } = makeHome(on("http://127.0.0.1:8000"), ACCOUNT);
    fs.rmSync(path.join(codexHome, "nodes"), { recursive: true });
    const tls = path.join(home, ".local", "share", "dreamference", "tls");
    fs.mkdirSync(tls, { recursive: true });
    const transport = answers();
    fs.writeFileSync(path.join(tls, "ca.pem"), pem("AAAA"));
    await expect(createCloudTask(codexHome, home, RUN, { env: {}, transport })).rejects.toThrow("not pinned");
    expect(transport).not.toHaveBeenCalled();
    fs.writeFileSync(path.join(tls, "ca.pem"), pem("MIIB"));
    await createCloudTask(codexHome, home, RUN, { env: {}, transport });
    expect(transport.mock.calls[0][0]).toMatchObject({ url: "https://127.0.0.1:8000/backend-api/wham/tasks", ca: pem("MIIB") });
  });

  it("uses a key given for the run without opening the stored sign-in", async () => {
    const { home, codexHome } = makeHome(on("https://primary.local:8000"), ACCOUNT);
    fs.writeFileSync(path.join(codexHome, "auth.json"), "{");
    const named = path.join(home, "named.pem");
    fs.writeFileSync(named, pem("NAMED"));
    const transport = answers();
    const env = { RAGON_API_KEY: " sk-ragon-run " };
    await createCloudTask(codexHome, home, RUN, { env, transport });
    // A named certificate never takes the place of the authority the record names.
    await createCloudTask(codexHome, home, RUN, { env: { ...env, CODEX_CA_CERTIFICATE: named, RAGON_CLUSTER_FINGERPRINT: sha256Of(pem("NAMED")) }, transport });
    expect(transport.mock.calls.map(([request]) => [request.headers.Authorization, request.ca, request.node, request.operatorCa ?? false])).toEqual(
      Array(2).fill(["Bearer sk-ragon-run", pem("MIIB"), "node-primary", false]),
    );
  });

  it.each(["sk-other", "tok-1", "sk-ragon-a\nb"])("refuses a key of another shape and leaves the stored sign-in alone (%j)", async (key) => {
    const { home, codexHome } = makeHome(on("https://primary.local:8000"), ACCOUNT);
    const transport = answers();
    const sent = createCloudTask(codexHome, home, RUN, { env: { RAGON_API_KEY: key }, transport });
    await expect(sent).rejects.toThrow("RAGON_API_KEY requires an sk-ragon- key.");
    expect(transport).not.toHaveBeenCalled();
    // One of spaces is none: the stored sign-in is the one of this run.
    await createCloudTask(codexHome, home, RUN, { env: { RAGON_API_KEY: "  " }, transport });
    expect(transport.mock.calls[0][0].headers.Authorization).toBe("Bearer jwt-token-abc");
  });

  it("sends a key given for the run nowhere while the record of the primary cannot be read", async () => {
    const { home, codexHome } = makeHome(on("https://127.0.0.1:8000"), ACCOUNT);
    const data = path.join(home, ".local", "share", "dreamference", "tls");
    fs.mkdirSync(data, { recursive: true });
    fs.writeFileSync(path.join(data, "ca.pem"), pem("MIIB"));
    fs.mkdirSync(path.join(home, ".config", "dreamference"), { recursive: true });
    fs.writeFileSync(path.join(home, ".config", "dreamference", "node-id"), "node-local\n");
    const record = path.join(codexHome, "primary.json");
    const transport = answers();
    const env = { RAGON_API_KEY: "sk-ragon-run", RAGON_CLUSTER_FINGERPRINT: sha256Of(pem("MIIB")) };
    const send = () => createCloudTask(codexHome, home, RUN, { env, transport });
    for (const text of ["{", "{}", "[]", JSON.stringify({ primary_id: "node-primary", authority_sha256: "short" })]) {
      fs.writeFileSync(record, text);
      await expect(send(), text).rejects.toThrow("not pinned");
    }
    fs.rmSync(record);
    fs.mkdirSync(record);
    await expect(send()).rejects.toThrow("not pinned");
    expect(transport).not.toHaveBeenCalled();
    fs.rmdirSync(record);
    await send();
    expect(transport).toHaveBeenCalledOnce();
  });

  it("sends a key given for the run without a record only to a confirmed authority", async () => {
    const { home, codexHome } = makeHome(on("https://primary.local:8000"));
    const named = path.join(home, "named.pem");
    fs.writeFileSync(named, `${pem("NAMED")}${pem("MIIB")}`);
    const transport = answers();
    const env = { RAGON_API_KEY: "sk-ragon-run", CODEX_CA_CERTIFICATE: named };
    const send = (more: NodeJS.ProcessEnv = {}) => createCloudTask(codexHome, home, RUN, { env: { ...env, ...more }, transport });
    const hash = sha256Of(pem("MIIB"));
    // The file alone confirms nobody, and another fingerprint names another authority.
    await expect(send()).rejects.toThrow("not pinned");
    for (const other of [sha256Of(pem("OTHER")), hash.slice(0, 19), hash.slice(0, 40), `${hash}00`]) {
      await expect(send({ RAGON_CLUSTER_FINGERPRINT: other }), other).rejects.toThrow("not pinned");
    }
    expect(transport).not.toHaveBeenCalled();
    const colons = ` ${hash.toUpperCase().match(/../g)!.join(":")} `;
    for (const shown of [hash, colons, hash.slice(0, 20).match(/.{5}/g)!.join("-")]) await send({ RAGON_CLUSTER_FINGERPRINT: shown });
    expect(transport.mock.calls.map(([request]) => [request.ca, request.node, request.operatorCa ?? false])).toEqual(Array(3).fill([pem("MIIB"), null, false]));
    // An authority kept from an earlier meeting needs no file of the person.
    transport.mockClear();
    fs.mkdirSync(path.join(codexHome, "authorities"));
    fs.writeFileSync(path.join(codexHome, "authorities", `${sha256Of(pem("KEPT"))}.pem`), pem("KEPT"));
    await send({ CODEX_CA_CERTIFICATE: "", RAGON_CLUSTER_FINGERPRINT: sha256Of(pem("KEPT")) });
    expect(transport.mock.calls[0][0].ca).toBe(pem("KEPT"));
  });

  it("sends a key given for the run to this machine's own gate only where it is a node", async () => {
    const { home, codexHome } = makeHome(on("http://127.0.0.1:8000"));
    const data = path.join(home, ".local", "share", "dreamference", "tls");
    fs.mkdirSync(data, { recursive: true });
    fs.writeFileSync(path.join(data, "ca.pem"), pem("AAAA"));
    const transport = answers();
    const send = (more: NodeJS.ProcessEnv = {}) => createCloudTask(codexHome, home, RUN, { env: { RAGON_API_KEY: "sk-ragon-run", ...more }, transport });
    await expect(send()).rejects.toThrow("not pinned");
    const settings = path.join(home, ".config", "dreamference");
    fs.mkdirSync(settings, { recursive: true });
    fs.writeFileSync(path.join(settings, "node-id"), "node-local\n");
    await send();
    expect(transport.mock.calls[0][0]).toMatchObject({ url: "https://127.0.0.1:8000/backend-api/wham/tasks", ca: pem("AAAA") });
    await expect(send({ RAGON_CLUSTER_FINGERPRINT: sha256Of(pem("OTHER")) })).rejects.toThrow("not pinned");
    await expect(send({ CODEX_CLOUD_TASKS_BASE_URL: "https://primary.local:8000" })).rejects.toThrow("not pinned");
    expect(transport).toHaveBeenCalledOnce();
  });

  // Tracker #2469: a primary shows its machine's own authority at its model port and the cluster's at
  // its door. The record names both.
  it.each([
    ["used at its model port", ":8000", { "ca.pem": pem("PIN0"), "machine-ca.pem": pem("MACHINE0") }, pem("MACHINE0")],
    ["used at its door", "", { "ca.pem": pem("PIN0"), "machine-ca.pem": pem("MACHINE0") }, pem("PIN0")],
    ["first met at its model port, used at its door", "", { "ca.pem": pem("MACHINE0"), "door-ca.pem": pem("PIN0") }, pem("PIN0")],
    ["whose certificate is not kept", ":8000", { "ca.pem": pem("PIN0"), "door-ca.pem": pem("DOOR") }, null],
  ])("sends a task to a primary %s, by the authority that port shows", async (_case, port, kept, shown) => {
    const { home, codexHome } = makeHome(on(`https://primary.local${port}`), { ...ACCOUNT, authority: pem("PIN0"), machine: pem("MACHINE0") });
    const folder = path.join(codexHome, "nodes", "node-primary");
    for (const file of fs.readdirSync(folder)) fs.rmSync(path.join(folder, file));
    for (const [file, body] of Object.entries(kept)) fs.writeFileSync(path.join(folder, file), body);
    expect(sha256Of(pem("PIN0"))).not.toBe(sha256Of(pem("MACHINE0")));
    const transport = answers();
    const sent = createCloudTask(codexHome, home, RUN, { env: {}, transport });
    if (shown) await sent;
    else await expect(sent).rejects.toThrow("The primary node's certificate is not pinned.");
    expect(transport.mock.calls.map(([request]) => request.ca)).toEqual(shown ? [shown] : []);
  });
});

describe("the life of a cloud task", () => {
  it("lists environments, submits a task with environment and branch, and follows status through diff", async () => {
    let pollCount = 0;
    let submittedBody: Record<string, unknown> | null = null;
    const diff = "diff --git a/hello.txt b/hello.txt\nnew file mode 100644\n--- /dev/null\n+++ b/hello.txt\n@@ -0,0 +1 @@\n+from cloud\n";
    const reply = (body: unknown, status = 200) => ({ status, body: JSON.stringify(body) });
    const transport: AdminTransport = async ({ method, url, headers, body }) => {
      expect(headers.Authorization).toBe("Bearer tok-1");
      const asked = `${method} ${url.replace("https://127.0.0.1:8000", "")}`;
      if (asked === "GET /backend-api/wham/environments") {
        return reply([
          { id: "env_alpha", label: "Alpha Env", is_pinned: false, task_count: 1 },
          { id: "env_beta", label: "Beta Env", is_pinned: true, task_count: 3 },
        ]);
      }
      if (asked === "POST /backend-api/wham/tasks") {
        submittedBody = JSON.parse(body!) as Record<string, unknown>;
        return reply({ task: { id: "task_99" }, id: "task_99" });
      }
      if (asked !== "GET /backend-api/wham/tasks/task_99") return reply({}, 404);
      pollCount += 1;
      const done = pollCount >= 2;
      return reply({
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
          output_items: done ? [{ type: "message", role: "assistant", content: [{ content_type: "text", text: "Created hello.txt." }] }] : [],
        },
        current_diff_task_turn: done ? { id: "task_99_d", turn_status: "completed", output_items: [{ type: "pr", output_diff: { diff } }] } : null,
      });
    };
    const { home, codexHome } = makeHome('chatgpt_base_url = "http://127.0.0.1:8000/backend-api/"\n[features]\nremote_sessions = true\n', KEY);

    const envs = await listCloudEnvironments(codexHome, home, { env: {}, transport });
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
      { env: {}, transport },
    );
    expect(submittedBody).toEqual({
      new_task: { environment_id: "env_beta", branch: "release/0.9.12" },
      input_items: [
        { type: "message", role: "user", content: [{ content_type: "text", text: "Add hello.txt" }] },
      ],
    });
    expect(task.status).toBe("pending");

    const running = await readCloudTask(codexHome, home, task, { env: {}, transport });
    expect(running.status).toBe("in_progress");
    expect(running.diff).toBe("");

    const completed = await readCloudTask(codexHome, home, task, { env: {}, transport });
    expect(completed.status).toBe("completed");
    expect(completed.assistantMessages).toEqual(["Created hello.txt."]);
    expect(completed.diff).toBe(diff);
  });
});

describe("the list of earlier tasks", () => {
  const list = async (reply: { status: number; body: unknown } | Error, switchOn = true, cursor: string | null = null) => {
    const { home, codexHome } = makeHome(`[features]\nremote_sessions = ${switchOn}\n`, KEY);
    const transport = vi.fn(async (_request: { url: string }) => {
      if (reply instanceof Error) throw reply;
      return { status: reply.status, body: JSON.stringify(reply.body) };
    });
    return { answer: await listCloudTasks(codexHome, home, cursor, { env: {}, transport }), transport };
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
    const { home, codexHome } = makeHome("[features]\nremote_sessions = true\n", KEY);
    const task = await readCloudTask(codexHome, home, { id: "task_1", environmentId: "", environmentLabel: "Alpha", branch: "", prompt: "Title" }, {
      env: {}, transport: async () => ({ status: 200, body: JSON.stringify({ current_assistant_turn: { turn_status: "completed" } }) }),
    });
    expect(task).toMatchObject({ branch: "", environmentLabel: "Alpha", status: "completed" });
  });
});
