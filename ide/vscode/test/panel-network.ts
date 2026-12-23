/**
 * The network reader for `media/main.js` alone, the minified desktop/ui panel (T4, spec §6, §9): the
 * same rule as `networkCode` in bundle.test.ts, read from the syntax tree. The word reader takes a
 * quote or a slash in minified code for the start of something else, and reports imports that are
 * not there.
 *
 * Every name that opens a connection or runs code from elsewhere is a finding wherever the code reads
 * it. The window is followed through variables, conditions and returned values, and a name on it that
 * the tree cannot tell (`window[name]`) is a finding too, as is the window handed by name to a function
 * that reads such a name from it. It is not followed further through arguments: React hands the window
 * around as one event target among the page's elements. The page's policy refuses a request either way.
 */
import ts from "typescript";

/** Names that reach the network, start another script context, or load or build code. */
const FORBIDDEN: ReadonlySet<string> = new Set([
  "fetch", "XMLHttpRequest", "WebSocket", "EventSource", "WebTransport", "RTCPeerConnection", "sendBeacon",
  "Worker", "SharedWorker", "serviceWorker", "importScripts", "createRequire", "require", "eval", "Function",
]);

/** The globals that hold the ones above as properties. */
const WINDOWS: ReadonlySet<string> = new Set(["window", "self", "globalThis", "top", "parent", "frames", "navigator"]);

/** Properties whose value is a window or the navigator, on any object. */
const WINDOW_PROPERTIES: ReadonlySet<string> = new Set([
  "window", "self", "globalThis", "navigator", "defaultView", "parentWindow", "contentWindow",
]);

type FunctionLike = ts.FunctionDeclaration | ts.FunctionExpression | ts.ArrowFunction;

const isFunctionLike = (node: ts.Node | undefined): node is FunctionLike =>
  node !== undefined && (ts.isFunctionDeclaration(node) || ts.isFunctionExpression(node) || ts.isArrowFunction(node));

/** Whether an identifier only names a member or a label, so nothing is read through it. */
function namesOnly(node: ts.Identifier): boolean {
  const parent = node.parent;
  return (
    (ts.isPropertyAccessExpression(parent) && parent.name === node) ||
    (ts.isBindingElement(parent) && parent.propertyName === node) ||
    ((ts.isPropertyAssignment(parent) || ts.isMethodDeclaration(parent) || ts.isPropertyDeclaration(parent) ||
      ts.isGetAccessor(parent) || ts.isSetAccessor(parent)) && parent.name === node) ||
    ts.isLabeledStatement(parent) || ts.isBreakOrContinueStatement(parent)
  );
}

/** Every way `text` could reach the network, one line each; empty when there is none. */
export function panelNetworkCode(name: string, text: string): string[] {
  const file = ts.createSourceFile("main.js", text, ts.ScriptTarget.ESNext, true, ts.ScriptKind.JS);
  const program = ts.createProgram(["main.js"], { allowJs: true, noLib: true, noResolve: true, target: ts.ScriptTarget.ESNext }, {
    fileExists: (path) => path === "main.js",
    readFile: () => undefined,
    getSourceFile: (path) => (path === "main.js" ? file : undefined),
    getDefaultLibFileName: () => "",
    getCurrentDirectory: () => "",
    getCanonicalFileName: (path) => path,
    useCaseSensitiveFileNames: () => true,
    getNewLine: () => "\n",
    writeFile: () => undefined,
  });
  const checker = program.getTypeChecker();
  const found = new Set<string>();
  const report = (node: ts.Node, what: string) => {
    const at = node.getStart(file);
    found.add(`${name}: ${what} at ${at}: ${text.slice(Math.max(0, at - 30), at + 50).replace(/\s+/g, " ")}`);
  };
  if (program.getSyntacticDiagnostics(file).length) return [`${name}: does not parse`];

  const cache = new Map<ts.Identifier, ts.Symbol | undefined>();
  /** The local declaration an identifier reads; undefined for a global. */
  const symbolOf = (node: ts.Identifier): ts.Symbol | undefined => {
    if (!cache.has(node)) {
      const symbol = ts.isShorthandPropertyAssignment(node.parent)
        ? checker.getShorthandAssignmentValueSymbol(node.parent)
        : checker.getSymbolAtLocation(node);
      cache.set(node, symbol?.declarations?.length ? symbol : undefined);
    }
    return cache.get(node);
  };
  const literal = (node: ts.Expression): string | undefined => (ts.isStringLiteralLike(node) || ts.isNumericLiteral(node) ? node.text : undefined);

  const nodes: ts.Node[] = [];
  (function collect(node: ts.Node): void {
    nodes.push(node);
    ts.forEachChild(node, collect);
  })(file);

  /** What each local variable is ever set to; undefined where the tree does not say (a parameter, a loop, a pattern). */
  const writes = new Map<ts.Symbol, { value: ts.Expression | undefined; at: number }[]>();
  const wrote = (target: ts.Node, value: ts.Expression | undefined) => {
    const symbol = ts.isIdentifier(target) ? symbolOf(target) : undefined;
    if (symbol) writes.set(symbol, [...(writes.get(symbol) ?? []), { value, at: target.pos }]);
  };
  const isAssignment = (node: ts.Node): node is ts.BinaryExpression =>
    ts.isBinaryExpression(node) && node.operatorToken.kind >= ts.SyntaxKind.FirstAssignment && node.operatorToken.kind <= ts.SyntaxKind.LastAssignment;
  for (const node of nodes) {
    if (ts.isParameter(node) || ts.isBindingElement(node)) wrote(node.name, undefined);
    else if (ts.isVariableDeclaration(node)) {
      const looped = ts.isForInStatement(node.parent.parent) || ts.isForOfStatement(node.parent.parent);
      if (node.initializer || looped) wrote(node.name, looped ? undefined : node.initializer);
    } else if (isAssignment(node)) {
      // `x += y` only makes a number or a string longer, so what x began as decides it.
      if (node.operatorToken.kind !== ts.SyntaxKind.PlusEqualsToken) wrote(node.left, node.operatorToken.kind === ts.SyntaxKind.EqualsToken ? node.right : undefined);
      if (ts.isObjectLiteralExpression(node.left) || ts.isArrayLiteralExpression(node.left)) {
        ts.forEachChild(node.left, function each(child): void {
          wrote(child, undefined);
          ts.forEachChild(child, each);
        });
      }
    } else if ((ts.isForInStatement(node) || ts.isForOfStatement(node)) && ts.isIdentifier(node.initializer)) wrote(node.initializer, undefined);
  }
  const NUMBER_OPERATORS: ReadonlySet<ts.SyntaxKind> = new Set([
    ts.SyntaxKind.MinusToken, ts.SyntaxKind.AsteriskToken, ts.SyntaxKind.SlashToken, ts.SyntaxKind.PercentToken, ts.SyntaxKind.BarToken,
    ts.SyntaxKind.AmpersandToken, ts.SyntaxKind.LessThanLessThanToken, ts.SyntaxKind.GreaterThanGreaterThanToken, ts.SyntaxKind.GreaterThanGreaterThanGreaterThanToken,
  ]);
  /** Whether a computed key is certainly none of the names above: a number, or a text whose fixed start rules them out. */
  const harmless = (key: ts.Expression, seen: ReadonlySet<ts.Symbol> = new Set()): boolean => {
    const starts = (text: string) => text !== "" && [...FORBIDDEN, ...WINDOW_PROPERTIES].every((word) => !word.startsWith(text) && !text.startsWith(word));
    if (ts.isParenthesizedExpression(key)) return harmless(key.expression, seen);
    if (ts.isNumericLiteral(key) || ts.isPrefixUnaryExpression(key) || ts.isPostfixUnaryExpression(key)) return true;
    if (ts.isStringLiteralLike(key)) return starts(key.text);
    if (ts.isTemplateExpression(key)) return starts(key.head.text);
    if (ts.isBinaryExpression(key)) {
      if (NUMBER_OPERATORS.has(key.operatorToken.kind)) return true;
      return key.operatorToken.kind === ts.SyntaxKind.PlusToken && harmless(key.left, seen) && (!ts.isNumericLiteral(key.left) || harmless(key.right, seen));
    }
    if (!ts.isIdentifier(key)) return false;
    const symbol = symbolOf(key);
    const values = symbol && writes.get(symbol);
    if (!symbol || !values || seen.has(symbol)) return false;
    // `for (i = 0; …; i++)` with nothing else set to `i` inside: a number there, whatever it is elsewhere.
    const counted = ts.findAncestor(key, (up) => {
      if (!ts.isForStatement(up) || !up.initializer || !up.incrementor || !up.condition || key.pos < up.statement.pos) return false;
      const step = up.incrementor;
      if (!ts.isPostfixUnaryExpression(step) || !ts.isIdentifier(step.operand) || symbolOf(step.operand) !== symbol) return false;
      const start = values.filter(({ at }) => at >= up.initializer!.pos && at < up.initializer!.end);
      return start.length === 1 && start[0].value !== undefined && ts.isNumericLiteral(start[0].value) &&
        !values.some(({ at }) => at >= up.condition!.pos && at < up.end);
    });
    if (counted) return true;
    return values.every(({ value }) => value !== undefined && harmless(value, new Set([...seen, symbol])));
  };

  /** Variables that may hold a window, and functions that may return one. */
  const holders = new Set<ts.Symbol>();
  const returning = new Set<ts.Node>();
  const functionOf = (callee: ts.Expression): FunctionLike | undefined => {
    const target = ts.isParenthesizedExpression(callee) ? callee.expression : callee;
    if (isFunctionLike(target)) return target;
    if (!ts.isIdentifier(target)) return undefined;
    const declaration = symbolOf(target)?.valueDeclaration;
    if (isFunctionLike(declaration)) return declaration;
    return declaration && ts.isVariableDeclaration(declaration) && isFunctionLike(declaration.initializer) ? declaration.initializer : undefined;
  };
  const ownerOf = (node: ts.Node): ts.Node | undefined => ts.findAncestor(node.parent, (up) => ts.isFunctionLike(up));
  const holds = (node: ts.Expression): boolean => {
    if (ts.isParenthesizedExpression(node)) return holds(node.expression);
    if (ts.isIdentifier(node)) {
      const symbol = symbolOf(node);
      return symbol ? holders.has(symbol) : WINDOWS.has(node.text);
    }
    if (node.kind === ts.SyntaxKind.ThisKeyword) {
      return ts.findAncestor(node.parent, (up) => ts.isClassLike(up) || (ts.isFunctionLike(up) && !ts.isArrowFunction(up))) === undefined;
    }
    if (ts.isPropertyAccessExpression(node)) return WINDOW_PROPERTIES.has(node.name.text);
    if (ts.isElementAccessExpression(node)) return WINDOW_PROPERTIES.has(literal(node.argumentExpression) ?? "");
    if (ts.isConditionalExpression(node)) return holds(node.whenTrue) || holds(node.whenFalse);
    if (ts.isBinaryExpression(node)) {
      switch (node.operatorToken.kind) {
        case ts.SyntaxKind.CommaToken:
        case ts.SyntaxKind.EqualsToken:
        case ts.SyntaxKind.AmpersandAmpersandToken:
          return holds(node.right);
        case ts.SyntaxKind.BarBarToken:
        case ts.SyntaxKind.QuestionQuestionToken:
        case ts.SyntaxKind.BarBarEqualsToken:
        case ts.SyntaxKind.QuestionQuestionEqualsToken:
          return holds(node.left) || holds(node.right);
        default:
          return false;
      }
    }
    if (ts.isCallExpression(node)) {
      const target = functionOf(node.expression);
      return target !== undefined && returning.has(target);
    }
    return false;
  };
  const hold = (target: ts.Node | undefined): boolean => {
    if (!target || !ts.isIdentifier(target)) return false;
    const symbol = symbolOf(target);
    if (!symbol || holders.has(symbol)) return false;
    holders.add(symbol);
    return true;
  };
  for (let moved = true; moved; ) {
    moved = false;
    for (const node of nodes) {
      if ((ts.isVariableDeclaration(node) || ts.isParameter(node)) && node.initializer && holds(node.initializer)) {
        moved = hold(node.name) || moved;
      } else if (isAssignment(node) && holds(node.right)) {
        moved = hold(node.left) || moved;
      } else if (ts.isBindingElement(node) && WINDOW_PROPERTIES.has((node.propertyName ?? node.name).getText(file))) {
        moved = hold(node.name) || moved;
      } else if (ts.isReturnStatement(node) && node.expression && holds(node.expression)) {
        const owner = ownerOf(node);
        if (owner && !returning.has(owner)) moved = Boolean(returning.add(owner));
      } else if (ts.isArrowFunction(node) && !ts.isBlock(node.body) && !returning.has(node) && holds(node.body)) {
        moved = Boolean(returning.add(node));
      }
    }
  }

  /** Variables something is read from by a name the tree cannot tell. */
  const readByName = new Set<ts.Symbol>();
  for (const node of nodes) {
    if (ts.isElementAccessExpression(node) && ts.isIdentifier(node.expression) && literal(node.argumentExpression) === undefined && !harmless(node.argumentExpression)) {
      const symbol = symbolOf(node.expression);
      if (symbol) readByName.add(symbol);
    }
  }
  /** Whether a pattern takes its names out of a window. */
  const takesFromWindow = (node: ts.BindingElement): boolean => {
    let up: ts.Node = node;
    while (ts.isBindingElement(up) || ts.isObjectBindingPattern(up) || ts.isArrayBindingPattern(up)) up = up.parent;
    return ts.isVariableDeclaration(up) && up.initializer !== undefined && holds(up.initializer);
  };

  for (const node of nodes) {
    if (ts.isIdentifier(node) && FORBIDDEN.has(node.text)) {
      const parent = node.parent;
      const read = !namesOnly(node) || ts.isPropertyAccessExpression(parent) || ts.isBindingElement(parent);
      if (read) report(node, node.text);
    } else if (ts.isElementAccessExpression(node)) {
      const key = literal(node.argumentExpression);
      if (key !== undefined && FORBIDDEN.has(key)) report(node, `[${JSON.stringify(key)}]`);
      else if (key === undefined && holds(node.expression) && !harmless(node.argumentExpression)) report(node, "a computed name on the window");
    } else if (ts.isBindingElement(node) && node.propertyName) {
      const key = ts.isComputedPropertyName(node.propertyName) ? literal(node.propertyName.expression) : ts.isStringLiteral(node.propertyName) ? node.propertyName.text : "";
      if (key === undefined ? takesFromWindow(node) : FORBIDDEN.has(key)) report(node, "a computed or quoted name taken out of an object");
    } else if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) {
      report(node, "import()");
    } else if (ts.isImportDeclaration(node) || ts.isImportEqualsDeclaration(node) || (ts.isExportDeclaration(node) && node.moduleSpecifier)) {
      report(node, "an import");
    } else if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression) && ts.isIdentifier(node.expression.expression) &&
      ["Reflect", "Object"].includes(node.expression.expression.text) && node.arguments.some(holds)) {
      report(node, "the window read through Reflect or Object");
    } else if (ts.isCallExpression(node)) {
      const parameters = functionOf(node.expression)?.parameters ?? [];
      node.arguments.forEach((argument, i) => {
        const name = parameters[i]?.name;
        const symbol = name && ts.isIdentifier(name) ? symbolOf(name) : undefined;
        if (symbol && readByName.has(symbol) && ts.isIdentifier(argument) && holds(argument) && !symbolOf(argument)) report(node, "the window handed to a function that reads a computed name from it");
      });
    }
  }
  return [...found];
}
