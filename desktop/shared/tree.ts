// What a launcher started, found and ended after the launcher itself has gone (ragon-tracker#3743).
// A process id alone never names a process here: the system gives the number of an ended one to the
// next program, so a start time always goes with it.

import { execFile } from "node:child_process";

/** One running process of Windows: its id, the id of what started it, and its start in microseconds since 1970. */
export interface Listed {
  pid: number;
  parent: number;
  start: number;
}

/** A launcher that has ended: its id was its own between `from` and `to` (microseconds since 1970). */
export interface Ended {
  pid: number;
  from: number;
  to: number;
}

const LIMIT_MS = 10_000;
/** Windows stamps a process with a clock that steps every 16 ms. */
const CLOCK_STEP = 20_000;

/** What `program` prints; empty when it fails. */
const output = (program: string, args: string[], env: NodeJS.ProcessEnv = process.env): Promise<string> =>
  new Promise((resolve) => {
    execFile(program, args, { timeout: LIMIT_MS, windowsHide: true, maxBuffer: 16 << 20, env }, (error, stdout) => resolve(error ? "" : stdout));
  });

const powershell = (script: string) =>
  output(`${process.env.SystemRoot ?? "C:\\Windows"}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`, ["-NoProfile", "-NonInteractive", "-Command", script]);

/** The lines of `listWindows`; a line that is anything else is left out. */
export function parseListed(text: string): Listed[] {
  return Array.from(text.matchAll(/^(\d+) (\d+) (\d+)\r?$/gm), ([, pid, parent, start]) => ({ pid: Number(pid), parent: Number(parent), start: Number(start) }));
}

/** Every process of this Windows; empty when it cannot be read. */
export async function listWindows(): Promise<Listed[]> {
  return parseListed(await powershell(
    "Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,CreationDate | Where-Object { $_.CreationDate } | ForEach-Object { "
    + "'{0} {1} {2:0}' -f $_.ProcessId, $_.ParentProcessId, [math]::Floor(([decimal]$_.CreationDate.ToUniversalTime().Ticks - 621355968000000000) / 10) }",
  ));
}

/**
 * What of `list` came from `launcher`, parents first. Windows keeps the parent's id in a process after
 * the parent has ended; a child counts only if it started while that id was the launcher's, and a
 * child of a child only if it started after that one. `known` is an earlier answer: it still
 * finds a process whose parent has ended since.
 */
export function descendants(list: Listed[], launcher: Ended, known: Listed[] = []): Listed[] {
  const reused = list.find((one) => one.pid === launcher.pid);
  const to = Math.min(launcher.to + CLOCK_STEP, reused ? reused.start - 1 : Infinity);
  const found = new Set(list.filter((one) =>
    (one.parent === launcher.pid && one.start >= launcher.from - CLOCK_STEP && one.start <= to)
    || known.some((old) => old.pid === one.pid && old.start === one.start)));
  // A set yields what is added to it while it is walked.
  for (const parent of found) {
    for (const one of list) if (one.parent === parent.pid && one.start >= parent.start) found.add(one);
  }
  return [...found];
}

/** Ends each of `processes` that is still the one listed, and waits until it is gone. */
export async function endWindows(processes: Listed[]): Promise<void> {
  if (processes.length === 0) return;
  // The handle is taken first: while it is held, Windows gives the id to no other process.
  await powershell(
    `$ended = foreach ($one in ${processes.map(({ pid, start }) => `'${pid} ${start}'`).join(",")}) { $id, $start = $one -split ' '; `
    + "$p = Get-Process -Id $id -ErrorAction SilentlyContinue; if (-not $p -or -not $p.Handle) { continue }; "
    + "$began = [math]::Floor(([decimal]$p.StartTime.ToUniversalTime().Ticks - 621355968000000000) / 10); "
    + "if ([math]::Abs($began - [decimal]$start) -le 1) { Stop-Process -InputObject $p -Force -ErrorAction SilentlyContinue; $p } }; "
    + "if ($ended) { Wait-Process -InputObject $ended -Timeout 5 -ErrorAction SilentlyContinue }",
  );
}

/**
 * Whether the process group `group` is still the one of a launcher that ended at `endedAt` (ms). Its id
 * is given to no new process while the group has a member, so a process with that very id, or a group with
 * no member as old as the launcher, is another program's. `ps` prints "pid pgid start", whole seconds.
 */
export function groupLeft(ps: string, group: number, endedAt: number): boolean {
  const members = Array.from(ps.matchAll(/^\s*(\d+)\s+(\d+)\s+(\S.*)$/gm), ([, pid, pgid, start]) => ({ pid: Number(pid), pgid: Number(pgid), start: Date.parse(start) }))
    .filter((one) => one.pgid === group);
  // Linux works the start out from the uptime, which can be a second off.
  return members.every((one) => one.pid !== group) && members.some((one) => one.start <= endedAt + 1000);
}

/** Ends the group a launcher led (Linux, macOS) after the launcher itself has ended. */
export async function endGroupLeft(group: number, endedAt: number): Promise<void> {
  const ps = await output("/bin/ps", ["-A", "-o", "pid=,pgid=,lstart="], { ...process.env, LC_ALL: "C" });
  if (groupLeft(ps, group, endedAt)) endGroup(group);
}

/** Ends every process of a group; false when there is none. */
export function endGroup(group: number): boolean {
  try {
    return process.kill(-group, "SIGKILL");
  } catch {
    return false;
  }
}
