// The files of a computer that is signed in to a primary, for the tests.
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

export const sha256Of = (pem: string): string =>
  createHash("sha256").update(Buffer.from(/BEGIN CERTIFICATE-----([\s\S]*?)-----END/.exec(pem)![1], "base64")).digest("hex");

export const testToken = (claims: object): string => `fixture.${Buffer.from(JSON.stringify(claims)).toString("base64url")}.fixture`;

export interface TestSignIn {
  primary: string;
  /** The authority the person confirmed (PEM), kept as the pin. */
  authority: string;
  /** What the primary's machine shows (PEM), where that is another; kept beside the pin. */
  machine?: string;
  /** The account's access token, or a key. */
  accessToken?: string;
  key?: string;
  subject?: string;
}

/** Signs `codexHome` in, as the launcher leaves it. */
export function writeSignIn(codexHome: string, { primary, authority, machine, accessToken, key, subject = "account" }: TestSignIn): void {
  const pins = path.join(codexHome, "nodes", primary);
  fs.mkdirSync(pins, { recursive: true });
  fs.writeFileSync(path.join(pins, "ca.pem"), authority);
  if (machine) fs.writeFileSync(path.join(pins, "machine-ca.pem"), machine);
  fs.writeFileSync(path.join(codexHome, "primary.json"), JSON.stringify({
    primary_id: primary, primary_name: primary, authority_sha256: sha256Of(authority), ...(machine && { machine_sha256: sha256Of(machine) }),
    kind: key ? "key" : "account", ...(key && { key_mark: createHash("sha256").update(`ragon api key\0${key}`).digest("hex").slice(0, 32) }),
  }));
  fs.writeFileSync(path.join(codexHome, "auth.json"), JSON.stringify(key ? { OPENAI_API_KEY: key } : {
    tokens: {
      id_token: testToken({ sub: subject, "https://ragon.dev/auth": { org: primary } }), access_token: accessToken, refresh_token: "refresh", account_id: subject,
    },
  }));
}
