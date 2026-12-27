// Whoever waits for an answer takes its right to change what is in front before the wait (tracker #3795, #3874). That one is
// needed at all is in the types: every function that changes the chat, the view or the next chat's place asks for a `Front`, and
// only `Destination` gives one out. What the types cannot see is when it was taken: one taken after the answer is always the
// newest. So the sources are read here, and the setters below the functions that ask for it are kept to those functions.
import ts from "typescript";
import { describe, expect, it } from "vitest";

const sources = import.meta.glob<string>("./**/*.{ts,tsx}", { query: "?raw", import: "default", eager: true });
const TAKES = new Set(["asks", "watch", "onlyChat"]);
/** What changes the selection without asking, and the functions that may call it. (`dispatch` is `apply` without those changes, by its type.) */
const SETTERS: Record<string, string> = { apply: "dispatch select showOpened", applyView: "putView", applyCloudTask: "showCloudTask" };

const parse = (text: string) => ts.createSourceFile("App.tsx", text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
const walk = (node: ts.Node, visit: (node: ts.Node) => void): void => { visit(node); ts.forEachChild(node, (child) => walk(child, visit)); };
const isLoop = (node: ts.Node) => ts.isIterationStatement(node, false);
const lineOf = (node: ts.Node) => { const file = node.getSourceFile(); return file.text.slice(node.getStart(), node.getEnd()).split("\n")[0]; };

const holds = (outer: ts.Node, inner: ts.Node) => outer.pos <= inner.pos && inner.end <= outer.end;
const leaves = (node: ts.Node) => { const last = ts.isBlock(node) ? node.statements.at(-1) : node; return last !== undefined && (ts.isReturnStatement(last) || ts.isThrowStatement(last)); };
/** Whether `branch` of an `if` is never on the way to `target`: the other branch is, or it ends by leaving the function. */
const elsewhere = (branch: ts.Node, target: ts.Node) =>
  ts.isIfStatement(branch.parent) && branch !== branch.parent.expression && !holds(branch, target) && (leaves(branch) || (holds(branch.parent, target) && !holds(branch.parent.expression, target)));

/** The same for the cases of a `switch`: another case is not on the way when it ends by leaving. */
const otherCase = (clause: ts.Node, target: ts.Node) => {
  if (!ts.isCaseOrDefaultClause(clause) || holds(clause, target) || !holds(clause.parent, target)) return false;
  const last = clause.statements.at(-1);
  // `try { return } finally { … }` leaves too.
  return last !== undefined && (ts.isBreakStatement(last) || leaves(last) || (ts.isBlock(last) && last.statements.length > 0 && endsLeaving(last)));
};
const endsLeaving = (block: ts.Block): boolean => { const last = block.statements.at(-1); return last !== undefined && (ts.isBreakStatement(last) || leaves(last) || (ts.isTryStatement(last) && endsLeaving(last.tryBlock))); };

/** Whether `within`, but no function inside it, waits for something on the way to `target`; with `round`, also behind it, for a loop's next round. */
function waits(within: ts.Node, target: ts.Node, round = false): boolean {
  const end = round ? within.getEnd() : target.getStart();
  let found = false;
  const look = (node: ts.Node): void => {
    if (node !== within && (ts.isFunctionLike(node) || (!round && (elsewhere(node, target) || otherCase(node, target))))) return;
    if ((ts.isAwaitExpression(node) && node.getEnd() <= end) || (ts.isForOfStatement(node) && node.awaitModifier && node.getStart() <= end)) found = true;
    ts.forEachChild(node, look);
  };
  look(within);
  return found;
}

const LATER = new Set(["then", "catch", "finally", "setTimeout", "setInterval", "requestAnimationFrame", "queueMicrotask"]);
const calledName = (call: ts.CallExpression) => (ts.isPropertyAccessExpression(call.expression) ? call.expression.name.text : ts.isIdentifier(call.expression) ? call.expression.text : "");
/** Whether `node` runs after an answer: past an `await`, on a loop's next round after one, or in what `.then`, a timer and their like are given. */
function afterAnAnswer(node: ts.Node): boolean {
  for (let at = node; at.parent; at = at.parent) {
    if (isLoop(at) && waits(at, node, true)) return true;
    if (!ts.isFunctionLike(at)) continue;
    if (waits(at, node)) return true;
    const call = at.parent;
    if (ts.isCallExpression(call) && call.arguments.includes(at as unknown as ts.Expression) && LATER.has(calledName(call))) return true;
  }
  return false;
}

/** Every place that takes the right to choose, and those of them that take it too late. */
function taken(text: string): { all: string[]; late: string[] } {
  const all: string[] = [];
  const late: string[] = [];
  walk(parse(text), (node) => {
    if (!ts.isPropertyAccessExpression(node) || !TAKES.has(node.name.text) || !ts.isIdentifier(node.expression) || node.expression.text !== "destination") return;
    all.push(lineOf(node.parent));
    if (afterAnAnswer(node)) late.push(`${lineOf(node.parent)} at ${node.getStart()}`);
  });
  return { all, late };
}

/** The function or the property that `node` is written in, by its name: what others call to run it. */
function namedAround(node: ts.Node): string | null {
  for (let at = node; at.parent; at = at.parent) {
    if (!ts.isFunctionLike(at)) continue;
    let named: ts.Node = at.parent;
    while (ts.isParenthesizedExpression(named) || ts.isJsxExpression(named) || ts.isCallExpression(named)) named = named.parent;
    if (ts.isJsxAttribute(named) || ts.isPropertyAssignment(named)) return named.name.getText();
    if (ts.isVariableDeclaration(named)) return named.name.getText();
  }
  return null;
}

/** `connect` keeps the one it took when the window first connected, however often it is tried again (`opening`). */
const KEEPS = "connect";

/** Whether a call hands on the right its caller has. */
const handsOn = (call: ts.CallExpression) => call.arguments.some((given) => ts.isIdentifier(given) && ["front", "claim"].includes(given.text));

/** The functions and handlers of App.tsx that take the right to choose themselves when they are called, or call one that does. */
function choosers(app: string): Set<string> {
  const names = new Set<string>();
  const file = parse(app);
  for (let before = -1; before !== names.size;) {
    before = names.size;
    walk(file, (node) => {
      const takes = ts.isPropertyAccessExpression(node) && TAKES.has(node.name.text) && node.expression.getText() === "destination";
      if (!takes && !(ts.isCallExpression(node) && ts.isIdentifier(node.expression) && names.has(node.expression.text) && !handsOn(node))) return;
      const name = namedAround(node);
      if (name && name !== "App" && name !== KEEPS) names.add(name);
    });
  }
  return names;
}

/** Calls of those functions that come after an answer: the right they take then is the newest whatever was chosen meanwhile. */
function calledLate(text: string, names: Set<string>): string[] {
  const late: string[] = [];
  walk(parse(text), (node) => {
    if (!ts.isCallExpression(node) || !names.has(calledName(node)) || handsOn(node)) return;
    if (ts.isPropertyAccessExpression(node.expression) && !["props", "commands"].includes(node.expression.expression.getText())) return;
    if (afterAnAnswer(node)) late.push(`${namedAround(node)}: ${lineOf(node)}`);
  });
  return late;
}

/** Calls of a setter outside the functions that ask first. */
function unasked(text: string): string[] {
  const found: string[] = [];
  walk(parse(text), (node) => {
    if (!ts.isIdentifier(node) || !Object.hasOwn(SETTERS, node.text) || ts.isPropertyAccessExpression(node.parent) || ts.isBindingElement(node.parent)) return;
    for (let at: ts.Node = node; at; at = at.parent) if (ts.isVariableDeclaration(at) && ts.isIdentifier(at.name) && SETTERS[node.text].split(" ").includes(at.name.text)) return;
    found.push(lineOf(node.parent));
  });
  return found;
}

// Reading every source takes seconds, and more on a busy machine.
describe("the right to change what is in front", { timeout: 60_000 }, () => {
  it("is taken before anything is waited for, everywhere (#3795, #3874)", () => {
    // Each file is read once: App.tsx alone takes most of the time.
    const found = Object.entries(sources).filter(([name]) => !name.includes(".test.")).map(([name, text]) => ({ name, ...taken(text) }));
    expect(found.flatMap(({ name, late }) => late.map((what) => `${name}: ${what}`))).toEqual([]);
    expect(found.find(({ name }) => name === "./App.tsx")!.all.length).toBeGreaterThan(50);
  });

  it("is not taken late by a function or a handler that takes it itself", () => {
    const names = choosers(sources["./App.tsx"]);
    for (const name of ["startThread", "sendWork", "openCloudTask", "standaloneChat", "onOpen", "onOpenRun"]) expect(names).toContain(name);
    // Other files get them as handlers (`onOpen`), or by the name `openThread`; the rest of the names mean something of their own there.
    const handlers = new Set([...names].filter((name) => /^on[A-Z]/.test(name) || name === "openThread"));
    const late = Object.entries(sources).filter(([name]) => !name.includes(".test.")).flatMap(([name, text]) => calledLate(text, name === "./App.tsx" ? names : handlers).map((what) => `${name} ${what}`));
    // `onClose` chooses in the dialog that continues a question only; these two are closed after an answer, and choose nothing.
    expect(late).toEqual(["./LinkDialog.tsx copy: props.onClose()", "./RemoteSessions.tsx local: onClose()"]);
  });

  it("is given out by one Destination, and for a pop-out in one place", () => {
    const all = Object.entries(sources).filter(([name]) => !name.includes(".test.")).map(([, text]) => text).join("\n");
    expect(all.match(/new Destination\(/g)).toHaveLength(1);
    expect(all.match(/\.onlyChat\(/g)).toHaveLength(1);
  });

  it("is asked for by everything that changes it: the setters are used by those functions only", () => {
    // A cloud task's own page hands in the newer state of the task that is shown, and of no other.
    expect(unasked(sources["./App.tsx"])).toEqual(["applyCloudTask((shown) => (shown?.id === task.id ? task : shown))"]);
  });

  it.each([
    ["after an answer", "const f = async () => { await read(); select(destination.asks(), null); }"],
    ["after an answer in a branch", "const f = async () => { if (x) { await read(); } destination.watch(); }"],
    ["in a callback of one", "const f = () => { read().then((x) => select(destination.asks(), x)); }"],
    ["in a callback made after one", "const f = async () => { const all = await read(); all.forEach((x) => open(x, destination.asks())); }"],
    ["after an answer in the same branch", "const f = async () => { if (x) { await read(); destination.asks(); } else { return; } }"],
    ["after a branch that may go on", "const f = async () => { if (x) { await read(); if (y) return; } destination.asks(); }"],
    ["after an answer the branch depends on", "const f = async () => { if (await read()) destination.asks(); }"],
    ["when it fails", "const f = () => { read().catch(() => { destination.onlyChat(); }); }"],
    ["on a loop's next round", "const f = async () => { for (const x of all) { open(destination.asks()); await read(x); } }"],
  ])("taken %s is found", (_when, text) => {
    expect(taken(text).late).toHaveLength(1);
  });

  it.each([
    ["before the answer", "const f = async () => { const front = destination.asks(); await read(); select(front, null); }"],
    ["for the call that is waited for", "const f = async () => { await open(id, destination.asks()); }"],
    ["where another branch waits", "const f = async () => { if (x) { await read(); } else { destination.asks(); } }"],
    ["after a branch that waits and leaves", "const f = async () => { if (x) { await read(); return; } destination.asks(); }"],
    ["beside a function that waits", "const f = () => { const g = async () => { await read(); }; g(); destination.asks(); }"],
  ])("taken %s is in time", (_when, text) => {
    expect(taken(text)).toMatchObject({ all: [expect.any(String)], late: [] });
  });

  it("finds a function that takes it itself, called after an answer, through the functions between", () => {
    const app = "const start = async () => { const front = destination.asks(); await read(front); }; const send = async () => { await start(); }; const page = <Page onOpen={(id) => open(id, destination.asks())} />;";
    const names = choosers(app);
    expect([...names].sort()).toEqual(["onOpen", "send", "start"]);
    expect(calledLate("const f = async () => { await read(); await send(); }", names)).toHaveLength(1);
    expect(calledLate("const f = async () => { const { id } = await read(); props.onOpen(id); }", names)).toHaveLength(1);
    expect(calledLate("const f = () => { setTimeout(() => props.onOpen(1), 10); }", names)).toHaveLength(1);
    expect(calledLate("const f = async () => { await send(); }", names)).toEqual([]);
    expect(calledLate("const f = async (x) => { switch (x) { case 1: { await read(); return; } case 2: return send(); } }", names)).toEqual([]);
    expect(calledLate("const f = async (x) => { switch (x) { case 1: await read(); case 2: return send(); } }", names)).toHaveLength(1);
  });

  it("finds a setter used without asking", () => {
    expect(unasked("const f = async () => { await read(); applyView('ask'); }")).toEqual(["applyView('ask')"]);
    expect(unasked("const putView = (front, next) => { if (front.take()) applyView(next); };")).toEqual([]);
  });
});
