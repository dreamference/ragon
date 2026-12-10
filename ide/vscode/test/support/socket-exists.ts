import * as fs from "node:fs";
import * as path from "node:path";
import { listenPathFor } from "../../src/ipc";

/**
 * True when the context socket is there. On Unix the file; on Windows the named pipe, which `fs.existsSync`
 * does not see, so the pipe directory is listed.
 */
export function socketExists(socketPath: string): boolean {
  const listen = listenPathFor(socketPath);
  if (process.platform !== "win32") return fs.existsSync(listen);
  try {
    return fs.readdirSync(path.win32.dirname(listen)).includes(path.win32.basename(listen));
  } catch {
    return false;
  }
}
