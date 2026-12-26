// A test stand-in for the Electron main process's `git/*` and `worktree/*` messages (desktop/electron/src/main.ts,
// createMessageHandler), answered by the real modules behind them (git.ts, worktree.ts) on real folders. The page's
// own bridge (bridge.ts) stays the real one: it sends through window.electronBridge, which is this. The hop it does
// not cover is main.ts's own `case` lines (the checkRoot of every path, the offline refusal of a push); those are
// covered by electron/src/main-router.test.ts. Not a test itself.
import path from "node:path";

import * as git from "../../electron/src/git";
import * as worktree from "../../electron/src/worktree";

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
/** How many messages the page has sent that the main process has not answered yet. */
export const inflight = () => pending;

type Other = (message: Sent) => Promise<unknown> | undefined;

/** The worktree folder of a test: where `worktree/create` puts checkouts when the page names no root. */
export function installMain(worktreeHome: string | null, other: Other = () => undefined): void {
  const rootOf = (given: unknown) => (typeof given === "string" && given ? worktree.checkWorktreeRoot(given) : worktree.defaultRoot(worktreeHome ?? ""));
  const checked = async (root: unknown) => git.checkRoot(root);
  window.ragonWindowType = "electron";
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
      const text = (key: string) => String(message[key]);
      switch (message.type) {
        case "account/state": return ACCOUNT_FREE_NODE;
        case "git/repos": return git.repositories(message.cwd);
        case "git/missing": return null;
        case "git/status": return git.status(await checked(message.root));
        case "git/diff": return git.diff(await checked(message.root), message.scope as git.Scope, (message.commit as string | null) ?? null);
        case "git/log": return git.log(await checked(message.root));
        case "git/changes": return { added: 0, removed: 0 };
        case "git/stage": return git.stage(await checked(message.root), message.paths);
        case "git/unstage": return git.unstage(await checked(message.root), message.paths);
        case "git/discard": return git.discard(await checked(message.root), message.paths);
        case "git/apply": return git.apply(await checked(message.root), message.patch, { cached: message.cached as boolean | undefined, reverse: message.reverse as boolean | undefined, index: message.index as boolean | undefined, zeroContext: message.zeroContext === true });
        case "git/commit": return git.commit(await checked(message.root), message.message, Boolean(message.all));
        case "git/push": return git.push(await checked(message.root), Boolean(message.force));
        case "git/branches": return git.branches(await checked(message.root));
        case "editors/list": return [];
        case "worktree/create": return worktree.create({ sourceCwd: text("sourceCwd"), base: message.base as string | null, withChanges: Boolean(message.withChanges), worktreeRoot: rootOf(message.root) });
        case "worktree/bind": return worktree.bindThread(await checked(message.checkout), text("thread"));
        case "worktree/list": return worktree.list(text("sourceCwd"), rootOf(message.root));
        case "worktree/remove": return worktree.remove(text("sourceCwd"), text("checkout"), rootOf(message.root), (message.snapshot as string | null) ?? null);
        default: return other(message);
      }
  };
}

export const inside = (parent: string, child: string) => path.resolve(child).startsWith(path.resolve(parent) + path.sep);
