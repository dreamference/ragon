import { parse } from "smol-toml";

/** Reads a TOML file's text. Editors on Windows may put a byte order mark first; the engine reads past it. */
export function parseToml(text: string) {
  const plain = text.replace(/^\uFEFF/, "");
  try {
    return parse(plain);
  } catch (error) {
    const joined = joinAtEquals(plain);
    if (joined === plain) throw error;
    try {
      return parse(joined);
    } catch {
      throw error; // the message and the place are those of the file as it was written
    }
  }
}

// What the text is cut into, so that a `=` or a line break inside a string or a comment is left alone.
const TOKEN =
  /("""(?:[^\\"]|\\[\s\S]|"(?!""))*"{3,5}|'''(?:[^']|'(?!''))*'{3,5}|"(?:[^\\"\n]|\\.)*"|'[^'\n]*')|(#(?:[^\x00-\x08\x0a-\x1f\x7f]|\r(?!\n))*(?=\r?\n|$))|(\r?\n|[ \t]+)|([^\s"'#{}[\],=]+|[\s\S])/g;

/**
 * Takes out the line breaks and comments beside a `=` in an inline table. The Rust parser and
 * `dreamference/toml_reader.py` read them there, and smol-toml refuses them.
 */
function joinAtEquals(text: string): string {
  const out: string[] = [];
  const open: string[] = []; // the brackets around the current token
  let gap: { text: string; comment: boolean }[] = [];
  let last = "";
  for (const [piece, , comment, space] of text.matchAll(TOKEN)) {
    if (comment !== undefined || space !== undefined) {
      gap.push({ text: piece, comment: comment !== undefined });
      continue;
    }
    const beside = open.at(-1) === "{" && (last === "=" || piece === "=");
    for (const part of gap) out.push(beside && (part.comment || part.text.includes("\n")) ? " " : part.text);
    gap = [];
    if (piece === "{" || piece === "[") open.push(piece);
    else if (piece === "}" || piece === "]") open.pop();
    last = piece;
    out.push(piece);
  }
  return out.concat(gap.map((part) => part.text)).join("");
}
