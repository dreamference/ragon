import lines from "./trust-lines.json";
import { shortFingerprint } from "../../../../primary";

/** The primary's certificate authority, as the page reads it. */
export interface Authority {
  /** The certificate, or null while the primary has none. */
  pem: string | null;
  /** The primary's web page on its own network name, as it reports it; null when not known. */
  web: string | null;
  /** The SHA-256 of the authority a sign-in is held to, in hex: what a client compares; absent when the primary did not name it. */
  authority?: string;
}

/** The response header in which the same server names that authority. */
export const AUTHORITY_HEADER = "x-ragon-authority";

/** That authority, only if it is a SHA-256: it is shown as the cluster's identity. */
export function named(value: unknown): { authority?: string } {
  return typeof value === "string" && shortFingerprint(value) !== null ? { authority: value } : {};
}

/** The response header in which the server of `/ragon/v1/ca.pem` names the address that certificate covers. */
export const WEB_HEADER = "x-ragon-lan-web";

/** The word a line carries for a name the primary did not report. */
export const PLACEHOLDER = "PRIMARY-NAME";

/** The file name the download gets; every line names it. */
export const AUTHORITY_FILE = "ragon-ca.pem";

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

/** A reported address, only if it is a plain https origin: it goes into a shell line. */
export function reported(value: unknown): string | null {
  return typeof value === "string" && /^https:\/\/[A-Za-z0-9.-]+(:\d{1,5})?$/.test(value) ? value : null;
}

/** The line for each common tool, with the primary's own address, or a placeholder, filled in. */
export function trustLines({ web }: Pick<Authority, "web">): { id: string; tool: string; line: string }[] {
  const page = web ?? `https://${PLACEHOLDER}.local:8443`;
  return lines.map(({ id, tool, line }) => ({ id, tool, line: line.replace("{web}", page) }));
}
