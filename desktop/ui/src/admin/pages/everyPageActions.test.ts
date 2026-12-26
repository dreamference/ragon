// Which actions do the Admin pages name that the app's own transport never lists? A page that looks one up finds
// nothing, and its control stays off on every real node (#4017). A page test cannot see that while its stand-in
// lists more than the transport does, so this one reads the pages' sources and asks the real transport.
import { expect, it } from "vitest";

import { POLICY } from "../../../../shared/policy";
import { connectAdmin } from "../production";

const sources = import.meta.glob(
  ["../**/*.ts", "../**/*.tsx", "!../**/*.test.*", "!../**/*testkit*", "!../**/*mock*", "!../**/english.ts",
    "!../generated/**", "!../help/**", "!../transport.ts", "!../production.ts"],
  { query: "?raw", import: "default", eager: true }) as Record<string, string>;

/** Named by a page and rightly not listed, by the reason. Any other id must be on the transport's list. */
const NOT_LOOKED_UP: Readonly<Record<string, readonly string[]>> = {
  "asked or sent straight to the node, which answers for itself": [
    "status", "server.logs", "metrics.history", "alerts.list", "audit.search", "audit.export",
    "energy.show", "quiet-hours.set", "labs.list", "labs.set"],
  "the web server refuses it: the Power page shows the command to type (tracker #751)": ["node.reboot", "node.shutdown"],
  "the first-run account step works without it: the node refuses it, it cannot hand its secret to a page (SECRET_OUTPUT, dreamference/admin/runner.py)": [
    "second-step.enrol", "second-step.confirm"],
  "the node refuses it: only the help text names it": ["cert.renew", "cert.revoke"],
  "a job's name on the Jobs page": ["fleet.import", "forge.restore", "node.user.import"],
  "a kind of stored file, not the action": ["logs"],
};

/** An exemption for these holds in the files named here and nowhere else, so a new use of one is looked at. */
const ONLY_IN: Readonly<Record<string, readonly string[]>> = {
  status: ["DashboardPage.tsx", "KeysPage.tsx", "ServerPage.tsx", "auditSource.ts", "dashboardController.ts",
    "tagActions.ts"],
  "second-step.enrol": ["firstRun.ts"],
  "second-step.confirm": ["firstRun.ts"],
};

it("the real transport lists every action an Admin page looks up", async () => {
  const actions = POLICY.adminActions.actions;
  // The node offers everything the released catalogue has, and has the sources the Developer page asks for.
  const node = { id: "n1", name: "One", state: "online", sources: { codex: true, desktop: true } };
  const transport = await connectAdmin(async message => ({ status: 200, body:
    message.type === "admin/nodes" ? { primary: "n1", nodes: [node, { ...node, id: "n2" }] }
      : message.type === "admin/catalogue" ? { actions } : {} }), true);
  const listed = new Set(transport.catalogue("n1").map(action => action.id));
  expect(Object.keys(sources).length).toBeGreaterThan(80);
  const named = Object.keys(actions).filter(id => Object.values(sources).some(text => text.includes(`"${id}"`)));
  expect(named).toContain("backup.now");
  expect(named.filter(id => !listed.has(id)).sort()).toEqual(Object.values(NOT_LOOKED_UP).flat().sort());
  for (const [id, files] of Object.entries(ONLY_IN)) {
    const using = Object.entries(sources)
      // A `role` of "status" is the page's own word, not the action.
      .filter(([, text]) => text.replace(/\brole(=\{[^}]*\}|="status"|: [^,}]*"status")/g, "").includes(`"${id}"`))
      .map(([path]) => path.split("/").pop());
    expect(using.sort(), id).toEqual(files);
  }
  // Only the primary runs a fleet action.
  expect(listed.has("fleet.run")).toBe(true);
  expect(transport.catalogue("n2").some(action => action.id === "fleet.run")).toBe(false);
});
