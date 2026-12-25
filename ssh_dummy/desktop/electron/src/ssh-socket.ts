// The app-server's control socket speaks WebSocket and `ragon app-server proxy` copies bytes, so the
// client's half of the upgrade runs here, over the SSH child's own stdin and stdout. The rest of the
// desktop app keeps reading and writing JSON lines: one line is one text frame.

import { Duplex, PassThrough } from "node:stream";
import type { ChildProcessWithoutNullStreams } from "node:child_process";
import readline from "node:readline";
import { WebSocket } from "ws";

/** Everything after the marker line is the socket; `ready` takes that line once the socket is open. */
function connect(raw: Duplex, marker: string, lines: PassThrough, input: PassThrough, fail: (error: Error) => void): void {
  // A refused or closed socket destroys the stream: unheard, that error would end the app.
  raw.on("error", () => undefined);
  const socket = new WebSocket("ws://localhost/", { createConnection: () => raw, perMessageDeflate: false });
  socket.on("open", () => {
    lines.write(`${marker}\n`);
    readline.createInterface({ input }).on("line", (line) => {
      if (socket.readyState === WebSocket.OPEN) socket.send(line);
    });
  });
  socket.on("message", (data) => lines.write(`${data.toString()}\n`));
  socket.on("error", fail);
  // The host closed the connection: end the proxy too, whose exit is what reports it.
  socket.on("close", () => raw.end());
}

/**
 * Gives `child` line-based stdio over the WebSocket that starts after the line beginning with `prefix`.
 * Output before that line (a login message) is dropped. The line itself arrives once the socket is open.
 */
export function socketStdio(child: ChildProcessWithoutNullStreams, prefix: string): ChildProcessWithoutNullStreams {
  const { stdin, stdout, stderr } = child;
  const lines = new PassThrough();
  const input = new PassThrough();
  const fail = (error: Error) => {
    stderr.unshift(`The SSH host's agent refused the connection: ${error.message}\n`);
    child.kill();
  };
  // A child going down closes its input first: heard here, reported by its exit.
  stdin.on("error", () => undefined);
  let pending = Buffer.alloc(0);
  const read = (chunk: Buffer) => {
    pending = Buffer.concat([pending, chunk]);
    for (let end = pending.indexOf(10); end !== -1; end = pending.indexOf(10)) {
      const line = pending.subarray(0, end).toString().replace(/\r$/, "");
      pending = pending.subarray(end + 1);
      if (!line.startsWith(prefix)) continue;
      stdout.off("data", read);
      stdout.pause();
      // The first bytes of the socket may have come with the marker.
      if (pending.length > 0) stdout.unshift(pending);
      connect(Duplex.from({ readable: stdout, writable: stdin }), line, lines, input, fail);
      return;
    }
  };
  stdout.on("data", read);
  return Object.assign(child, { stdin: input, stdout: lines });
}
