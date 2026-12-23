import * as fs from "node:fs";
import * as path from "node:path";
import { isPipePath } from "../../src/ipc";

/**
 * True when the context socket is there. On Unix the file; for a Windows named-pipe path the pipe, which
 * `fs.existsSync` does not see, so the pipe directory is listed.
 */
export function socketExists(socketPath: string): boolean {
  if (!isPipePath(socketPath)) return fs.existsSync(socketPath);
  try {
    return fs.readdirSync(path.win32.dirname(socketPath)).includes(path.win32.basename(socketPath));
  } catch {
    return false;
  }
}
