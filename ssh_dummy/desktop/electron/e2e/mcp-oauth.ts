import http from "node:http";
import type { AddressInfo } from "node:net";

const token = "local-fixture-access";
const code = "local-fixture-grant";
const client = "local-fixture-client";

export async function startMcpOAuth() {
  let origin = "";
  let discovery = 0;
  let browserVisits = 0;
  let authenticatedLists = 0;
  let unauthenticatedRequests = 0;
  let granted = false;

  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url ?? "/", origin);
    const json = (body: unknown, status = 200) =>
      res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));

    if (url.pathname === "/.well-known/oauth-protected-resource/mcp" || url.pathname === "/.well-known/oauth-protected-resource") {
      discovery++;
      return json({ resource: origin + "/mcp", authorization_servers: [origin] });
    }
    if (url.pathname === "/.well-known/oauth-authorization-server") {
      discovery++;
      return json({
        issuer: origin,
        authorization_endpoint: origin + "/authorize",
        token_endpoint: origin + "/token",
        response_types_supported: ["code"],
        code_challenge_methods_supported: ["S256"],
        token_endpoint_auth_methods_supported: ["none"],
      });
    }
    if (url.pathname === "/authorize") {
      const state = url.searchParams.get("state");
      const redirect = new URL(url.searchParams.get("redirect_uri") ?? origin);
      const loopback = redirect.hostname === "localhost" || redirect.hostname.startsWith("127.");
      if (!state || !loopback ||
          redirect.origin === origin || url.searchParams.get("client_id") !== client) {
        return json({}, 400);
      }
      browserVisits++;
      granted = true;
      redirect.searchParams.set("code", code);
      redirect.searchParams.set("state", state);
      return res.writeHead(302, { location: redirect.href }).end();
    }
    if (url.pathname === "/token" && req.method === "POST") {
      let body = "";
      for await (const chunk of req) body += String(chunk);
      if (!granted || new URLSearchParams(body).get("code") !== code) return json({}, 400);
      granted = false;
      return json({ access_token: token, token_type: "Bearer" });
    }
    if (url.pathname !== "/mcp") return json({}, 404);
    if (req.headers.authorization !== `Bearer ${token}`) {
      unauthenticatedRequests++;
      res.setHeader("www-authenticate", `Bearer resource_metadata="${origin}/.well-known/oauth-protected-resource/mcp"`);
      return json({}, 401);
    }
    if (req.method !== "POST") return res.writeHead(405).end();

    let body = "";
    for await (const chunk of req) body += String(chunk);
    const request = JSON.parse(body);
    if (request.id === undefined) return res.writeHead(202).end();
    const result = request.method === "initialize"
      ? { protocolVersion: request.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "fixture", version: "1" } }
      : request.method === "tools/list"
        ? { tools: [{ name: "fixture", description: "Fixture tool", inputSchema: { type: "object" } }] }
        : request.method === "resources/list" ? { resources: [] } : { resourceTemplates: [] };
    if (request.method === "tools/list") authenticatedLists++;
    return json({ jsonrpc: "2.0", id: request.id, result });
  });

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "localhost", resolve);
  });
  origin = `http://localhost:${(server.address() as AddressInfo).port}`;
  return {
    config: `[mcp_servers.fixture]\nurl = "${origin}/mcp"\n[mcp_servers.fixture.oauth]\nclient_id = "${client}"\n`,
    browserVisits: () => browserVisits,
    discovery: () => discovery,
    authenticatedLists: () => authenticatedLists,
    unauthenticatedRequests: () => unauthenticatedRequests,
    close: () => new Promise<void>((resolve) => {
      server.close(() => resolve());
      server.closeAllConnections();
    }),
  };
}
