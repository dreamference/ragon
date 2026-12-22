import { spawn } from "node:child_process";
import { once } from "node:events";
import http from "node:http";
import type { AddressInfo } from "node:net";
import readline from "node:readline";
import { afterEach, expect, it } from "vitest";
import { WebSocketServer, type WebSocket } from "ws";
import { socketStdio } from "./ssh-socket";

const servers: http.Server[] = [];
afterEach(() => {
  for (const server of servers.splice(0)) {
    server.closeAllConnections();
    server.close();
  }
});

/** A child like the one SSH runs: a login message, the marker, then the bytes of the agent's socket. */
async function open(server: http.Server) {
  servers.push(server);
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const { port } = server.address() as AddressInfo;
  const script = `process.stdout.write("Welcome\\nCWD=/project\\n");
    const s = require("node:net").connect(${port}, "127.0.0.1"); process.stdin.pipe(s); s.pipe(process.stdout);
    s.on("close", () => process.exit(0));`;
  const child = socketStdio(spawn(process.execPath, ["-e", script]), "CWD=");
  return { child, lines: readline.createInterface({ input: child.stdout })[Symbol.asyncIterator]() };
}

it("carries JSON lines as WebSocket messages after the marker, and ends with the socket", async () => {
  const server = http.createServer();
  const sockets = new WebSocketServer({ server });
  const text: boolean[] = [];
  let peer: WebSocket | undefined;
  sockets.on("connection", (socket) => {
    peer = socket;
    socket.on("message", (data, binary) => {
      text.push(!binary);
      socket.send(data.toString());
    });
  });
  const { child, lines } = await open(server);
  expect((await lines.next()).value).toBe("CWD=/project");
  const messages = [{ id: 1, method: "initialize" }, { id: 2, text: "é".repeat(200_000) }];
  for (const message of messages) child.stdin.write(`${JSON.stringify(message)}\n`);
  for (const message of messages) expect(JSON.parse((await lines.next()).value as string)).toEqual(message);
  expect(text).toEqual([true, true]);
  const exit = once(child, "exit");
  peer?.close();
  await exit;
});

it("reports a refused upgrade and never the marker", async () => {
  const { child, lines } = await open(http.createServer((_req, res) => { res.writeHead(403).end(); }));
  const errors = readline.createInterface({ input: child.stderr })[Symbol.asyncIterator]();
  const exit = once(child, "exit");
  expect((await errors.next()).value).toContain("refused the connection: Unexpected server response: 403");
  await exit;
  child.stdout.push(null);
  expect((await lines.next()).done).toBe(true);
});
