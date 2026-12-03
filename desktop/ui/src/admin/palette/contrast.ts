// WCAG contrast of the page's own colour tokens, read from styles.css so a changed token is checked.
export const minimum = 4.5;

const channel = (v: number) => (v /= 255) <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
export function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map(i => parseInt(hex.slice(i, i + 2), 16));
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
}
export function ratio(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** Tokens of one theme: the `:root` block, overridden by the block `selector` names (dark). */
export function tokens(css: string, theme: "light" | "dark"): Record<string, string> {
  const block = (selector: string) => {
    const at = css.indexOf(`${selector} {`);
    const end = css.indexOf("}", at);
    return at < 0 ? {} : Object.fromEntries([...css.slice(at, end).matchAll(/(--[\w-]+):\s*(#[0-9a-fA-F]{6})\b/g)].map(m => [m[1], m[2]]));
  };
  return theme === "light" ? block(":root") : { ...block(":root"), ...block(':root[data-theme="dark"]') };
}

/** Text token on the surface it sits on, as the Admin page uses them (admin.css). */
export const pairs: [text: string, surface: string][] = [
  ["--text", "--canvas"], ["--text", "--panel"], ["--text", "--raised"], ["--muted", "--canvas"], ["--muted", "--panel"],
  ["--accent-text", "--canvas"], ["--accent-text", "--panel"], ["--on-accent", "--accent"],
];
