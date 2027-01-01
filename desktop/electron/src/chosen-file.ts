// Writing a file the user named, such as an export, as durable.ts does, with the access it had.
import { execFile } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { systemProgram } from "../../shared/programs";
import { runProgram } from "../../shared/server";
import { beside, publish, replaceFile } from "./durable";

/** `written` for a place that may be on a slow share. */
async function chosen(file: string): Promise<string> {
  let target = file;
  for (let hops = 0; hops < 40; hops += 1) {
    const link = await fs.promises.readlink(target).catch(() => null);
    if (link === null) return target;
    target = path.resolve(await fs.promises.realpath(path.dirname(target)), link);
  }
  throw new Error(`Too many links at ${file}.`);
}

// The two calls take and give a list as it is stored. .NET's own and `Set-Acl` work out anew what it has
// from a folder, which for a file that was moved here is another folder's. 4 is the list alone, without the
// owner; bit 1 of the fourth byte asks to keep bit 4, that the list follows its folder. A drive that has no
// access lists gives the same one for both files.
const COPY_ACCESS_LIST = `$ErrorActionPreference = 'Stop'; $ProgressPreference = 'SilentlyContinue'; $env:PSModulePath = $PSHOME + '\\Modules'; `
  + `Add-Type -TypeDefinition '
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
public static class RagonAccessList {
  [DllImport("advapi32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)] static extern bool GetFileSecurityW(string file, uint what, byte[] list, uint size, out uint needed);
  [DllImport("advapi32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)] static extern bool SetFileSecurityW(string file, uint what, byte[] list);
  static byte[] Read(string file) {
    uint size;
    GetFileSecurityW(file, 4, null, 0, out size);
    byte[] list = new byte[size];
    if (!GetFileSecurityW(file, 4, list, size, out size)) throw new Win32Exception();
    return list;
  }
  static string Text(byte[] list) { return new RawSecurityDescriptor(list, 0).GetSddlForm(AccessControlSections.Access); }
  public static void Copy(string from, string to) {
    byte[] list = Read(from);
    string wanted = Text(list);
    if (Text(Read(to)) == wanted) return;
    if ((list[3] & 4) != 0) list[3] |= 1;
    if (!SetFileSecurityW(to, 4, list)) throw new Win32Exception();
    if (Text(Read(to)) != wanted) throw new Win32Exception("The list is not the same.");
  }
}'; [RagonAccessList]::Copy($env:RAGON_LIST_FROM, $env:RAGON_LIST_TO)`;

/** Windows: gives `to` exactly the access list of `from`, or fails. */
function copyAccessList(from: string, to: string): Promise<void> {
  const env = { ...process.env, RAGON_LIST_FROM: path.toNamespacedPath(from), RAGON_LIST_TO: path.toNamespacedPath(to) };
  return new Promise((resolve, reject) => {
    runProgram(systemProgram("WindowsPowerShell\\v1.0\\powershell.exe"), ["-NoProfile", "-NonInteractive", "-Command", COPY_ACCESS_LIST],
      { env, timeout: 60_000, maxBuffer: 1 << 20 },
      (error) => error ? reject(new Error(`The access list of ${path.basename(from)} could not be kept, so the file was not changed. Choose another name.`, { cause: error })) : resolve());
  });
}

/**
 * Writes a file the user named, such as an export. One that is there keeps its access list, and except on
 * Windows its owner and mode; another name of it, a hard link, keeps the old content.
 */
export async function saveChosenFile(file: string, data: string): Promise<void> {
  const target = await chosen(file);
  const held = await fs.promises.stat(target).catch((error: NodeJS.ErrnoException) => {
    if (error.code === "ENOENT") return null;
    throw error;
  });
  if (held) await fs.promises.access(target, fs.constants.W_OK);
  if (!held) return replaceFile(target, data);
  const staging = beside(target);
  try {
    // Node copies no access list; `cp -p` does. On Windows the new file has the list before it has any content.
    if (process.platform === "win32") {
      await fs.promises.writeFile(staging, "", { flag: "wx" });
      await copyAccessList(target, staging);
    } else {
      await new Promise<void>((resolve, reject) => {
        execFile("/bin/cp", ["-p", target, staging], (error) => error ? reject(error) : resolve());
      });
    }
    const handle = await fs.promises.open(staging, "r+");
    try {
      const made = await handle.stat();
      if (made.uid !== held.uid || made.gid !== held.gid) {
        throw new Error(`${path.basename(target)} belongs to another account or group. Choose another name.`);
      }
      await handle.truncate();
      await handle.writeFile(data);
      await handle.sync();
    } finally {
      await handle.close();
    }
    await publish(staging, target);
  } finally {
    await fs.promises.rm(staging, { force: true });
  }
}
