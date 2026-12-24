// Skills and tools (DESKTOP_PARITY §2.11): where a skill comes from, and the config.toml value of a
// new MCP server.
import { describe, expect, it } from "vitest";

import { MCP_NAME, hookEnabledEdit, hookNeedsReview, hookTrustEdit, hookTrustLabel, skillSource, uniqueHooks } from "./ExtensionsView";
import { serverForm, serverValue, signInLabel } from "./mcpservers";

describe("skills and tools", () => {
  it("say where a skill comes from, another agent's linked in included", () => {
    expect(skillSource({ scope: "user", path: "/home/u/.ragon/skills/from-otheragent/pdf/SKILL.md" } as never)).toBe("from otheragent");
    expect(skillSource({ scope: "repo", path: "/w/app/.ragon/skills/release/SKILL.md" } as never)).toBe("this project's");
    expect(skillSource({ scope: "system", path: "/x" } as never)).toBe("built in");
  });

  it("write a new MCP server as a command with arguments or a URL, under a plain name", () => {
    expect(serverValue(serverForm({ target: " npx ", args: "-y  @acme/mcp  --stdio " }))).toEqual({ command: "npx", args: ["-y", "@acme/mcp", "--stdio"] });
    expect(serverValue(serverForm({ kind: "url", target: " http://127.0.0.1:8765/mcp " }))).toEqual({ url: "http://127.0.0.1:8765/mcp" });
    expect(MCP_NAME.test("ragon-code")).toBe(true);
    expect(MCP_NAME.test("bad name")).toBe(false);
    expect(MCP_NAME.test("a.b")).toBe(false);
  });

  it("call a signed-in MCP server connected only while it runs and lists its tools", () => {
    const server = { runtimeStatus: null, toolsError: null, tools: { search: {} } };
    // No chat open: nothing reports the start, and only a server that answered has tools.
    expect(signInLabel(server, true)).toBe("Connected");
    expect(signInLabel({ ...server, tools: {} }, true)).toBe("Signed in");
    expect(signInLabel({ ...server, runtimeStatus: "authenticationRequired" }, true)).toBe("Signed in");
    expect(signInLabel(server, true, { status: "ready", error: null })).toBe("Connected");
    expect(signInLabel(server, true, { status: "failed", error: "token expired" })).toBe("Signed in");
    expect(signInLabel(server, true, { status: "starting", error: null })).toBe("Signed in");
    expect(signInLabel({ ...server, toolsError: "401" }, true, { status: "ready", error: null })).toBe("Signed in");
    expect(signInLabel(server, false, { status: "ready", error: null })).toBe("Signed in");
  });

  it("trust a hook as the TUI does, and say which ones Codex skips until then (item 15)", () => {
    expect(hookNeedsReview({ trustStatus: "untrusted" })).toBe(true);
    expect(hookNeedsReview({ trustStatus: "modified" })).toBe(true);
    expect(hookNeedsReview({ trustStatus: "trusted" })).toBe(false);
    expect(hookNeedsReview({ trustStatus: "managed" })).toBe(false);
    expect(hookTrustLabel({ trustStatus: "modified" })).toBe("changed since it was trusted: skipped");
    expect(hookTrustEdit([{ key: "a:stop:0:0", currentHash: "h1" }, { key: "b:stop:0:0", currentHash: "h2" }])).toEqual({
      edits: [{ keyPath: "hooks.state", value: { "a:stop:0:0": { trusted_hash: "h1" }, "b:stop:0:0": { trusted_hash: "h2" } }, mergeStrategy: "upsert" }],
      filePath: null, expectedVersion: null, reloadUserConfig: true,
    });
    expect(hookEnabledEdit("a:stop:0:0", false).edits).toEqual([{ keyPath: "hooks.state", value: { "a:stop:0:0": { enabled: false } }, mergeStrategy: "upsert" }]);
    // A user's hook is listed once, however many folders were asked about.
    const hook = { key: "u", trustStatus: "trusted" } as never;
    expect(uniqueHooks([{ cwd: "/a", hooks: [hook], warnings: [], errors: [] }, { cwd: "/b", hooks: [hook], warnings: [], errors: [] }])).toHaveLength(1);
  });
});
