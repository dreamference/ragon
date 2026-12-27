// The clipboard is the person's: a spec that writes it cannot give back everything it held (Electron writes
// one format at a time, and on X11 the contents go with the program that owns them). So such a case runs
// only where the clipboard is nobody's (tracker #4185). On Linux that is an X server the harness starts
// itself, with its own number and authority file: what the environment says about the display it was run
// from (DISPLAY, XAUTHORITY, a file's name) establishes nothing and is replaced. On Windows and macOS there
// is no such place, so there the case is always skipped; what their Copy buttons hand to the page's clipboard
// call is checked, with a recorder in its place, by ui/src/PreviewTab.test.tsx and updateNotice.test.tsx.
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "@playwright/test";

/** A clipboard of this run's own: what to start Electron with to stay on it. */
export interface OwnClipboard {
  /** Over the app's environment; an `undefined` value takes the variable out. */
  env: Record<string, string | undefined>;
  args: string[];
  /** Ends the X server, if one was started. Close the app first. */
  end: () => Promise<void>;
}

/** One entry of an Xauthority file that holds for any host and display number. */
function authority(cookie: Buffer): Buffer {
  const counted = (value: Buffer) => Buffer.concat([Buffer.from([value.length >> 8, value.length & 255]), value]);
  const wild = Buffer.from([0xff, 0xff]);
  return Buffer.concat([wild, counted(Buffer.alloc(0)), counted(Buffer.alloc(0)), counted(Buffer.from("MIT-MAGIC-COOKIE-1")), counted(cookie)]);
}

/** A disposable X server: its number is the one it chose as free, its cookie is in a folder made for it. */
async function ownXServer(xvfb: string): Promise<OwnClipboard> {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-own-display-"));
  const file = path.join(folder, "Xauthority");
  fs.writeFileSync(file, authority(randomBytes(16)), { mode: 0o600 });
  const server = spawn(xvfb, ["-displayfd", "3", "-auth", file, "-nolisten", "tcp", "-screen", "0", "1280x1024x24"], { stdio: ["ignore", "ignore", "ignore", "pipe"] });
  const gone = new Promise<void>((resolve) => {
    server.once("exit", () => resolve());
    server.once("error", () => resolve());
  });
  const kill = () => void server.kill("SIGKILL");
  const remove = () => fs.rmSync(folder, { recursive: true, force: true });
  // A worker that ends on a timed out case never reaches `end`.
  const abandoned = () => {
    kill();
    remove();
  };
  process.once("exit", abandoned);
  const end = async () => {
    server.kill("SIGTERM");
    const late = setTimeout(kill, 5_000);
    await gone;
    clearTimeout(late);
    process.removeListener("exit", abandoned);
    remove();
  };
  let timer: NodeJS.Timeout | undefined;
  try {
    const number = await new Promise<string>((resolve, reject) => {
      let said = "";
      server.once("error", reject);
      server.once("exit", (code) => reject(new Error(`it ended with code ${code}`)));
      timer = setTimeout(() => reject(new Error("it named no display in 15 s")), 15_000);
      server.stdio[3]!.on("data", (chunk) => {
        said += chunk;
        const line = /^(\d+)\n/.exec(said);
        if (line) resolve(line[1]);
      });
    });
    return { env: { DISPLAY: `:${number}`, XAUTHORITY: file, WAYLAND_DISPLAY: undefined }, args: ["--ozone-platform=x11"], end };
  } catch (error) {
    await end();
    throw error;
  } finally {
    clearTimeout(timer);
  }
}

/** A clipboard that is nobody's, or why there is none to be had here. */
export async function ownClipboard(platform: NodeJS.Platform = process.platform, xvfb = "Xvfb"): Promise<OwnClipboard | string> {
  // Windows and macOS have one clipboard per session, and nothing a test can read proves that the session is
  // nobody's: the real clipboard is never written there.
  if (platform !== "linux") return "it writes the real clipboard, which may be yours: it runs on Linux only, in an X server of its own";
  try {
    return await ownXServer(xvfb);
  } catch (error) {
    return `it writes the clipboard and no X server of its own could be started (${xvfb}: ${(error as Error).message})`;
  }
}

/** A clipboard of this run's own for the running case, which is skipped, saying why, where there is none. */
export async function needsOwnClipboard(): Promise<OwnClipboard> {
  const own = await ownClipboard();
  if (typeof own !== "string") return own;
  console.warn(`${test.info().title}: not run: ${own}`);
  test.skip(true, own);
  throw new Error(own); // not reached: the skip ends the case
}
