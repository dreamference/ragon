import { POLICY } from "../../../shared/policy";
import type { Action, Inputs } from "./transport";

/**
 * The root actions the web server hands to a node's runner (`allows_runtime_root`, ragon-rs/web/src/admin/runtime.rs).
 * It answers 503 to every other action that needs root, after the person confirmed: the page shows the command to
 * type on the node instead of a form. nodeCommands.test.ts compares this list with the server's.
 */
export const SERVER_ROOT_ACTIONS: ReadonlySet<string> = new Set(
  ["host.setup", "host.root-helper.install", "host.root-helper.remove", "update.full"]);

export const serverRuns = (id: string): boolean =>
  SERVER_ROOT_ACTIONS.has(id) || (POLICY.adminActions.actions[id]?.root ?? "none") === "none";

/** What a person types on the node for each action the web server refuses. Reboot and shut down are on the Power page. */
export const NODE_COMMANDS: Readonly<Record<string, string>> = {
  "server.start": "ragon-admin server start",
  "node.enable": "ragon-admin node enable",
  "node.disable": "ragon-admin node disable",
  "node.provision": "ragon-admin node provision",
  "node.prepare": "sudo ragon-admin node prepare",
  "remote.setup": "ragon-admin remote setup DNS_NAME",
  "remote.remove": "ragon-admin remote remove",
  "signal.setup": "ragon signal setup",
  "signal.start": "ragon signal start",
  "signal.stop": "ragon signal stop",
  "signal.remove": "ragon signal remove",
  "matrix.start": "ragon-admin matrix start",
  "desktop.install": "ragon-admin desktop install",
};

/** The command to show in place of the action's form; undefined when the web server runs the action. */
export const nodeCommand = (action: Pick<Action, "id">, inputs: Inputs = {}): string | undefined => {
  if (serverRuns(action.id)) return undefined;
  const command = NODE_COMMANDS[action.id];
  return action.id === "server.start" && inputs.port ? `${command} --port ${Number(inputs.port)}` : command;
};
