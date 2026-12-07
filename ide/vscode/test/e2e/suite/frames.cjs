// The protocol frames the audited session sends from the headless panel, exactly as the panel UI
// sends them (desktop/ui App.tsx: initialize, then `initialized`, then a thread and a turn).
exports.initialize = (id) => ({
  jsonrpc: "2.0",
  id,
  method: "initialize",
  params: { clientInfo: { name: "ragon_desktop", title: "Ragon", version: "0.1.0" }, capabilities: { experimentalApi: true, requestAttestation: false } },
});
exports.initialized = () => ({ method: "initialized" });
exports.threadStart = (id, cwd) => ({ jsonrpc: "2.0", id, method: "thread/start", params: { cwd } });
exports.turnStart = (id, threadId, text) => ({
  jsonrpc: "2.0",
  id,
  method: "turn/start",
  params: { threadId, input: [{ type: "text", text, text_elements: [] }] },
});
