import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";

/**
 * True when this account may make a symbolic link to a file. An ordinary Windows token may not (EPERM);
 * a junction, which links a folder, needs no right.
 */
export function canLinkFiles(): boolean {
  if (process.platform !== "win32") return true;
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-link-"));
  try {
    fs.symlinkSync(path.join(dir, "target"), path.join(dir, "link"), "file");
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EPERM") return false;
    throw error;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}
