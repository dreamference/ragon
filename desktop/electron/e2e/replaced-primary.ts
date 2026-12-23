// A primary that shows its own certificate, for the tests that meet it with the real `ragon`
// (tracker #1108): `startPrimary(dir, id)` serves the gate's info page, its authority and a model
// list over TLS from `dir`. A second start from the same folder is that primary with a renewed
// certificate; one from another folder is another primary. Needs `openssl` on PATH.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import https from "node:https";
import type { AddressInfo } from "node:net";
import path from "node:path";

export interface Primary {
  /** `https://localhost:<port>`: what DREAMFERENCE_VLLM_HOST names. */
  url: string;
  close(): Promise<void>;
}

export async function startPrimary(dir: string, id: string): Promise<Primary> {
  fs.mkdirSync(dir, { recursive: true });
  const at = (name: string) => path.join(dir, name);
  const openssl = (...args: string[]) => execFileSync("openssl", args, { cwd: dir, stdio: "pipe" });
  const key = ["-newkey", "rsa:2048", "-nodes"];
  if (!fs.existsSync(at("ca.key"))) {
    openssl("req", "-x509", ...key, "-keyout", "ca.key", "-out", "ca.pem", "-days", "2", "-subj", `/CN=${id} test authority`, "-addext", "basicConstraints=critical,CA:TRUE");
  }
  // macOS refuses a server certificate without the serverAuth usage.
  fs.writeFileSync(at("names"), "subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n");
  openssl("req", ...key, "-keyout", "node.key", "-out", "node.csr", "-subj", "/CN=localhost");
  openssl("x509", "-req", "-in", "node.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "1", "-extfile", "names", "-out", "node.pem");
  const ca = fs.readFileSync(at("ca.pem"), "utf8");
  const pages: Record<string, unknown> = {
    "/ragon/v1/info": { node_id: id, node_name: "main-box", primary_id: id, accounts: false },
    "/v1/models": { object: "list", data: [{ id: "stub-model", object: "model", owned_by: "ci", max_model_len: 32768 }] },
  };
  const server = https.createServer({ key: fs.readFileSync(at("node.key")), cert: fs.readFileSync(at("node.pem")) }, (req, res) => {
    const page = (req.url ?? "").split("?")[0];
    if (page === "/ragon/v1/ca.pem") res.writeHead(200, { "Content-Type": "application/x-pem-file" }).end(ca);
    else if (page in pages) res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify(pages[page]));
    else res.writeHead(404, { "Content-Type": "application/json" }).end("{}");
  });
  await new Promise<void>((resolve) => server.listen(0, "localhost", resolve));
  return {
    url: `https://localhost:${(server.address() as AddressInfo).port}`,
    close: () => new Promise((resolve) => {
      server.close(() => resolve());
      server.closeAllConnections();
    }),
  };
}
