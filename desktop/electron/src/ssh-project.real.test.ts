import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs/promises";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, it } from "vitest";
import { WebSocketServer } from "ws";
import { Asked } from "../../ui/src/approval-scope";
import { RpcClient } from "../../ui/src/rpc";
import type { ServerNotification } from "../../ui/src/protocol/ServerNotification";
import { requireReal } from "./real-ragon";
import { SshProject, sshProjectTarget } from "./ssh-project";

const folders: string[] = [];
const folder = async (parent = os.tmpdir()) => {
  const name = await fs.mkdtemp(path.join(parent, "ragon-ssh-"));
  folders.push(name);
  return name;
};
afterEach(async () => {
  for (const name of folders.splice(0).reverse()) await fs.rm(name, { recursive: true, force: true });
});

it("keeps SSH execution disabled even if the project explicitly requests it", async () => {
  const home = await folder();
  const project = new SshProject(home, () => {}, () => {});
  for (const config of ["", "[features]\nremote_sessions = false\n"]) {
    await fs.writeFile(path.join(home, "config.toml"), config);
    await expect(project.open("unused-ssh", "fixture", "/project")).rejects.toThrow("SSH projects are disabled");
  }
});

it("takes every alias OpenSSH does, never an option", () => {
  for (const host of ["fixture", "_fixture", "gb10.lan", "a_b-c"]) {
    expect(sshProjectTarget(host, "/project")).toEqual({ host, cwd: "/project" });
  }
  for (const host of ["-oProxyCommand=x", ".hidden", "user@host", "a b", ""]) {
    expect(() => sshProjectTarget(host, "/project")).toThrow("Enter a host name");
  }
});

it.skipIf(process.platform === "win32").fails("routes only project subagent approvals (bug #6368)", async () => {
  const home = await folder();
  await fs.writeFile(path.join(home, "config.toml"), "[features]\nremote_sessions = true\n");
  const server = http.createServer();
  const sockets = new WebSocketServer({ server });
  const serving = once(server, "listening");
  server.listen(0, "127.0.0.1");
  const client = new RpcClient({ send: async (message) => project.send(message) });
  const project = new SshProject(home, (message) => client.receive(message), (reason) => client.fail(reason));
  const shown: string[] = [];
  client.onServerRequest = (request) => { shown.push(String(request.id)); };
  try {
    await serving;
    sockets.on("connection", (socket) => socket.on("message", (data) => {
      const { id, method } = JSON.parse(data.toString());
      const emit = (value: unknown) => socket.send(JSON.stringify(value));
      if (method === "thread/start") {
        emit({ id, result: { thread: { id: "parent", cwd: "/project" } } });
      } else if (method === "turn/start") {
        emit({ method: "item/completed", params: { threadId: "parent", turnId: "turn", item: {
          type: "collabAgentToolCall", tool: "spawnAgent", senderThreadId: "parent",
          receiverThreadIds: ["child"], id: "spawn", status: "completed",
        } } });
        for (const threadId of ["other-project", "child"]) {
          emit({ id: threadId, method: "item/commandExecution/requestApproval",
            params: { threadId, turnId: "child-turn", itemId: "command", command: "true" } });
        }
        emit({ id, result: { turn: { id: "turn" } } });
      }
    }));
    const port = (server.address() as AddressInfo).port;
    const fixture = path.join(home, "fixture.cjs");
    const executable = path.join(home, "ssh");
    await fs.writeFile(executable, `#!/bin/sh\nexec "${process.execPath}" "${fixture}"\n`, { mode: 0o700 });
    await fs.writeFile(fixture, `
      process.stdout.write("RAGON_PROJECT_CWD=/project\\n");
      const socket = require("node:net").connect(${port}, "127.0.0.1");
      process.stdin.pipe(socket);
      socket.pipe(process.stdout);
      socket.on("close", () => process.exit(0));
    `);
    await project.open(executable, "fixture", "/project");
    const { thread } = await client.request("thread/start", {});
    await client.request("turn/start", {
      threadId: thread.id, input: [{ type: "text", text: "start fixture", text_elements: [] }],
    });
    expect(shown).not.toContain("other-project");
    expect(shown).toEqual(["child"]);
  } finally {
    project.close();
    for (const socket of sockets.clients) socket.terminate();
    sockets.close();
    server.close();
  }
});

it.skipIf(process.platform === "win32")("bug #5658: SSH Stop cleans only the selected remote thread's terminals", async () => {
  const home = await folder();
  await fs.writeFile(path.join(home, "config.toml"), "[features]\nremote_sessions = true\n");
  const child = spawn(process.execPath, ["-e", "setInterval(() => {}, 1000)"], { stdio: "ignore" });
  const exited = once(child, "exit");
  const server = http.createServer();
  const sockets = new WebSocketServer({ server });
  const serving = once(server, "listening");
  server.listen(0, "127.0.0.1");
  const client = new RpcClient({ send: async (message) => project.send(message) });
  const project = new SshProject(home, (message) => client.receive(message), (reason) => client.fail(reason));
  try {
    await serving;
    sockets.on("connection", (socket) => socket.on("message", (data) => {
      const { id, method, params } = JSON.parse(data.toString());
      const send = (result: unknown) => socket.send(JSON.stringify({ id, result }));
      if (method === "thread/start") {
        send({ thread: { id: "remote-thread", cwd: "/project" } });
      } else if (method === "turn/start") {
        send({ turn: { id: "remote-turn" } });
      } else if (method === "turn/interrupt") {
        send({});
      } else if (method === "thread/backgroundTerminals/clean") {
        if (params.threadId !== "remote-thread") throw new Error("Cleanup escaped the selected thread");
        child.kill();
        void exited.then(() => send({}));
      }
    }));

    const port = (server.address() as AddressInfo).port;
    const fixture = path.join(home, "fixture.cjs");
    const executable = path.join(home, "ssh");
    await fs.writeFile(executable, `#!/bin/sh\nexec "${process.execPath}" "${fixture}"\n`, { mode: 0o700 });
    await fs.writeFile(fixture, `
      process.stdout.write("RAGON_PROJECT_CWD=/project\\n");
      const socket = require("node:net").connect(${port}, "127.0.0.1");
      process.stdin.pipe(socket);
      socket.pipe(process.stdout);
      socket.on("close", () => process.exit(0));
    `);
    expect(await project.open(executable, "fixture", "/project")).toBe("/project");
    const { thread } = await client.request("thread/start", {});
    const { turn } = await client.request("turn/start", {
      threadId: thread.id, input: [{ type: "text", text: "start fixture", text_elements: [] }],
    });
    expect(child.exitCode).toBeNull();
    expect(child.signalCode).toBeNull();
    await expect(client.request("thread/backgroundTerminals/clean", { threadId: "another-thread" })).rejects.toThrow("Select an SSH project thread.");
    expect(child.signalCode).toBeNull();

    await client.interruptTurn(thread.id, turn.id);
    expect(child.signalCode).toBe("SIGTERM");
  } finally {
    project.close();
    for (const socket of sockets.clients) socket.terminate();
    sockets.close();
    server.close();
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exited;
  }
});

const binary = process.env.RAGON_SSH_PROOF_BIN;
const fixtureHome = process.env.RAGON_SSH_PROOF_HOME;
if (requireReal() && !(binary && fixtureHome)) {
  throw new Error("RAGON_REQUIRE_REAL=1 but RAGON_SSH_PROOF_BIN and RAGON_SSH_PROOF_HOME are not both set");
}

// This opt-in proof must run in a disposable account and a private network namespace.
// scripts/ci/ssh_project_proof.sh is that runner: it supplies the passwd home and the sshd runtime directory.
it.skipIf(!binary || !fixtureHome)("starts a real SSH-hosted turn, updates its fixture and resumes the same thread", async () => {
  const home = fixtureHome as string;
  expect(os.userInfo().homedir).toBe(home);
  const remote = path.join(home, "project's files");
  const backing = await folder(home);
  await fs.mkdir(remote);
  const local = path.join(remote, "fixture.txt");
  const remoteFixture = path.join(backing, "fixture.txt");
  await fs.writeFile(local, "LOCAL ONLY");
  await fs.writeFile(remoteFixture, "REMOTE ORIGINAL");
  const appHome = await folder(home);
  await fs.writeFile(path.join(appHome, "config.toml"), "[features]\nremote_sessions = true\n");
  const agentHome = path.join(home, ".ragon");
  await fs.mkdir(agentHome);
  await fs.writeFile(path.join(agentHome, "config.toml"), 'approval_policy = "on-request"\n[projects.' + JSON.stringify(remote) + ']\ntrust_level = "trusted"\n');
  await fs.mkdir(path.join(home, ".local", "bin"), { recursive: true });
  await fs.symlink(binary as string, path.join(home, ".local", "bin", "ragon"));

  const prompt = "Read and update the fixture.";
  const outputs: string[] = [];
  let requests = 0;
  const model = http.createServer(async (req, res) => {
    if (req.method === "GET" && req.url === "/v1/models") {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ object: "list", data: [{ id: "fixture-model", object: "model", max_model_len: 32768 }] }));
      return;
    }
    if (req.method !== "POST" || req.url !== "/v1/responses") {
      res.writeHead(404).end();
      return;
    }
    const chunks: Buffer[] = [];
    for await (const chunk of req) chunks.push(Buffer.from(chunk));
    const input = JSON.parse(Buffer.concat(chunks).toString()).input as Array<{ type: string; output?: unknown }>;
    const output = input.slice().reverse().find((entry) => entry.type.endsWith("call_output"));
    if (output) outputs.push(JSON.stringify(output.output));
    const index = ++requests;
    // By content, not arrival: ragon's own memory agent asks the same model, sometimes first.
    const item = !output && JSON.stringify(input.at(-1)).includes(prompt) ? {
      type: "function_call", name: "exec_command", call_id: "fixture-call",
      arguments: JSON.stringify({ cmd: "cat fixture.txt && printf 'REMOTE UPDATED' > fixture.txt" }),
    } : {
      type: "message", role: "assistant", id: `msg-${index}`, content: [{ type: "output_text", text: "Fixture updated." }],
    };
    const id = `response-${index}`;
    const events = [
      { type: "response.created", response: { id } },
      { type: "response.output_item.done", item },
      { type: "response.completed", response: { id, usage: { input_tokens: 10, output_tokens: 5, total_tokens: 15, input_tokens_details: null, output_tokens_details: null } } },
    ];
    res.writeHead(200, { "Content-Type": "text/event-stream" }).end(events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join(""));
  });
  const serving = once(model, "listening");
  model.listen(0, "127.0.0.1");
  await serving;
  const endpoint = `http://127.0.0.1:${(model.address() as AddressInfo).port}`;
  const sessions: SshProject[] = [];
  try {
    const keys = await folder(home);
    for (const name of ["host", "client"]) {
      execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-f", path.join(keys, name)]);
    }
    await fs.copyFile(path.join(keys, "client.pub"), path.join(keys, "authorized_keys"));
    await fs.chmod(path.join(keys, "authorized_keys"), 0o600);
    const pin = (await fs.readFile(path.join(keys, "host.pub"), "utf8")).split(" ").slice(0, 2).join(" ");
    await fs.writeFile(path.join(keys, "known_hosts"), `fixture ${pin}\n`);
    await fs.writeFile(path.join(keys, "sshd_config"), [
      `HostKey ${keys}/host`, `AuthorizedKeysFile ${keys}/authorized_keys`, "AuthenticationMethods publickey",
      "PasswordAuthentication no", "KbdInteractiveAuthentication no", "UsePAM no", "PermitRootLogin prohibit-password",
      `SetEnv DREAMFERENCE_VLLM_HOST=${endpoint} CODEX_HOME=${agentHome} DREAMFERENCE_ACCOUNTS_ENABLED=0`,
    ].join("\n") + "\n");
    // Give sshd a different file at the very same absolute path. A local agent using the requested
    // cwd would see the sentinel, even if it otherwise behaved exactly like the remote agent.
    const proxy = path.join(keys, "proxy");
    await fs.writeFile(proxy,
      `#!/bin/sh\nexec bwrap --ro-bind / / --dev-bind /dev /dev --bind /proc /proc --bind /tmp /tmp --bind "${home}" "${home}" --bind "${backing}" "${remote}" -- /usr/sbin/sshd -i -e -f "${keys}/sshd_config"\n`,
      { mode: 0o700 },
    );
    await fs.writeFile(path.join(keys, "ssh_config"), [
      "Host fixture", `User ${os.userInfo().username}`, `IdentityFile ${keys}/client`, `UserKnownHostsFile ${keys}/known_hosts`,
      "GlobalKnownHostsFile /dev/null", "IdentitiesOnly yes",
      `ProxyCommand ${proxy}`,
    ].join("\n") + "\n");
    const ssh = path.join(keys, "ssh");
    await fs.writeFile(ssh, `#!/bin/sh\nexec /usr/bin/ssh -F "${keys}/ssh_config" "$@"\n`, { mode: 0o700 });

    const attach = async () => {
      const client = new RpcClient({ send: async (message) => project.send(message) });
      const project = new SshProject(appHome, (message) => client.receive(message), (reason) => client.fail(reason));
      sessions.push(project);
      expect(await project.open(ssh, "fixture", remote)).toBe(remote);
      await client.request("initialize", { clientInfo: { name: "fixture", title: null, version: "1" }, capabilities: null });
      await client.initialized();
      return { client, project };
    };
    // Two windows open the host at once: neither a missing agent nor its first start may be raced.
    const [first, other] = await Promise.all([attach(), attach()]);
    other.project.close();
    const { thread } = await first.client.request("thread/start", {});
    expect(thread.cwd).toBe(remote);
    const finished = new Promise<Extract<ServerNotification, { method: "turn/completed" }>["params"]["turn"]>((resolve) => {
      first.client.onNotification = (event) => {
        if (event.method === "turn/completed") resolve(event.params.turn);
      };
    });
    const asked = new Asked();
    first.client.onMessage = (message) => void asked.take(message);
    first.client.onServerRequest = (request) => {
      if (request.method === "item/commandExecution/requestApproval") void first.client.respond(request.id, { decision: "accept" }, asked.seen(request.id) ?? undefined);
    };
    // Another agent's request reaches the model before the turn's: it must not take the tool call.
    const stranger = await fetch(`${endpoint}/v1/responses`, {
      method: "POST",
      body: JSON.stringify({ input: [{ type: "message", role: "user", content: [{ type: "input_text", text: "Memory Writing Agent: Phase 2" }] }] }),
    });
    expect(await stranger.text()).toContain("Fixture updated.");
    await first.client.request("turn/start", { threadId: thread.id, input: [{ type: "text", text: prompt, text_elements: [] }] });
    const turn = await finished;
    expect(turn.status, turn.error?.message).toBe("completed");
    expect(outputs.join("\n")).toContain("REMOTE ORIGINAL");
    expect(await fs.readFile(remoteFixture, "utf8")).toBe("REMOTE UPDATED");
    expect(await fs.readFile(local, "utf8")).toBe("LOCAL ONLY");
    first.project.close();

    const second = await attach();
    expect((await second.client.request("thread/list", {})).data.map((entry) => entry.id)).toContain(thread.id);
    const resumed = await second.client.request("thread/resume", { threadId: thread.id });
    expect(resumed.thread.id).toBe(thread.id);
    expect(resumed.thread.turns.map((entry) => entry.id)).toContain(turn.id);
  } finally {
    for (const session of sessions) session.close();
    try {
      execFileSync(binary as string, ["app-server", "daemon", "stop"], {
        env: { ...process.env, HOME: home, CODEX_HOME: agentHome, DREAMFERENCE_VLLM_HOST: endpoint },
        timeout: 15_000, stdio: "ignore",
      });
    } catch {
      // The private PID namespace is torn down even if bootstrap failed partway.
    }
    model.closeAllConnections();
    model.close();
  }
}, 120_000);
