// The release switch turned off, and on again, in one running app: what was already open ends.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { powerSaveBlocker } from "electron";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import { remoteSessionsEnabled } from "./bridge";
import { RemoteAwake } from "./remote-awake";
import { applyRemoteSwitch, followRemoteSwitch, type RemoteParts } from "./remote-switch";
import { AppServer } from "./server";
import { SshProject } from "./ssh-project";
import { nodeScript } from "./test-ragon";

vi.mock("electron", () => ({ powerSaveBlocker: { start: vi.fn(() => 42), stop: vi.fn() }, powerMonitor: {} }));

let dir = "";
let cleanups: (() => unknown)[] = [];

const switchTo = (value: string) => fs.writeFileSync(path.join(dir, "config.toml"), `[features]\nremote_sessions = ${value}\n`);
const enabled = () => remoteSessionsEnabled(dir);

beforeEach(() => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-remote-switch-"));
  vi.stubEnv("CODEX_HOME", dir);
  switchTo("true");
  // Once: while a server runs, Windows lets nobody write its script again.
  vi.stubEnv("RAGON_BIN", nodeScript(dir, "ragon", agent));
});
afterEach(async () => {
  // A server's stop settles once it holds nothing of the folder any more.
  for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
  vi.unstubAllEnvs();
  vi.clearAllMocks();
  fs.rmSync(dir, { recursive: true, force: true });
});

function parts(own: Partial<RemoteParts> = {}): RemoteParts {
  return {
    enabled, awake: { followSwitch: vi.fn() }, sessions: { switchedOff: vi.fn() }, sshProjects: new Map(),
    closeSshProject: vi.fn(), server: { followRemoteSwitch: vi.fn(async () => {}) }, ...own,
  };
}

/** The app-server's own remote control: a stored choice, a state for this process, and a log of what was asked. */
const agent = `
const fs = require("fs");
const log = require("path").join(process.env.CODEX_HOME, "remote.log");
let status = "disabled", stored = false; const refuse = { enable: 1, disable: 1 };
require("readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  const answer = (body) => console.log(JSON.stringify({ id, ...body }));
  if (!method.startsWith("remoteControl/")) return answer({ result: {} });
  if (params.ephemeral && refuse[method.slice(14)]-- > 0) return answer({ error: { message: "try again" } });
  if (method === "remoteControl/enable") { status = "connected"; if (!params.ephemeral) stored = true; }
  if (method === "remoteControl/disable") { status = "disabled"; if (!params.ephemeral) stored = false; }
  fs.appendFileSync(log, method.slice(14) + (params.ephemeral ? " ephemeral" : "") + " stored=" + stored + "\\n");
  answer({ result: { status, serverName: "host", installationId: "i", environmentId: "e" } });
});
`;
const changes = () => fs.readFileSync(path.join(dir, "remote.log"), "utf8").split("\n").filter((line) => /^(en|dis)able/.test(line));

async function host() {
  const answers: unknown[] = [];
  const server = new AppServer(null, {
    deliver: (message) => { if (message.channel === "work://message") answers.push(message.payload); }, busyChanged: () => {},
  });
  cleanups.push(() => server.stop());
  server.start();
  await server.send({ id: 1, method: "initialize", params: { clientInfo: { name: "test", version: "0" } } });
  await server.send({ method: "initialized" });
  return { server, answers };
}

it("stops hosting in the running server when the switch goes off, and resumes it when it is on again", async () => {
  const { server, answers } = await host();
  expect(await server.remoteSessions({ action: "enable" })).toMatchObject({ status: "connected" });
  cleanups.push(followRemoteSwitch(parts({ server }), 20));

  switchTo("false");
  // Refused at once, before the next look at the file, and the attached computer loses its access.
  await expect(server.remoteSessions({ action: "pair" })).rejects.toThrow("switched off");
  await expect(server.remoteSessions({ action: "enable" })).rejects.toThrow("switched off");
  expect(await server.remoteSessions({ action: "status" })).toBeNull();
  // The stand-in refuses the first time, here and on the way back: it is asked again.
  await vi.waitFor(() => expect(changes()).toEqual(["enable stored=true", "disable ephemeral stored=true"]), 5000);

  // The same process goes on with the person's own work.
  expect(server.running).toBe(true);
  await server.send({ id: 2, method: "thread/list", params: {} });
  await vi.waitFor(() => expect(answers).toContainEqual({ id: 2, result: {} }), 5000);

  switchTo("true");
  await vi.waitFor(() => expect(changes().at(-1)).toBe("enable ephemeral stored=true"), 5000);
  expect(await server.remoteSessions({ action: "status" })).toMatchObject({ status: "connected" });
  expect(changes()).toHaveLength(3);
}, 20_000);

it("resumes nothing over the person's own choice", async () => {
  const { server } = await host();
  await server.remoteSessions({ action: "enable" });
  switchTo("false");
  await expect(server.followRemoteSwitch()).rejects.toThrow("try again");
  await server.followRemoteSwitch();
  switchTo("true");
  // The first resume is refused; the person turns access off before the next one.
  expect(await server.remoteSessions({ action: "disable" })).toMatchObject({ status: "disabled" });
  await server.followRemoteSwitch();
  expect(await server.remoteSessions({ action: "status" })).toMatchObject({ status: "disabled" });
  expect(changes()).toEqual(["enable stored=true", "disable ephemeral stored=true", "disable stored=false"]);
}, 20_000);

it("does not start hosting for a person who had it off, nor in a server started with the switch off", async () => {
  const first = await host();
  switchTo("false");
  await first.server.followRemoteSwitch();
  switchTo("true");
  await first.server.followRemoteSwitch();
  expect(await first.server.remoteSessions({ action: "status" })).toMatchObject({ status: "disabled" });
  expect(changes()).toEqual([]);

  switchTo("false");
  const second = await host();
  switchTo("true");
  await second.server.followRemoteSwitch();
  expect(await second.server.remoteSessions({ action: "status" })).toBeNull();
  await expect(second.server.remoteSessions({ action: "enable" })).rejects.toThrow("switched off");
  expect(changes()).toEqual([]);
}, 20_000);

it("releases the idle blocker when the switch goes off, and a preference saved then takes none", () => {
  const unwatch = vi.fn();
  const awake = new RemoteAwake(enabled, (changed) => { changed(true); return unwatch; });
  const all = parts({ awake });
  awake.setPreference(true);
  applyRemoteSwitch(all);
  expect(powerSaveBlocker.start).toHaveBeenCalledTimes(1);

  switchTo("false");
  applyRemoteSwitch(all);
  expect(powerSaveBlocker.stop).toHaveBeenCalledExactlyOnceWith(42);
  expect(unwatch).toHaveBeenCalledTimes(1);
  expect(awake.available).toBe(false);
  awake.setPreference(false);
  awake.setPreference(true);
  expect(powerSaveBlocker.start).toHaveBeenCalledTimes(1);

  switchTo("true");
  applyRemoteSwitch(all);
  expect(powerSaveBlocker.start).toHaveBeenCalledTimes(2);
});

it.each(["false", '"true"', "not toml"])("ends open connections and SSH projects at %s, and nothing at true", (value) => {
  const end = vi.fn();
  const all = parts({ sshProjects: new Map([[7, { end }]]) });
  applyRemoteSwitch(all);
  expect(all.sessions.switchedOff).not.toHaveBeenCalled();
  expect(end).not.toHaveBeenCalled();
  switchTo(value);
  applyRemoteSwitch(all);
  expect(all.sessions.switchedOff).toHaveBeenCalledTimes(1);
  expect(end).toHaveBeenCalledExactlyOnceWith("Remote sessions are switched off.");
  expect(all.closeSshProject).toHaveBeenCalledExactlyOnceWith(7);
});

it.skipIf(process.platform === "win32")("ends an SSH project that is only listening, and tells its window once", async () => {
  // Opens the folder and the agent's WebSocket, then stays for as long as its input does.
  const ssh = nodeScript(dir, "ssh", `
console.log("RAGON_PROJECT_CWD=/work");
process.stdin.on("end", () => process.exit(0)).once("data", (request) => {
  const key = /^sec-websocket-key: *(\\S+)/im.exec(request.toString())[1];
  const accept = require("crypto").createHash("sha1").update(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest("base64");
  process.stdout.write("HTTP/1.1 101 Switching Protocols\\r\\nUpgrade: websocket\\r\\nConnection: Upgrade\\r\\nSec-WebSocket-Accept: " + accept + "\\r\\n\\r\\n");
});
`);
  const said = vi.fn();
  const project = new SshProject(dir, vi.fn(), said);
  cleanups.push(() => project.close());
  expect(await project.open(ssh, "box", "/work")).toBe("/work");
  // The window shows the wider permissions an approval asks for, so the host must be asked to send them.
  const write = vi.spyOn(project as unknown as { write(message: unknown): void }, "write");
  project.send({ id: 0, method: "initialize", params: { capabilities: null } });
  expect(write.mock.calls[0]?.[0]).toMatchObject({ method: "initialize", params: { capabilities: { experimentalApi: true } } });
  const all = parts({ sshProjects: new Map([[1, project]]) });
  applyRemoteSwitch(all);
  expect(() => project.send({ id: 1, method: "thread/list", params: {} })).not.toThrow();

  switchTo("false");
  applyRemoteSwitch(all);
  expect(said).toHaveBeenCalledExactlyOnceWith("Remote sessions are switched off.");
  expect(() => project.send({ id: 2, method: "thread/list", params: {} })).toThrow("disabled");
  expect(said).toHaveBeenCalledTimes(1);
});

it("passes an SSH project's approval on only when its request takes it", () => {
  const project = new SshProject(dir, vi.fn(), vi.fn());
  const open = project as unknown as { child: unknown; cwd: string; thread: string; receive(line: string): void };
  const write = vi.fn(() => true);
  Object.assign(open, { child: { running: true, write, stop: vi.fn() }, cwd: "/work", thread: "t1" });
  cleanups.push(() => project.close());
  const asks = (id: number, params: object) => open.receive(JSON.stringify({ id, method: "item/commandExecution/requestApproval", params: { threadId: "t1", command: "make", ...params } }));
  asks(1, {});
  asks(2, { availableDecisions: ["accept", "cancel"] });
  asks(3, { availableDecisions: ["decline", "cancel"] });
  asks(4, { availableDecisions: "accept" });
  const seen = (params: object) => ({ method: "item/commandExecution/requestApproval", params: { threadId: "t1", command: "make", ...params }, item: null });
  project.send({ id: 1, result: { decision: "accept" }, seen: seen({}) });
  project.send({ id: 2, result: { decision: "accept" }, seen: seen({ availableDecisions: ["accept", "cancel"] }) });
  for (const [id, list] of [[3, ["decline", "cancel"]], [4, "accept"]] as const) {
    expect(() => project.send({ id, result: { decision: "accept" }, seen: seen({ availableDecisions: list }) })).toThrow("does not take that answer");
    // It still waits, and can be refused.
    project.send({ id, result: { decision: "decline" } });
  }
  expect(write.mock.calls.map(([message]: unknown[]) => message)).toEqual([
    { id: 1, result: { decision: "accept" } }, { id: 2, result: { decision: "accept" } }, { id: 3, result: { decision: "decline" } }, { id: 4, result: { decision: "decline" } },
  ]);
});

// The window may not have heard the last messages yet; the project has.
it.each(vectors.orders.map((entry) => [entry.name, entry] as const))("sends an SSH project's approval only for what its request asks now: %s", (_name, order) => {
  const { before, approve, seen, after, passes, waits } = order as typeof order & { waits?: boolean };
  const said = vi.fn();
  const project = new SshProject(dir, said, vi.fn());
  const open = project as unknown as { child: unknown; cwd: string; thread: string; receive(line: string): void };
  const write = vi.fn(() => true);
  Object.assign(open, { child: { running: true, write, stop: vi.fn() }, cwd: "/work", thread: "t1" });
  cleanups.push(() => project.close());
  for (const message of before) open.receive(JSON.stringify(message));
  const accept = { id: 7, result: { decision: "accept" }, seen };
  if (!approve) expect(() => project.send(accept)).toThrow("has changed since it was shown");
  expect(() => project.send({ id: 7, result: { decision: "accept" } })).toThrow();
  for (const message of after) open.receive(JSON.stringify(message));
  expect(() => project.send({ id: 7, result: { decision: "accept" } })).toThrow();
  if (passes) project.send(accept);
  else expect(() => project.send(accept)).toThrow();
  const answers = () => write.mock.calls.map(([message]: unknown[]) => message as { id?: unknown; result?: unknown }).filter((message) => message.id === 7 && message.result);
  expect(answers()).toEqual(passes ? [{ id: 7, result: { decision: "accept" } }] : []);
  const over = { method: "serverRequest/resolved", params: { threadId: "t1", requestId: 7 } };
  if (waits === false) expect(said).toHaveBeenCalledWith(over);
  else if (passes) expect(said).not.toHaveBeenCalledWith(over);
});
