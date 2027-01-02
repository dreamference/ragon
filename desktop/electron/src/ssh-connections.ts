import type { ChildProcessByStdio } from "node:child_process";
import { constants } from "node:fs";
import { glob, mkdtemp, open, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import type { Readable } from "node:stream";
import { HOLDER_MS, startProgram } from "../../shared/leader";
import type { SshConnection } from "../../shared/ssh-connection";
import { programOnPath } from "./platform";
import type { Prefs } from "./prefs";

const SSH_G_TIMEOUT_MS = 2_000;
const SSH_G_MAX_BYTES = 128 * 1024;
const SSH_G_SETTLE_MS = 1_000;

export type SshDumpLimits = { timeoutMs?: number; maxBytes?: number; settleMs?: number };

// Runs `ssh -G` and returns its output. Stdin is ignored, not a pipe: OpenSSH for Windows waits on an open pipe
// even with -G, whether or not it is closed afterwards. As execFile did, a run that is too long or too big is
// killed and its pipes destroyed, and the promise settles only when the child has closed (on Windows it may hold
// the folder it runs in until then), or after `settleMs` so that it can never hang. A non-zero exit and a start
// that fails reject too.
export function sshConfigDump(args: string[], cwd: string, limits: SshDumpLimits = {}): Promise<string> {
  const { timeoutMs = SSH_G_TIMEOUT_MS, maxBytes = SSH_G_MAX_BYTES, settleMs = SSH_G_SETTLE_MS } = limits;
  return new Promise((resolve, reject) => {
    const ssh = programOnPath("ssh");
    if (!ssh) return reject(Object.assign(new Error("ssh is not on PATH"), { code: "ENOENT" }));
    const child = startProgram(ssh, args, { cwd, stdio: ["ignore", "pipe", "pipe"] }) as ChildProcessByStdio<null, Readable, Readable>;
    const chunks: Buffer[] = [];
    let size = 0;
    let failure: Error | null = null;
    let settled = false;
    let bound: NodeJS.Timeout | undefined;
    const settle = (error: Error | null, out = "") => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      clearTimeout(bound);
      if (error) reject(error);
      else resolve(out);
    };
    const abort = (error: Error) => {
      if (settled || failure) return;
      failure = error;
      clearTimeout(timer);
      child.stdout.destroy();
      child.stderr.destroy();
      try { child.kill("SIGKILL"); } catch { /* already gone */ }
      bound = setTimeout(() => settle(error), settleMs);
    };
    const limit = (ms: number) => setTimeout(() => abort(new Error("ssh -G timed out")), ms);
    // From its own start on, which takes the holder's time on Windows.
    let timer = limit(process.platform === "win32" ? HOLDER_MS : timeoutMs);
    if (process.platform === "win32") child.once("spawn", () => {
      if (failure || settled) return;
      clearTimeout(timer);
      timer = limit(timeoutMs);
    });
    child.stdout.on("data", (chunk: Buffer) => {
      if (failure) return;
      size += chunk.length;
      if (size > maxBytes) return abort(new Error("ssh -G output too large"));
      chunks.push(chunk);
    });
    child.stderr.on("data", () => undefined);
    child.on("error", (error) => (child.pid === undefined ? settle(error) : abort(error)));
    child.on("close", (code) => settle(failure ?? (code === 0 ? null : new Error(`ssh -G exited with ${code}`)), Buffer.concat(chunks).toString("utf8")));
  });
}
const MAX_CONFIG_BYTES = 256 * 1024;
const MAX_CONFIG_FILES = 64;
const MAX_ALIASES = 128;
const ALIAS = /^[a-z0-9_][a-z0-9_.-]{0,252}$/i;

/** Read the same bounded snapshot that OpenSSH will evaluate, without opening pipes or devices. */
async function configText(file: string, remaining: number): Promise<string> {
  const handle = await open(file, constants.O_RDONLY | constants.O_NONBLOCK);
  try {
    const stat = await handle.stat();
    if (!stat.isFile() || stat.size > remaining) throw new Error("SSH configuration is too large or is not a regular file.");
    const buffer = Buffer.alloc(remaining + 1);
    let used = 0;
    while (used < buffer.length) {
      const { bytesRead } = await handle.read(buffer, used, buffer.length - used, null);
      if (!bytesRead) return buffer.subarray(0, used).toString("utf8");
      used += bytesRead;
    }
    throw new Error("SSH configuration is too large.");
  } finally {
    await handle.close();
  }
}

/** Host and Include arguments may be quoted. Refuse ambiguous syntax on control directives. */
function words(args: string): string[] {
  const tokens: string[] = [];
  let remaining = args.trim();
  while (remaining && !remaining.startsWith("#")) {
    const token = /^(?:"([^"\\]*)"|'([^'\\]*)'|([^\s"'\\#]+))(?=\s|#|$)/.exec(remaining);
    if (!token) throw new Error("SSH configuration uses unsupported Host, Include, or Match syntax.");
    tokens.push(token[1] ?? token[2] ?? token[3]);
    remaining = remaining.slice(token[0].length).trimStart();
  }
  return tokens;
}

async function snapshot(configDir: string, folder: string, userHome: string): Promise<{ root: string; aliases: string[] }> {
  let files = 0;
  let bytes = 0;
  const aliases = new Set<string>();
  const copy = async (file: string): Promise<string> => {
    if (++files > MAX_CONFIG_FILES) throw new Error("SSH configuration includes too many files.");
    const destination = path.join(folder, String(files));
    const contents = await configText(file, MAX_CONFIG_BYTES - bytes);
    bytes += Buffer.byteLength(contents);
    const lines: string[] = [];
    for (const raw of contents.split("\n")) {
      const line = raw.trim();
      if (!line || line.startsWith("#")) continue;
      const directive = /^([a-z][a-z0-9]*)(?=\s|=|$)\s*=?\s*(.*)$/i.exec(line);
      if (!directive || line.includes("\0")) throw new Error("SSH configuration has an invalid directive.");
      const keyword = directive[1].toLowerCase();
      if (keyword === "host") {
        for (const alias of words(directive[2])) {
          // OpenSSH matches Host patterns case-sensitively, so the written case is the alias.
          if (ALIAS.test(alias)) aliases.add(alias);
        }
        if (aliases.size > MAX_ALIASES) throw new Error("SSH configuration has too many aliases.");
      } else if (keyword === "match" && words(directive[2]).some((arg) => /^!?exec(?:=|$)/i.test(arg))) {
        // OpenSSH evaluates Match exec even when only dumping configuration with -G.
        throw new Error("SSH discovery cannot evaluate a Match exec rule.");
      } else if (keyword === "include") {
        for (const pattern of words(directive[2])) {
          if (/^[~](?!\/)|[%$]|\*\*/.test(pattern)) throw new Error("SSH configuration uses an unsupported Include path.");
          const expanded = pattern.startsWith("~/") ? path.join(userHome, pattern.slice(2)) : pattern;
          const matches: string[] = [];
          for await (const match of glob(expanded, { cwd: configDir })) {
            if (matches.length >= MAX_CONFIG_FILES - files) throw new Error("SSH configuration includes too many files.");
            matches.push(match);
          }
          for (const match of matches.sort()) {
            const included = (await copy(path.resolve(configDir, match))).split(path.sep).join("/");
            lines.push(`Include ${JSON.stringify(included)}`);
          }
        }
        continue;
      }
      lines.push(line);
    }
    await writeFile(destination, lines.join("\n") + "\n", { mode: 0o600 });
    return destination;
  };
  return { root: await copy(path.join(configDir, "config")), aliases: [...aliases] };
}

async function resolve(root: string, alias: string): Promise<SshConnection["endpoint"]> {
  try {
    // Config discovery is local. Disable hostname canonicalization, which can do DNS lookups.
    const stdout = await sshConfigDump(["-G", "-F", root, "-o", "CanonicalizeHostname=no", "--", alias], path.dirname(root));
    const settings = new Map(stdout.split(/\r?\n/).map((line) => {
      const space = line.indexOf(" ");
      return [line.slice(0, space), line.slice(space + 1)];
    }));
    const hostname = settings.get("hostname");
    const user = settings.get("user");
    const port = settings.get("port");
    const proxyJump = settings.get("proxyjump");
    return hostname && user && port ? { hostname, user, port, ...(proxyJump ? { proxyJump } : {}) } : null;
  } catch {
    return null;
  }
}

export class SshConnections {
  constructor(private readonly userHome: string, private readonly prefs: Prefs) {}

  async list(): Promise<SshConnection[]> {
    const choices = this.prefs.read().sshConnections as Record<string, unknown>;
    const folder = await mkdtemp(path.join(os.tmpdir(), "ragon-ssh-"));
    try {
      const configDir = path.join(this.userHome, ".ssh");
      const source = await snapshot(configDir, folder, this.userHome).catch((error: NodeJS.ErrnoException) => {
        if (error.code === "ENOENT" && error.path === path.join(configDir, "config")) return null;
        if (error.code) throw new Error("Could not read the OpenSSH configuration.");
        throw error;
      });
      if (!source) return [];
      const chosen = (alias: string): unknown => (Object.hasOwn(choices, alias) ? choices[alias] : undefined);
      const aliases = source.aliases.filter((alias) => chosen(alias) !== "removed");
      const removed = source.aliases.filter((alias) => chosen(alias) === "removed");
      const connections: SshConnection[] = [];
      for (let start = 0; start < aliases.length; start += 8) {
        connections.push(...await Promise.all(aliases.slice(start, start + 8).map(async (alias) => ({
          alias,
          enabled: chosen(alias) === "enabled",
          endpoint: await resolve(source.root, alias),
        }))));
      }
      // Named only, so Settings can offer them again: OpenSSH is not asked about a removed host.
      return [...connections, ...removed.map((alias) => ({ alias, enabled: false, removed: true as const, endpoint: null }))];
    } finally {
      // A folder Windows still holds is tried again, then left in the temporary folder: the hosts are known.
      await rm(folder, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }).catch(() => undefined);
    }
  }

  /** Enables a host, takes it off the list, or (`listed`) puts a removed one back, not enabled. */
  update(alias: string, choice: "enabled" | "removed" | "listed"): void {
    if (typeof alias !== "string" || !ALIAS.test(alias) || !["enabled", "removed", "listed"].includes(choice)) {
      throw new Error("Invalid SSH connection choice.");
    }
    const choices = this.prefs.read().sshConnections as Record<string, unknown>;
    const { [alias]: _, ...others } = choices;
    this.prefs.write({ sshConnections: choice === "listed" ? others : { ...choices, [alias]: choice } });
  }
}
