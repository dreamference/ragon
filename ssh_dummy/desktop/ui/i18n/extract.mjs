// Collect the Admin UI's English texts into i18n/en.json, keyed for translation.
//
// Sources: every `localized({...})` object in src/admin (strings, nested objects, arrays, and the
// msg("...") templates inside its functions) and every msg("...") call anywhere in src/admin.
// Keys are admin.<module>.<property path>; a function with several templates numbers them .2, .3.
// English texts that already have a key keep it, so the original shell and area keys stay.
//
//   node i18n/extract.mjs           rewrite en.json
//   node i18n/extract.mjs --prune   rewrite en.json and drop retired keys from every language
//   node i18n/extract.mjs --check   exit 1 when en.json is out of date or a text module leaks English
//   node i18n/extract.mjs --missing print {locale: [keys]} still to translate
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const HERE = dirname(fileURLToPath(import.meta.url));
const ADMIN = join(HERE, "..", "src", "admin");
// The app's own text modules outside Admin (the New project dialog): keys app.<export>.<property>.
const APP_TEXT = [join(HERE, "..", "src", "projectText.ts")];
const KEEP = /i18n:\s*keep/;
// The shell and area keys of the first translation pass: kept even before a source reads them.
const ORIGINAL = /^(mode\.admin|admin\.(area|node|confirm|job)\.[A-Za-z]+|admin\.ask\..+|admin\.(navigation|nodePicker|pageTitle|areaUnavailable|cancel|close|copy|showCommand))$/;
const WORDS = /[A-Za-z]{2,}[^\n]*\s[A-Za-z]{2,}|^[A-Z][a-z]{2,}/;

function files(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return files(path);
    return /\.(ts|tsx)$/.test(entry.name) && !/\.test\.|\.e2e\./.test(entry.name) ? [path] : [];
  }).sort();
}

function moduleName(path) {
  const parts = relative(ADMIN, path).split(sep);
  if (parts.length === 1) return "shell";
  return parts[0] === "pages" ? parts[1] : parts[0];
}

function literal(node) {
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) return node.text;
  return undefined;
}

function unwrap(node) {
  while (ts.isAsExpression(node) || ts.isSatisfiesExpression(node) || ts.isParenthesizedExpression(node)) node = node.expression;
  return node;
}

function propertyName(name) {
  if (ts.isIdentifier(name) || ts.isStringLiteral(name) || ts.isNumericLiteral(name)) return name.text;
  return undefined;
}

function isCall(node, name) {
  return ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === name;
}

function hasKeepComment(source, node) {
  const text = source.getFullText();
  const lineEnd = text.indexOf("\n", node.getEnd());
  if (KEEP.test(text.slice(node.getEnd(), lineEnd < 0 ? undefined : lineEnd))) return true;
  // A comment on its own line just above the property.
  return (ts.getLeadingCommentRanges(text, node.getFullStart()) ?? []).some((range) => {
    const lineStart = text.lastIndexOf("\n", range.pos - 1) + 1;
    return !text.slice(lineStart, range.pos).trim() && KEEP.test(text.slice(range.pos, range.end));
  });
}

/** Every English text with its proposed key, and every English literal a text module leaks. */
export function collect() {
  const found = [];
  const leaks = [];
  for (const path of [...files(ADMIN), ...APP_TEXT]) {
    const source = ts.createSourceFile(path, readFileSync(path, "utf8"), ts.ScriptTarget.Latest, true);
    const module = APP_TEXT.includes(path) ? "app" : `admin.${moduleName(path)}`;
    const claimed = new Set();
    const where = (node) => `${relative(join(HERE, ".."), path)}:${source.getLineAndCharacterOfPosition(node.getStart()).line + 1}`;

    const functionBody = (node, key) => {
      let index = 0;
      const visit = (child) => {
        if (isCall(child, "msg") && child.arguments.length) {
          const text = literal(child.arguments[0]);
          if (text !== undefined) {
            index += 1;
            found.push({ key: index === 1 ? key : `${key}.${index}`, text });
            claimed.add(child.arguments[0]);
          }
          child.arguments.slice(1).forEach((argument) => ts.forEachChild(argument, visit));
          return;
        }
        if (isCall(child, "translate") && child.arguments.length) {
          const text = literal(child.arguments[0]);
          if (text !== undefined) {
            index += 1;
            found.push({ key: index === 1 ? key : `${key}.${index}`, text });
            claimed.add(child.arguments[0]);
            return;
          }
        }
        const text = literal(child);
        if (text !== undefined && WORDS.test(text) && !ts.isPropertyAssignment(child.parent) && !ts.isElementAccessExpression(child.parent)
          && !ts.isLiteralTypeNode(child.parent) && !(ts.isBinaryExpression(child.parent) && /=/.test(child.parent.operatorToken.getText()))) {
          leaks.push(`${where(child)} ${key}: "${text}" is not wrapped in msg()`);
        }
        if (ts.isTemplateExpression(child)) {
          const head = child.head.text + child.templateSpans.map((span) => span.literal.text).join(" ");
          if (/[A-Za-z]{2,}/.test(head)) leaks.push(`${where(child)} ${key}: template \`${head.trim()}\` is not wrapped in msg()`);
        }
        ts.forEachChild(child, visit);
      };
      visit(node);
    };

    const objectLiteral = (node, key) => {
      node = unwrap(node);
      if (ts.isObjectLiteralExpression(node)) {
        for (const property of node.properties) {
          if (hasKeepComment(source, property)) continue;
          if (ts.isPropertyAssignment(property)) {
            const name = propertyName(property.name);
            if (name !== undefined) objectLiteral(property.initializer, `${key}.${name}`);
          } else if (ts.isMethodDeclaration(property)) {
            const name = propertyName(property.name);
            if (name !== undefined && property.body) functionBody(property.body, `${key}.${name}`);
          }
        }
      } else if (ts.isArrayLiteralExpression(node)) {
        node.elements.forEach((element, index) => objectLiteral(element, `${key}.${index}`));
      } else if (ts.isArrowFunction(node) || ts.isFunctionExpression(node)) {
        functionBody(node.body, key);
      } else {
        const text = literal(node);
        if (text !== undefined) {
          found.push({ key, text });
          claimed.add(node);
        } else if (ts.isTemplateExpression(node) || ts.isConditionalExpression(node) || ts.isBinaryExpression(node)) {
          functionBody(node, key);
        }
      }
    };

    const visit = (node) => {
      if (isCall(node, "localized") && node.arguments.length) {
        let name = "text";
        const declaration = node.parent;
        if (ts.isVariableDeclaration(declaration) && ts.isIdentifier(declaration.name)) name = declaration.name.text;
        objectLiteral(node.arguments[0], `${module}.${name}`);
        return;
      }
      if ((isCall(node, "msg") || isCall(node, "translate")) && node.arguments.length && !claimed.has(node.arguments[0])) {
        const text = literal(node.arguments[0]);
        if (text !== undefined) {
          const slug = text.replace(/\{[^}]*\}/g, " ").split(/[^A-Za-z0-9]+/).filter(Boolean).slice(0, 5)
            .map((word, index) => index ? word[0].toUpperCase() + word.slice(1).toLowerCase() : word.toLowerCase()).join("");
          found.push({ key: `${module}.text.${slug || "message"}`, text });
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
  }
  return { found, leaks };
}

const tablePath = (code) => join(HERE, `${code}.json`);
const read = (code) => JSON.parse(readFileSync(tablePath(code), "utf8"));
const write = (code, table) => writeFileSync(tablePath(code), `${JSON.stringify(table, null, 2)}\n`);
const locales = () => readdirSync(HERE).filter((name) => /^[a-z]+\.json$/.test(name)).map((name) => name.slice(0, -5));

/** The English table the sources ask for: original keys kept, new texts added, retired ones dropped. */
export function englishTable() {
  const current = read("en");
  const { found, leaks } = collect();
  const wanted = new Set(found.map(({ text }) => text));
  const table = {};
  const byText = new Map();
  for (const [key, text] of Object.entries(current)) {
    const original = ORIGINAL.test(key);
    if (!original && (!wanted.has(text) || byText.has(text))) continue;
    table[key] = text;
    if (!byText.has(text)) byText.set(text, key);
  }
  for (const { key, text } of found) {
    if (byText.has(text)) continue;
    let unique = key;
    for (let n = 2; Object.hasOwn(table, unique); n += 1) unique = `${key}~${n}`;
    table[unique] = text;
    byText.set(text, unique);
  }
  return { table, leaks };
}

function main() {
  const mode = process.argv[2];
  const { table, leaks } = englishTable();
  if (mode === "--missing") {
    const missing = {};
    for (const code of locales().filter((code) => code !== "en")) {
      const row = read(code);
      missing[code] = Object.keys(table).filter((key) => typeof row[key] !== "string" || !row[key].trim());
    }
    process.stdout.write(`${JSON.stringify(missing)}\n`);
    return;
  }
  const stale = JSON.stringify(read("en")) !== JSON.stringify(table);
  if (mode === "--check") {
    for (const leak of leaks) process.stderr.write(`leak: ${leak}\n`);
    if (stale) process.stderr.write("i18n/en.json is out of date: run node i18n/extract.mjs\n");
    process.exit(stale || leaks.length ? 1 : 0);
  }
  write("en", table);
  for (const code of mode === "--prune" ? locales().filter((code) => code !== "en") : []) {
    const row = read(code);
    const kept = Object.fromEntries(Object.keys(table).filter((key) => Object.hasOwn(row, key)).map((key) => [key, row[key]]));
    write(code, kept);
  }
  for (const leak of leaks) process.stderr.write(`leak: ${leak}\n`);
  process.stdout.write(`${Object.keys(table).length} keys; ${leaks.length} leaks\n`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) main();
