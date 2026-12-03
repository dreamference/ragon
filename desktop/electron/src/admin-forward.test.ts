// The Admin forwarder (row A24): a message the catalogue does not list never reaches the transport; one it
// lists goes to the route with the token and the pin; the pin is compared before a byte is written.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import type { AddressInfo } from "node:net";
import { describe, expect, it } from "vitest";

import { AdminRefusal } from "../../shared/policy";
import { adminConnectionFrom } from "./admin-connection";
import { AdminForwarder, normalizePin, pinnedHttps, type AdminRequest, type AdminTarget } from "./admin-forward";

const TARGET: AdminTarget = { url: "https://primary.example:3100", pin: "ab".repeat(32), token: "TOKEN.SECRET.PART" };
const NODE = "223e4567-e89b-42d3-a456-426614174111";
const NONCE = "123e4567-e89b-42d3-a456-426614174000";

function recorder(status = 200, body = "{}") {
  const seen: AdminRequest[] = [];
  const transport = async (request: AdminRequest) => {
    seen.push(request);
    return { status, body };
  };
  return { seen, forwarder: new AdminForwarder(async () => TARGET, transport) };
}

describe("the forwarder checks in the main process", () => {
  it("refuses an unlisted message type before anything is sent", async () => {
    const { seen, forwarder } = recorder();
    for (const message of [{ type: "admin/shell", cmd: "id" }, { type: "thread/start" }, { type: "admin/" }, "admin/run", null, {}]) {
      await expect(forwarder.forward(message)).rejects.toBeInstanceOf(AdminRefusal);
    }
    expect(seen).toEqual([]);
  });

  it("refuses an unlisted action and an input the action does not take", async () => {
    const { seen, forwarder } = recorder();
    const base = { type: "admin/run", node: NODE, nonce: NONCE };
    await expect(forwarder.forward({ ...base, action: "root.shell", inputs: {} })).rejects.toBeInstanceOf(AdminRefusal);
    await expect(forwarder.forward({ ...base, action: "node.power-config.show", inputs: { extra: "x" } })).rejects.toBeInstanceOf(AdminRefusal);
    await expect(forwarder.forward({ ...base, action: "node.power-config.show", inputs: {}, extra: 1 })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toEqual([]);
  });

  it("forwards a read as a GET with the token, the origin and no body", async () => {
    const { seen, forwarder } = recorder(200, '{"nodes":[]}');
    const answer = await forwarder.forward({ type: "admin/nodes" });
    expect(answer).toEqual({ status: 200, body: { nodes: [] } });
    expect(seen).toHaveLength(1);
    expect(seen[0].method).toBe("GET");
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/nodes");
    expect(seen[0].pin).toBe(TARGET.pin);
    expect(seen[0].headers.Authorization).toBe(`Bearer ${TARGET.token}`);
    expect(seen[0].headers.Origin).toBe("app://-");
    expect(seen[0].body).toBeNull();
  });

  it("forwards a run as a JSON POST without the message type, and gives the page a 428 as an answer", async () => {
    const { seen, forwarder } = recorder(428, '{"stepUp":"required","risk":"danger"}');
    const message = { type: "admin/run", node: NODE, action: "node.power-config.show", inputs: {}, nonce: NONCE };
    const answer = await forwarder.forward(message);
    expect(answer.status).toBe(428);
    expect(seen[0].method).toBe("POST");
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/run");
    expect(seen[0].headers["Content-Type"]).toBe("application/json");
    expect(JSON.parse(seen[0].body ?? "")).toEqual({ node: NODE, action: "node.power-config.show", inputs: {}, nonce: NONCE });
  });

  it("sends a GET message's fields in the query", async () => {
    const { seen, forwarder } = recorder();
    await forwarder.forward({ type: "admin/audit", days: 7 });
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/audit?days=7");
  });

  it("is not connected without a target, and never sends plain HTTP", async () => {
    const none = new AdminForwarder(async () => null, async () => ({ status: 200, body: "{}" }));
    await expect(none.forward({ type: "admin/nodes" })).rejects.toThrow(/not connected/);
    const plain = new AdminForwarder(async () => ({ ...TARGET, url: "http://primary.example:3100" }), async () => ({ status: 200, body: "{}" }));
    await expect(plain.forward({ type: "admin/nodes" })).rejects.toThrow(/HTTPS/);
  });

  it("never puts the token in an error", async () => {
    const forwarder = new AdminForwarder(async () => TARGET, async () => { throw new Error("connect failed"); });
    const error = await forwarder.forward({ type: "admin/nodes" }).catch((caught: Error) => caught);
    expect(String((error as Error).message)).not.toContain(TARGET.token);
  });
});

describe("the pin", () => {
  it("is a SHA-256 in any common spelling", () => {
    expect(normalizePin(`sha256:${"AB:".repeat(31)}AB`)).toBe("ab".repeat(32));
    expect(normalizePin("abc")).toBeNull();
  });

  it("is read from the connection file, which is the only place the target comes from", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "admin-conn-"));
    try {
      expect(await adminConnectionFrom(home)()).toBeNull();
      fs.writeFileSync(path.join(home, "admin-connection.json"), JSON.stringify(TARGET));
      expect(await adminConnectionFrom(home)()).toEqual(TARGET);
      fs.writeFileSync(path.join(home, "admin-connection.json"), JSON.stringify({ url: TARGET.url }));
      expect(await adminConnectionFrom(home)()).toBeNull();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("the pinned transport (a loopback server with its own certificate)", () => {
  let openssl = true;
  try {
    execFileSync("openssl", ["version"], { stdio: "ignore" });
  } catch {
    openssl = false;
  }
  it.skipIf(!openssl)("sends under the right pin and refuses a wrong one before writing", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "admin-tls-"));
    try {
      execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", path.join(dir, "k.pem"), "-out", path.join(dir, "c.pem"), "-days", "1", "-subj", "/CN=localhost"], { stdio: "ignore" });
      const cert = fs.readFileSync(path.join(dir, "c.pem"), "utf8");
      const der = Buffer.from(cert.replace(/-----[^-]+-----|\s/g, ""), "base64");
      const pin = createHash("sha256").update(der).digest("hex");
      const requests: string[] = [];
      const server = https.createServer({ key: fs.readFileSync(path.join(dir, "k.pem")), cert }, (request, response) => {
        requests.push(`${request.method} ${request.url} ${request.headers.authorization}`);
        response.setHeader("content-type", "application/json");
        response.end('{"ok":true}');
      });
      await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
      const url = `https://127.0.0.1:${(server.address() as AddressInfo).port}/api/admin/nodes`;
      try {
        const headers = { Authorization: "Bearer t", Origin: "app://-" };
        const good = await pinnedHttps({ method: "GET", url, pin, headers, body: null });
        expect(good).toEqual({ status: 200, body: '{"ok":true}' });
        expect(requests).toEqual(["GET /api/admin/nodes Bearer t"]);
        await expect(pinnedHttps({ method: "GET", url, pin: "cd".repeat(32), headers, body: null })).rejects.toThrow(/pin/);
        expect(requests).toHaveLength(1);
      } finally {
        server.close();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
