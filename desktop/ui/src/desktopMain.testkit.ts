// A test stand-in for the Electron main process's `git/*` and `worktree/*` messages (desktop/electron/src/main.ts,
// createMessageHandler), answered by the real modules behind them (git.ts, worktree.ts) on real folders. The page's
// own bridge (bridge.ts) stays the real one: it sends through window.electronBridge, which is this. The hop it does
// not cover is main.ts's own `case` lines (the checkRoot of every path, the offline refusal of a push); those are
// covered by electron/src/main-router.test.ts. Not a test itself.
import path from "node:path";

import * as git from "../../electron/src/git";
import * as userFs from "../../electron/src/userfs";
import type { Prefs } from "../../electron/src/prefs";
import type { SendQueueMessage } from "../../electron/src/send-queue";
import { WindowHub } from "../../electron/src/windows";
import * as worktree from "../../electron/src/worktree";
import { WorktreeStarts } from "../../electron/src/worktree-start";

/** An authoritative reading for window tests exercising actions on a node with accounts off. */
export const ACCOUNT_FREE_NODE = {
  lang: "en", text: {}, reachable: true, accounts: false, setup: false, local: true,
  node: "test-node", primary: "test-node", primaryId: "test-node-id", signedIn: false,
  user: null, role: null, apiKey: false, error: null,
} satisfies import("./account").AccountState;

export type Sent = { type: string; [key: string]: unknown };

/** What the page sent to the main process, in order. */
export const sent: Sent[] = [];

let pending = 0;
let running = 0;
/** How many messages the page has sent that the main process has not answered yet. */
export const inflight = () => pending;
/**
 * Resolves when no answer of the real code (git, the worktree and the folder checks) is running any more. A test's clean-up
 * waits for this before it removes the folders: such an answer runs a real git with that folder as its working directory, and
 * Windows refuses to remove a folder a running process stands in (EPERM). A message a test holds back on purpose (`first`
 * has not let it through) has started nothing and is not waited for. Throws when an answer runs longer than `timeoutMs`.
 */
export async function settled(timeoutMs = 20_000): Promise<void> {
  const end = Date.now() + timeoutMs;
  await new Promise((resolve) => setTimeout(resolve, 0)); // a message sent a moment ago has not reached the real code yet
  while (running > 0) {
    if (Date.now() > end) throw new Error(`${running} answer(s) of the main process's real code still running after ${timeoutMs} ms`);
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
}

type Other = (message: Sent) => Promise<unknown> | undefined;

/** The real windows and send queue of the main process (windows.ts), which window the page under test is, and what the server says of a message it has not answered. */
export let hub: WindowHub;
export const page = { id: "1", has: null as boolean | null };

/** `worktreeHome`: where `worktree/create` puts checkouts when the page names no root. `first` may answer before the real code. */
export function installMain(worktreeHome: string | null, other: Other = () => undefined, first: (message: Sent) => unknown = () => undefined, prefs?: Prefs): void {
  const rootOf = (given: unknown) => (typeof given === "string" && given ? worktree.checkWorktreeRoot(given) : worktree.defaultRoot(worktreeHome ?? ""));
  const starts = new WorktreeStarts(prefs);
  const starter = { isDestroyed: () => false };
  const checked = async (root: unknown) => git.checkRoot(root);
  window.ragonWindowType = "electron";
  hub = new WindowHub();
  hub.open("1", "full");
  Object.assign(page, { id: "1", has: null });
  window.electronBridge = {
    sendMessageFromView: async (raw: unknown) => {
      pending++;
      try {
        return await answer(raw as Sent);
      } finally {
        pending--;
      }
    },
  } as unknown as typeof window.electronBridge;
  const answer = async (message: Sent): Promise<unknown> => {
      sent.push(message);
      const stood = await first(message);
      if (stood !== undefined) return stood;
      // A message that waits for its turn has started nothing (`settled`).
      if (message.type.startsWith("send-queue/")) return hub.sends?.handle(page.id, message as unknown as SendQueueMessage, async () => page.has);
      running++;
      try {
        return await real(message);
      } finally {
        running--;
      }
  };
  const real = async (message: Sent): Promise<unknown> => {
      const text = (key: string) => String(message[key]);
      switch (message.type) {
        case "account/state": return ACCOUNT_FREE_NODE;
        case "git/repos": return git.repositories(message.cwd);
        case "git/enclosing": return git.enclosing(message.cwd);
        case "folder/same": return userFs.sameFolders(message.dir, message.others);
        case "git/missing": return null;
        case "git/status": return git.status(await checked(message.root));
        case "git/diff": return git.diff(await checked(message.root), message.scope as git.Scope, (message.commit as string | null) ?? null);
        case "git/log": return git.log(await checked(message.root));
        case "git/changes": return { added: 0, removed: 0 };
        case "git/stage": return git.stage(await checked(message.root), message.paths);
        case "git/unstage": return git.unstage(await checked(message.root), message.paths);
        case "git/discard": return git.discard(await checked(message.root), message.paths, message.expectedDiff);
        case "git/apply": return git.apply(await checked(message.root), message.patch, { cached: message.cached as boolean | undefined, reverse: message.reverse as boolean | undefined, index: message.index as boolean | undefined, zeroContext: message.zeroContext === true, checkIndex: message.checkIndex === true, since: typeof message.since === "number" ? message.since : null, expectedDiff: message.expectedDiff });
        case "git/commit": return git.commit(await checked(message.root), message.message, Boolean(message.all));
        case "git/push": return git.push(await checked(message.root), Boolean(message.force));
        case "git/branches": return git.branches(await checked(message.root));
        case "editors/list": return [];
        case "worktree/create": {
          const options = { sourceCwd: text("sourceCwd"), base: message.base as string | null, withChanges: Boolean(message.withChanges), worktreeRoot: rootOf(message.root), permanent: message.permanent === true };
          return message.start ? starts.create(options, text("sourceCwd"), starter, message.setup as string | undefined) : worktree.create(options);
        }
        case "worktree/bind": return worktree.bindThread(await checked(message.checkout), text("thread"), message.gone as string | undefined);
        case "worktree/starts": return starts.list(rootOf(message.root));
        case "worktree/start":
          return message.operation === "resume" ? starts.resume(text("checkout"), starter) : starts.end(text("checkout"), message.operation === "linked");
        case "task/run":
          return typeof message.startCheckout === "string"
            ? starts.runSetup(message.startCheckout, starter, text("project"), text("file"), text("cwd"), () => other(message))
            : other(message);
        case "worktree/handoff": return worktree.handOff(message.direction === "toLocal" ? "toLocal" : "toWorktree",
          message.worktree === null ? null : text("worktree"), text("local"), rootOf(message.root), text("thread"), async link => {
            const saved = await answer({ type: "prefs/read" }) as { worktreeThreads?: object } | null;
            await answer({ type: "prefs/write", values: { worktreeThreads: { ...saved?.worktreeThreads, [text("thread")]: link } } });
          });
        case "worktree/list": return worktree.list(text("sourceCwd"), rootOf(message.root));
        case "worktree/restore": return worktree.restore(text("sourceCwd"), text("snapshot"), rootOf(message.root));
        case "worktree/remove": return message.preview ? worktree.ignoredCount(text("checkout")) : worktree.remove(text("sourceCwd"), text("checkout"), rootOf(message.root), (message.snapshot as string | null) ?? null, path.join(rootOf(message.root), "no-agent-home"));
        default: return other(message);
      }
  };
}

export const inside = (parent: string, child: string) => path.resolve(child).startsWith(path.resolve(parent) + path.sep);
