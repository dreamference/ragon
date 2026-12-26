// The app's Ask switches (askSwitch.ts) at the one place every Admin message leaves the page (connectAdmin's send).
// Every node below says `acting` all the time, so only the switch can hold a message back.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { adminMessage } from "../bridge";
import { connectAsk } from "./ask/connect";
import type { AskActionPort } from "./ask/port";
import { cancelAsked, confirmAsked, createAskActionPort, reconcileAskedReceipt } from "./askActions/askActions";
import { en } from "./english";
import { ADMIN_ROUTES } from "./generated/routes";
import { connectAdmin, webAdminMessage } from "./production";
import { isAskActing, type AdminTransport } from "./transport";

const built = vi.hoisted(() => ({ actions: false, box: true }));
vi.mock("./askSwitch", () => ({
  get ASK_ACTIONS_IN_APP() { return built.actions; },
  get ASK_IN_APP() { return built.box; },
}));

const NODE = "11111111-1111-4111-8111-111111111111";
const TICKET = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const REVIEW = "rv-0123456789abcdef";
const REMOVE = { node: NODE, action: "node.user.remove", inputs: { name: "ana" } };
const ASKED = { ...REMOVE, ask: { ticket: TICKET, idempotencyKey: "0123456789abcdef0123456789abcdef" } };
const HELD = { ticket: TICKET, target: { id: NODE, name: "studio" }, risk: "danger" as const };
/** The node's review of REMOVE under TICKET. */
const CARD = { ticket: TICKET, action: REMOVE.action, node: NODE, target: { id: NODE, name: "studio", scope: "primary" as const },
  inputs: REMOVE.inputs, pageInputs: [], risk: "danger" as const, cuts: false, long: false, stepUp: false,
  confirm: { kind: "object" as const, phrase: "ana" }, undo: null, expiresIn: 300 };
type Message = { type: string } & Record<string, unknown>;

/** A node with the acting mode on, whose lock and nodes read the test drives; `seen` is what left the page. */
function actingNode() {
  const state = { locked: false, modeRead: "ok" as "ok" | "fails" | "throws" };
  const seen: Message[] = [];
  const answer = (message: Message): { status: number; body: unknown } => {
    seen.push(message);
    if (message.type === "admin/v1/unlock") { state.locked = false; return { status: 200, body: { ok: true } }; }
    if (message.type === "admin/nodes") {
      if (state.modeRead === "throws") throw new Error("offline");
      if (state.modeRead === "fails") return { status: 500, body: {} };
      return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: "acting" } };
    }
    if (message.type === "admin/catalogue") return { status: 200, body: { actions: { "node.user.remove": { risk: "danger" } } } };
    if (state.locked) return { status: 423, body: { refused: "locked" } };
    if (message.type === "admin/stepUp") return { status: 200, body: { token: "step-up-token" } };
    if (message.type === "admin/v1/askReview") {
      return { status: 200, body: CARD };
    }
    return { status: 200, body: { ok: true, summary: "Removed.", result: {} } };
  };
  return { state, seen, answer, asked: () => seen.filter(isAskActing) };
}

/** The connection with its review answered in place: a port over it holds TICKET though nothing was sent for it,
 * so its confirmation gets as far as the page's send. */
const holding = (transport: AdminTransport): AdminTransport =>
  Object.create(transport, { askReview: { value: async () => CARD } }) as AdminTransport;
async function confirmHeld(actions: Pick<AskActionPort, "review" | "execute">, proof?: string): Promise<unknown> {
  await actions.review(REMOVE, "Remove ana.").catch(() => {});
  return actions.execute(REMOVE, HELD, "ana", proof);
}

/** Every operation of the page that ends in an Ask action message. */
const operations: Record<string, (transport: AdminTransport) => Promise<unknown>> = {
  "transport review": transport => transport.askReview!({ ...REMOVE, words: "Remove ana." }),
  "transport cancel": transport => transport.askCancel!(TICKET),
  "transport run": transport => transport.run(ASKED),
  "transport step-up": transport => transport.stepUp(ASKED, "password"),
  "box review": transport => connectAsk(transport).actions!.review(REMOVE, "Remove ana."),
  "box confirm": transport => confirmHeld(connectAsk(holding(transport)).actions!),
  "box confirm with a step-up": transport => confirmHeld(connectAsk(holding(transport)).actions!, "password"),
  "box cancel": transport => connectAsk(transport).actions!.cancel!(HELD),
  "box cancel naming its review": transport => connectAsk(transport).actions!.cancel!(HELD, REVIEW),
  "box discard before a ticket": transport => connectAsk(transport).actions!.discard!(REVIEW, true),
  "box discard of a replaced card": transport => connectAsk(transport).actions!.discard!(REVIEW),
  "adapter review": transport => createAskActionPort(transport).review(REMOVE, "Remove ana."),
  "adapter confirm": transport => confirmHeld(createAskActionPort(holding(transport)), "password"),
  "adapter cancel": transport => createAskActionPort(transport).cancel!(HELD),
};

type Node = ReturnType<typeof actingNode>;
const later = () => new Promise(resolve => setTimeout(resolve, 0));

/** What happens to the connection around the operations; each returns once everything it kept has settled. */
const situations: Record<string, (node: Node, connect: () => Promise<AdminTransport>, act: (on: AdminTransport) => Promise<void>) => Promise<void>> = {
  "a connected page": async (_node, connect, act) => act(await connect()),
  "the connection a reconnect replaced": async (_node, connect, act) => {
    const old = await connect();
    await connect();
    await act(old);
  },
  "both connections after a server restart": async (node, connect, act) => {
    const old = await connect();
    node.state.modeRead = "throws";
    await old.refreshAskMode!();
    node.state.modeRead = "ok";
    const next = await connect();
    await act(old);
    await act(next);
  },
  "an idle lock and its unlock": async (node, connect, act) => {
    const transport = await connect();
    node.state.locked = true;
    const kept = act(transport);
    await later();
    // A page request the lock keeps shows that the replay runs; it is not Ask's.
    const page = transport.run(REMOVE);
    await later();
    expect(await transport.unlock!("password")).toBe(true);
    await Promise.all([kept, page]);
    await act(transport);
  },
  "an unlock that cannot read the mode": async (node, connect, act) => {
    const transport = await connect();
    node.state.locked = true;
    // Nor does that read say which node is the primary, so the page's own request for it is refused.
    const page = expect(transport.run(REMOVE)).rejects.toThrow(en.primaryUnknown);
    const kept = act(transport);
    await later();
    node.state.modeRead = "fails";
    await transport.unlock!("password");
    await Promise.all([kept, page]);
    await act(transport);
  },
  "a mode read that fails": async (node, connect, act) => {
    const transport = await connect();
    node.state.modeRead = "fails";
    await act(transport);
    node.state.modeRead = "throws";
    await act(transport);
  },
};

const every = async (transport: AdminTransport) => {
  // A refusal is expected; what counts is what left the page.
  await Promise.all(Object.values(operations).map(run => run(transport).catch(() => {})));
};

describe("the app's Ask action switch", () => {
  beforeEach(() => { built.actions = false; built.box = true; });
  afterEach(() => { vi.unstubAllGlobals(); });

  it("ships off, and the Ask box ships shown, as plain constants", async () => {
    const shipped = await vi.importActual<typeof import("./askSwitch")>("./askSwitch");
    expect([shipped.ASK_ACTIONS_IN_APP, shipped.ASK_IN_APP, shipped.ASK_MODELS_CATALOGUE_IN_APP])
      .toEqual([false, true, false]);
    const source = (await import("./askSwitch.ts?raw")).default as string;
    // No environment, storage, address or import can turn it on.
    expect(source.match(/^export .*$/gm)).toEqual([
      "export const ASK_ACTIONS_IN_APP: boolean = false;", "export const ASK_IN_APP: boolean = true;",
      "export const ASK_MODELS_CATALOGUE_IN_APP: boolean = false;"]);
    expect(source).not.toMatch(/import|process|localStorage|location/);
  });

  for (const [name, situation] of Object.entries(situations)) {
    it(`off: no Ask action leaves the page on ${name}, though the node says acting`, async () => {
      const node = actingNode();
      await situation(node, () => connectAdmin(async message => node.answer(message), true), every);
      expect(node.asked()).toEqual([]);
    });

    it(`on: the same operations do send on ${name === "a mode read that fails" ? "a page that reads the mode" : name}`, async () => {
      built.actions = true;
      const node = actingNode();
      if (name === "a mode read that fails") await every(await connectAdmin(async message => node.answer(message), true));
      else await situation(node, () => connectAdmin(async message => node.answer(message), true), every);
      expect(new Set(node.asked().map(message => message.type)))
        .toEqual(new Set(["admin/v1/askReview", "admin/v1/askCancel", "admin/run", "admin/stepUp"]));
    });
  }

  for (const [name, run] of Object.entries(operations)) {
    it(`each alone, off then on: ${name}`, async () => {
      const node = actingNode();
      const transport = await connectAdmin(async message => node.answer(message), true);
      await run(transport).catch(() => {});
      expect(node.asked()).toEqual([]);
      built.actions = true;
      await run(transport).catch(() => {});
      expect(node.asked().length).toBeGreaterThan(0);
    });
  }

  it("off: nothing leaves over the browser's routes or the desktop app's bridge; the page's own run does", async () => {
    const node = actingNode();
    const urls: string[] = [];
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      urls.push(`${init.method ?? "GET"} ${url} ${JSON.stringify(init.headers)} ${String(init.body ?? "")}`);
      const body = { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: "acting",
        actions: { "node.user.remove": { risk: "danger" } }, ok: true, summary: "Removed.", result: {} };
      return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => body, text: async () => JSON.stringify(body) };
    });
    vi.stubGlobal("window", { electronBridge: { sendMessageFromView: async (message: Message) => node.answer(message) } });
    const web = await connectAdmin(webAdminMessage, true);
    const desktop = await connectAdmin(adminMessage, true);
    const before = urls.length;
    await every(web);
    await every(desktop);
    expect(urls.slice(before).filter(url => /assistant\/|step-?up|admin-review|"ask"|user\.remove/i.test(url))).toEqual([]);
    expect(node.asked()).toEqual([]);
    await desktop.run(REMOVE);
    expect(node.seen.at(-1)).toMatchObject({ type: "admin/run", action: "node.user.remove" });
  });

  it("the receipt and cancel helpers send nothing either", async () => {
    const node = actingNode();
    const transport = await connectAdmin(async message => node.answer(message), true);
    built.actions = true;
    const review = await transport.askReview!({ ...REMOVE, words: "Remove ana." });
    if (!("ticket" in review)) throw new Error("expected a review");
    built.actions = false;
    node.seen.length = 0;
    const asked = { ...REMOVE, words: "Remove ana." };
    await cancelAsked(transport, review).catch(() => {});
    await confirmAsked(transport, asked, review, "ana", {}, "password", "Undo it.").catch(() => {});
    await reconcileAskedReceipt(transport, review).catch(() => {});
    expect(node.asked()).toEqual([]);
  });

  it("every assistant operation of the API but the question and the reference counts as an Ask action", () => {
    const assistant = Object.entries(ADMIN_ROUTES).filter(([, route]) => route.path.startsWith("/assistant/")).map(([name]) => name);
    expect(assistant).toEqual(expect.arrayContaining(["askAdmin", "adminReference", "askReview", "askCancel"]));
    expect(assistant.filter(name => !isAskActing({ type: `admin/v1/${name}` })).sort()).toEqual(["adminReference", "askAdmin"]);
    expect(isAskActing({ type: "admin/run", ask: TICKET })).toBe(true);
    expect(isAskActing({ type: "admin/v1/askRetry" })).toBe(true);
    expect(isAskActing({ type: "admin/run" })).toBe(false);
  });
});

// The switch covers a send only if the send passes connectAdmin. These counts fail when one is added beside it.
describe("no send goes around the choke point", () => {
  const files = Object.entries(import.meta.glob<string>("../**/*.{ts,tsx,js,jsx,mjs,cjs}", { query: "?raw", import: "default", eager: true }))
    .filter(([path]) => !/\.(test|testkit)\.[cm]?[jt]sx?$|\.e2e\.mjs$/.test(path));
  const code = (text: string) => text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:])\/\/.*$/gm, "$1");
  const uses = (pattern: RegExp) => Object.fromEntries(files
    .map(([path, text]) => [path, code(text).match(pattern)?.length ?? 0] as const).filter(([, count]) => count > 0));

  it("reads the whole app", () => { expect(files.length).toBeGreaterThan(100); });

  it("no file of the app imports a test helper, which the counts leave out", () => {
    // Read with the comments in: the stripper takes "./*testkit*" for the start of one. A quoted or template string that names
    // a testkit, or a relative path that ends like a test or e2e file (with or without extension and query).
    const helper = /["'`](?:[^"'`\n]*testkit[^"'`\n]*|\.{0,2}\/[^"'`\n]*\.(?:test(?:\.[cm]?[jt]sx?)?|e2e\.mjs)(?:[?#][^"'`\n]*)?)["'`]/;
    expect(files.filter(([, text]) => helper.test(text)).map(([path]) => path)).toEqual([]);
  });

  it("the page's raw sends are named only where connectAdmin takes them", () => {
    // The editor's panel has no Admin: its stand-in for webAdminMessage only refuses.
    expect(uses(/\bwebAdminMessage\b/g)).toEqual({ "../App.tsx": 2, "./production.ts": 2, "../ide/absent.tsx": 1 });
    expect(uses(/\badminMessage\b/g)).toEqual({ "../App.tsx": 1, "../bridge.ts": 1 });
    expect(uses(/\bconnectAdmin\(HOST === "electron" \? bridge\.adminMessage : webAdminMessage,/g)).toEqual({ "../App.tsx": 1 });
    expect(uses(/\bsendMessageFromView\b/g)).toEqual({ "../bridge.ts": 3, "../PetView.tsx": 1, "../QuickView.tsx": 1 });
  });

  it("connectAdmin calls its raw send once, right behind the switch", () => {
    expect(uses(/\bsendRaw\(/g)).toEqual({ "./production.ts": 1 });
    // Its other two uses: the parameter, and the comparison that picks the browser's own download route.
    expect(uses(/\bsendRaw\b/g)).toEqual({ "./production.ts": 3 });
    expect(code(files.find(([path]) => path === "./production.ts")![1])).toMatch(
      /const send: Send = async message => \{\s*if \(isAskActing\(message\) && !ASK_ACTIONS_IN_APP\) throw new AskAdvisorError\(\);[^}]*?await sendRaw\(message\);/);
  });

  it("the Ask action messages and their routes are written only in the transport", () => {
    expect(uses(/admin\/v1\/ask(?:Review|Cancel)|assistant\/reviews/g))
      .toEqual({ "./production.ts": 4, "./generated/routes.ts": 2 });
    // The builders of the browser's v1 requests are called only behind webAdminMessage, connectAdmin's raw send.
    expect(Object.keys(uses(/\b(?:sendOnV1|restRequest|buildRequest|v1Fetch)\(/g)).sort())
      .toEqual(["./production.ts", "./restRequest.ts", "./v1Send.ts"]);
    expect(uses(/(["'`])(?:askReview|askCancel)\1/g)).toEqual({ "./production.ts": 4, "./generated/routes.ts": 2,
      "./askActions/askActions.ts": 1 }); // the name of a type
    // The page's own requests: all of production.ts's belong to webAdminMessage, the bundle download or the public certificate.
    expect(Object.fromEntries(Object.entries(uses(/\bfetch\(/g)).filter(([path]) => path.startsWith("./"))))
      .toEqual({ "./production.ts": 10, "./transport.ts": 2, "./pages/accounts/accounts.ts": 1 });
    // A message named by a variable: only the answer port's, whose two operations are its type.
    expect(uses(/admin\/v1\/\$\{/g)).toEqual({ "./production.ts": 1 });
  });
});
