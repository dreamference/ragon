import { parseAst, transformWithOxc, type Plugin } from "vite";

export const safariTarget = "safari15.4";

function incompatibleRegExp(pattern: string, flags: string): string | undefined {
  if (flags.includes("v")) return "RegExp Unicode sets (v flag)";
  // Ignore escaped characters and character classes when looking for group syntax.
  const groups = pattern.replace(/\\[\s\S]|\[(?:\\[\s\S]|[^\]\\])*\]/g, "");
  if (/\(\?<[=!]/.test(groups)) return "RegExp lookbehind";
  if (/\(\?[ims-]+:/.test(groups)) return "RegExp modifiers";
  const names = [...groups.matchAll(/\(\?<([^=!>]+)>/g)].map((match) => match[1]);
  if (new Set(names).size !== names.length) return "duplicate RegExp group names";
}

type Node = {
  type?: string;
  start?: number;
  regex?: { pattern: string; flags: string };
  callee?: { type: string; name?: string };
  handler?: unknown;
  arguments?: { type: string; value?: unknown; expressions?: unknown[]; quasis?: { value: { cooked: string } }[] }[];
};

function stringValue(node: NonNullable<Node["arguments"]>[number] | undefined): string | undefined {
  if (node?.type === "Literal" && typeof node.value === "string") return node.value;
  if (node?.type === "TemplateLiteral" && !node.expressions?.length) return node.quasis?.[0]?.value.cooked;
}

/** Check actual executable patterns, including literals lowered to RegExp constructor calls. */
export function incompatibleRegExps(code: string): string[] {
  const issues: string[] = [];
  const pending: { value: unknown; caught: boolean }[] = [{ value: parseAst(code), caught: false }];
  while (pending.length) {
    const { value, caught } = pending.pop()!;
    if (!value || typeof value !== "object") continue;
    const node: Node = value;
    let issue: string | undefined;
    if (node.regex) {
      issue = incompatibleRegExp(node.regex.pattern, node.regex.flags);
    } else if ((node.type === "CallExpression" || node.type === "NewExpression")
      && node.callee?.type === "Identifier" && node.callee.name === "RegExp") {
      const pattern = stringValue(node.arguments?.[0]);
      const flags = stringValue(node.arguments?.[1]);
      // Marked probes constructor support and uses a different pattern when the probe throws.
      if (!(caught && pattern === "(?<=1)(?<!1)" && flags === undefined)) {
        issue = incompatibleRegExp(pattern ?? "", flags ?? "");
      }
    }
    if (issue) {
      const offset = node.start ?? 0;
      const line = code.slice(0, offset).split("\n").length;
      const column = offset - code.lastIndexOf("\n", offset - 1);
      issues.push(`${line}:${column}: ${issue}`);
    }
    for (const [key, child] of Object.entries(value)) {
      if (Array.isArray(child)) {
        for (const item of child) pending.push({ value: item, caught });
      } else if (child && typeof child === "object") {
        pending.push({ value: child, caught: caught || (node.type === "TryStatement" && key === "block" && !!node.handler) });
      }
    }
  }
  return issues;
}

export function safariCompatibility(): Plugin {
  return {
    name: "safari-15.4-compatibility",
    apply: "build",
    generateBundle: {
      order: "post",
      async handler(_options, bundle) {
        const issues: string[] = [];
        for (const file of Object.values(bundle)) {
          if (!/\.[cm]?js$/.test(file.fileName)) continue;
          const code = file.type === "chunk" ? file.code
            : typeof file.source === "string" ? file.source : new TextDecoder().decode(file.source);
          for (const issue of incompatibleRegExps(code)) issues.push(`${file.fileName}:${issue}`);
          // Compare the same printer at both targets so formatting differences are ignored.
          const modern = await transformWithOxc(code, file.fileName, { target: "esnext" });
          const safari = await transformWithOxc(code, file.fileName, { target: safariTarget });
          if (modern.code !== safari.code) issues.push(`${file.fileName}: syntax requires lowering for Safari 15.4`);
        }
        if (issues.length) this.error(`Safari 15.4 cannot parse the production bundle:\n${issues.join("\n")}`);
        this.info("Safari 15.4 syntax check passed for all JavaScript bundles");
      },
    },
  };
}
