import lines from "./trust-lines.json";

/** The primary's certificate authority, as the page reads it. */
export interface Authority {
  /** The certificate, or null while the primary has none. */
  pem: string | null;
  /** The origin of the primary's web page, `https://name:port`. */
  origin: string;
}

/** The file name the download gets; every line names it. */
export const AUTHORITY_FILE = "ragon-ca.pem";

/** The port of the primary's model API. */
const API_PORT = 8000;

/** One certificate and nothing else: a key, or a page in its place, is never offered. */
export function certificateOnly(text: string): string {
  if (!/^\s*-----BEGIN CERTIFICATE-----[A-Za-z0-9+/=\s]+-----END CERTIFICATE-----\s*$/.test(text)) {
    throw new Error("not a certificate");
  }
  return text;
}

/** The certificate's SHA-256, in upper-case pairs joined by colons, as `ragon-admin` prints it. */
export async function fingerprint(pem: string): Promise<string> {
  const der = Uint8Array.from(atob(pem.replace(/-----[^-]+-----|\s/g, "")), char => char.charCodeAt(0));
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", der));
  return Array.from(digest, byte => byte.toString(16).padStart(2, "0").toUpperCase()).join(":");
}

/** The primary's model API, on the name the page was reached by. */
export function apiOrigin(origin: string): string {
  return `https://${new URL(origin).hostname}:${API_PORT}`;
}

/** The line for each common tool, with the primary's addresses filled in. */
export function trustLines(origin: string): { id: string; tool: string; line: string }[] {
  const api = apiOrigin(origin);
  return lines.map(({ id, tool, line }) => ({ id, tool, line: line.replace("{api}", api).replace("{web}", new URL(origin).origin) }));
}
