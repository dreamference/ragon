import fs from "node:fs";
import os from "node:os";
import path from "node:path";

let allowed: boolean | undefined;

// True when this account may create a symbolic link here. Windows refuses with EPERM unless Developer Mode is on or the
// account holds SeCreateSymbolicLinkPrivilege; any other error is a real fault and is thrown.
export function linksAllowed(): boolean {
  if (allowed !== undefined) return allowed;
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-link-probe-"));
  try {
    fs.symlinkSync(folder, path.join(folder, "link"));
    allowed = true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EPERM") throw error;
    allowed = false;
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
  return allowed;
}

// Call it in a test just before it makes a link: the test is skipped, with this reason, only where the system refuses links.
export function skipWithoutLinks(context: { skip: (note?: string) => never }): void {
  if (!linksAllowed()) context.skip("this system refuses to create symbolic links (EPERM: no Developer Mode and no SeCreateSymbolicLinkPrivilege)");
}

export function forgetLinkProbe(): void {
  allowed = undefined;
}
