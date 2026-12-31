// A small subset of ICU MessageFormat for the Admin tables: {name}, {name, plural, ...} and
// {name, select, ...}, with # for the plural's number. Numbers and plural categories come from Intl.

export type MessageNode =
  | { kind: "text"; text: string }
  | { kind: "argument"; name: string }
  | { kind: "number" }
  | { kind: "plural"; name: string; cases: Record<string, MessageNode[]> }
  | { kind: "select"; name: string; cases: Record<string, MessageNode[]> };

export type MessageValues = Readonly<Record<string, string | number>>;

const NAME = /^[A-Za-z][A-Za-z0-9_]*$/;
const CASE = /^(=\d+|zero|one|two|few|many|other|[A-Za-z][A-Za-z0-9_-]*)$/;

class Parser {
  private at = 0;
  private readonly source: string;

  constructor(source: string) {
    this.source = source;
  }

  parse(): MessageNode[] {
    const nodes = this.message(false, false);
    if (this.at !== this.source.length) throw new Error(`Unexpected "}" at ${this.at}`);
    return nodes;
  }

  private message(nested: boolean, plural: boolean): MessageNode[] {
    const nodes: MessageNode[] = [];
    let text = "";
    const flush = () => {
      if (text) nodes.push({ kind: "text", text });
      text = "";
    };
    while (this.at < this.source.length) {
      const char = this.source[this.at];
      if (char === "}") {
        if (!nested) throw new Error(`Unexpected "}" at ${this.at}`);
        break;
      }
      if (char === "{") {
        flush();
        nodes.push(this.argument());
        continue;
      }
      if (char === "#" && plural) {
        flush();
        nodes.push({ kind: "number" });
        this.at += 1;
        continue;
      }
      text += char;
      this.at += 1;
    }
    flush();
    return nodes;
  }

  private argument(): MessageNode {
    this.at += 1;
    const close = this.source.indexOf("}", this.at);
    const comma = this.source.indexOf(",", this.at);
    if (close < 0) throw new Error("Unclosed argument");
    if (comma < 0 || close < comma) {
      const name = this.source.slice(this.at, close).trim();
      if (!NAME.test(name)) throw new Error(`Invalid argument name "${name}"`);
      this.at = close + 1;
      return { kind: "argument", name };
    }
    const name = this.source.slice(this.at, comma).trim();
    if (!NAME.test(name)) throw new Error(`Invalid argument name "${name}"`);
    const typeEnd = this.source.indexOf(",", comma + 1);
    if (typeEnd < 0) throw new Error(`Argument ${name} has no cases`);
    const type = this.source.slice(comma + 1, typeEnd).trim();
    if (type !== "plural" && type !== "select") throw new Error(`Unknown argument type "${type}"`);
    this.at = typeEnd + 1;
    const cases: Record<string, MessageNode[]> = {};
    for (;;) {
      this.skipSpace();
      if (this.source[this.at] === "}") {
        this.at += 1;
        break;
      }
      const open = this.source.indexOf("{", this.at);
      if (open < 0) throw new Error(`Argument ${name} is not closed`);
      const label = this.source.slice(this.at, open).trim();
      if (!CASE.test(label) || Object.hasOwn(cases, label)) throw new Error(`Invalid case "${label}" in ${name}`);
      this.at = open + 1;
      cases[label] = this.message(true, type === "plural");
      if (this.source[this.at] !== "}") throw new Error(`Case ${label} of ${name} is not closed`);
      this.at += 1;
    }
    if (!Object.hasOwn(cases, "other")) throw new Error(`Argument ${name} needs an "other" case`);
    return { kind: type, name, cases };
  }

  private skipSpace(): void {
    while (this.at < this.source.length && /\s/.test(this.source[this.at])) this.at += 1;
  }
}

const parsed = new Map<string, MessageNode[]>();

/** Parse a message once; throws on unbalanced braces, bad names or a plural without "other". */
export function parseMessage(source: string): MessageNode[] {
  let nodes = parsed.get(source);
  if (!nodes) {
    nodes = new Parser(source).parse();
    parsed.set(source, nodes);
  }
  return nodes;
}

/** Every argument a message reads, with how it reads it ("plain", "plural" or "select"). */
export function messageArguments(source: string): Map<string, string> {
  const found = new Map<string, string>();
  const walk = (nodes: MessageNode[]) => {
    for (const node of nodes) {
      if (node.kind === "argument") {
        if (!found.has(node.name)) found.set(node.name, "plain");
      } else if (node.kind === "plural" || node.kind === "select") {
        found.set(node.name, node.kind);
        Object.values(node.cases).forEach(walk);
      }
    }
  };
  walk(parseMessage(source));
  return found;
}

/** The text a reader sees around the arguments, for length limits and untranslated checks. */
export function visibleText(source: string): string {
  const walk = (nodes: MessageNode[]): string =>
    nodes.map((node) => node.kind === "text" ? node.text
      : node.kind === "plural" || node.kind === "select" ? walk(node.cases.other) : "").join("");
  return walk(parseMessage(source));
}

/** The arguments a reader sees: plain arguments, and plural counts whose "other" case prints "#". */
export function shownArguments(source: string): Set<string> {
  const shown = new Set<string>();
  const prints = (nodes: MessageNode[]): boolean => nodes.some((node) => node.kind === "number");
  const walk = (nodes: MessageNode[]) => {
    for (const node of nodes) {
      if (node.kind === "argument") shown.add(node.name);
      if (node.kind === "plural" && prints(node.cases.other ?? [])) shown.add(node.name);
      if (node.kind === "plural" || node.kind === "select") Object.values(node.cases).forEach(walk);
    }
  };
  walk(parseMessage(source));
  return shown;
}

/**
 * Plural arguments with a case that covers more than one count yet prints no number. Arabic
 * "many {عقدة}" covers 11 to 99, so "Showing 2 of 23" would lose the 23; "one {عقدة واحدة}" names
 * its single count and passes. Exact cases ("=0") always pass.
 */
export function countlessPluralArguments(source: string, locale: string): Set<string> {
  const found = new Set<string>();
  const prints = (nodes: MessageNode[], name: string): boolean =>
    nodes.some((node) => node.kind === "number" || (node.kind === "argument" && node.name === name)
      || (node.kind === "select" && Object.values(node.cases).some((nested) => prints(nested, name))));
  const walk = (nodes: MessageNode[]) => {
    for (const node of nodes) {
      if (node.kind === "plural") {
        for (const [label, nested] of Object.entries(node.cases)) {
          if (!label.startsWith("=") && coversSeveralCounts(locale, label) && !prints(nested, node.name)) found.add(node.name);
        }
      }
      if (node.kind === "plural" || node.kind === "select") Object.values(node.cases).forEach(walk);
    }
  };
  walk(parseMessage(source));
  return found;
}

const severalCounts = new Map<string, boolean>();

function coversSeveralCounts(locale: string, category: string): boolean {
  const key = `${locale}\u0000${category}`;
  let several = severalCounts.get(key);
  if (several === undefined) {
    let counts = 0;
    for (let value = 0; value <= 1000 && counts < 2; value += 1) {
      if (pluralCategory(locale, value) === category) counts += 1;
    }
    several = counts > 1;
    severalCounts.set(key, several);
  }
  return several;
}

/**
 * The plural cases a counted noun needs in a language: those the counts 0 to 100 select. A missing "zero" reads
 * as "other". Empty for a language with one form.
 */
export function inflectedCases(locale: string): string[] {
  const cases = new Set<string>();
  for (let value = 0; value <= 100; value += 1) cases.add(pluralCategory(locale, value));
  cases.delete("zero");
  return cases.size > 1 ? [...cases] : [];
}

/** Plural case labels a message uses, per plural argument. */
export function pluralCases(source: string): Map<string, string[]> {
  const found = new Map<string, string[]>();
  const walk = (nodes: MessageNode[]) => {
    for (const node of nodes) {
      if (node.kind === "plural") found.set(node.name, Object.keys(node.cases));
      if (node.kind === "plural" || node.kind === "select") Object.values(node.cases).forEach(walk);
    }
  };
  walk(parseMessage(source));
  return found;
}

const FIRST_STRONG_ISOLATE = "\u2068";
const POP_DIRECTIONAL_ISOLATE = "\u2069";
const numberFormats = new Map<string, Intl.NumberFormat>();
const pluralRules = new Map<string, Intl.PluralRules>();

/** Format a number for one language (Arabic keeps the Western digits its website uses). */
export function formatNumber(locale: string, value: number, options: Intl.NumberFormatOptions = {}): string {
  const key = `${locale}|${JSON.stringify(options)}`;
  let format = numberFormats.get(key);
  if (!format) {
    format = new Intl.NumberFormat(locale === "ar" ? "ar-u-nu-latn" : locale, options);
    numberFormats.set(key, format);
  }
  return format.format(value);
}

function pluralCategory(locale: string, value: number): string {
  let rules = pluralRules.get(locale);
  if (!rules) {
    rules = new Intl.PluralRules(locale);
    pluralRules.set(locale, rules);
  }
  return rules.select(value);
}

/**
 * Format a parsed message. Text arguments are wrapped in Unicode isolates for right-to-left
 * languages so node names, accounts and identifiers keep their own direction inside a sentence.
 */
export function formatMessage(
  source: string,
  values: MessageValues,
  locale: string,
  isolate: boolean,
  context = source,
  // The language the message is written in: its plural categories are that language's, while numbers
  // keep the reader's digits and grouping (an English fallback in Japanese still says "1 node").
  grammar = locale,
): string {
  const value = (name: string): string | number => {
    if (!Object.hasOwn(values, name)) throw new Error(`Missing placeholder ${name} for ${context}`);
    return values[name];
  };
  const walk = (nodes: MessageNode[], count?: number): string => nodes.map((node) => {
    switch (node.kind) {
      case "text":
        return node.text;
      case "number":
        return count === undefined ? "#" : formatNumber(locale, count);
      case "argument": {
        const argument = value(node.name);
        if (typeof argument === "number") return formatNumber(locale, argument);
        return isolate && argument ? `${FIRST_STRONG_ISOLATE}${argument}${POP_DIRECTIONAL_ISOLATE}` : argument;
      }
      case "plural": {
        const raw = value(node.name);
        const amount = typeof raw === "number" ? raw : Number(raw);
        const exact = node.cases[`=${amount}`];
        const chosen = exact ?? node.cases[pluralCategory(grammar, amount)] ?? node.cases.other;
        return walk(chosen, amount);
      }
      case "select": {
        const chosen = node.cases[String(value(node.name))] ?? node.cases.other;
        return walk(chosen, count);
      }
    }
  }).join("");
  return walk(parseMessage(source));
}
