import { parse } from "smol-toml";

/** Reads a TOML file's text. Editors on Windows may put a byte order mark first; the engine reads past it. */
export function parseToml(text: string) {
  return parse(text.replace(/^\uFEFF/, ""));
}
