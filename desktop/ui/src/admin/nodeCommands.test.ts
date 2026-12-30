import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { POLICY } from "../../../shared/policy";
import { AdminPage } from "./AdminShell";
import type { Area } from "./english";
import { NODE_COMMANDS, SERVER_ROOT_ACTIONS, serverRuns } from "./nodeCommands";
import { POWER_ACTIONS } from "./pages/power/powerFlow";
import { connectAdmin } from "./production";

const repo = (path: string) => resolve(__dirname, "../../../..", path);
const node = { id: "n1", name: "attic", state: "online" as const };
const session = { signedIn: true, role: "admin", accounts: true, local: false, reachable: true, user: "sample", apiKey: false };
const catalogue = POLICY.adminActions.actions;
const refused = Object.keys(catalogue).filter(id => !serverRuns(id));

describe("the actions the web server refuses (tracker #1164)", () => {
  it("are the ones its own list leaves out", () => {
    const rust = readFileSync(repo("ragon-rs/web/src/admin/runtime.rs"), "utf8");
    const list = rust.slice(rust.indexOf("fn allows_runtime_root"), rust.indexOf("fn member_has_developer_source"));
    const named = [...list.matchAll(/"([a-z0-9-]+(?:\.[a-z0-9-]+)+)"/g)].map(match => match[1]);
    expect(new Set(named)).toEqual(SERVER_ROOT_ACTIONS);
  });

  it("each have a command that exists, apart from the Power page's two", () => {
    expect(refused.filter(id => !POWER_ACTIONS.has(id)).sort()).toEqual(Object.keys(NODE_COMMANDS).sort());
    const reference = readFileSync(repo("docs/reference/admin.md"), "utf8");
    const signal = readFileSync(repo("docs/apps/messengers/signal.md"), "utf8");
    for (const command of Object.values(NODE_COMMANDS)) {
      const typed = command.replace(/^sudo /, "").replace(/ [A-Z_]+$/, "");
      if (typed.startsWith("ragon-admin ")) expect(reference).toContain(`#### \`${typed}\``);
      else expect(signal).toContain(typed);
    }
  });

  it("are shown as a command on every page, with no button that sends them", async () => {
    const sent: unknown[] = [];
    // The node offers everything the released catalogue has, as a real primary does.
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "n1", nodes: [node] } };
      if (message.type === "admin/catalogue") return { status: 200, body: { actions: catalogue } };
      sent.push(message);
      return { status: 503, body: {} };
    }, true);
    const pages: [Area, string[]][] = [
      ["server", ["server.start"]],
      ["nodes", ["node.enable", "node.disable", "node.provision", "node.prepare"]],
      ["remote", ["remote.setup", "remote.remove"]],
      ["messengers", ["signal.setup", "signal.start", "signal.stop", "signal.remove", "matrix.start"]],
      ["sidecars", ["desktop.install"]],
    ];
    expect(pages.flatMap(([, ids]) => ids).sort()).toEqual(Object.keys(NODE_COMMANDS).sort());
    for (const [area, ids] of pages) {
      const html = render(h(AdminPage, { area, session, node: transport.nodes[0], transport, openJob() {} }));
      expect(html, area).toContain("Type the command in a terminal on attic.");
      for (const id of ids) {
        expect(html, id).toContain(`data-admin-command="${id}"`);
        expect(html, id).toContain(`<output>${NODE_COMMANDS[id]}</output>`);
        expect(html, id).not.toContain(`data-admin-action="${id}"`);
        expect(html, id).not.toContain(`data-admin-control="${id}"`);
      }
    }
    // An action the web server runs keeps its form.
    const server = render(h(AdminPage, { area: "messengers", session, node: transport.nodes[0], transport, openJob() {} }));
    expect(server).toContain('data-admin-control="matrix.stop"');
    expect(server).toContain("Send /new to start fresh.");
    expect(server).toContain("new_thread_after_hours");
    expect(sent).toEqual([]);
  });
});
