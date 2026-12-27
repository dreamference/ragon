// DevTools runs only on the disposable editor profile. Evaluate DOM actions in its
// actual webview frame without changing the product page, resources, CSP or bridge.
const fs = require("node:fs/promises");
const path = require("node:path");

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const activePort = path.join(process.env.RAGON_IDE_LINK_PROFILE, "DevToolsActivePort");
const pending = new Map();
const contexts = new Map();
// What the editor's pages logged as an error, and what they threw: a refusal of the page's policy is one.
const troubles = [];
let next = 1;
let socket;
let panel;

async function connect() {
  const end = Date.now() + 12000;
  while (Date.now() < end) {
    try {
      const [port, endpoint] = (await fs.readFile(activePort, "utf8")).split("\n");
      if (!/^\d+$/.test(port) || !/^\/devtools\/browser\/[\w-]+$/.test(endpoint)) {
        throw new Error("invalid editor DevTools endpoint");
      }
      socket = new WebSocket(`ws://127.0.0.1:${port}${endpoint}`);
      await new Promise((resolve, reject) => {
        socket.addEventListener("open", resolve, { once: true });
        socket.addEventListener("error", reject, { once: true });
      });
      return;
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
      await pause(80);
    }
  }
  throw new Error("the disposable editor did not open a DevTools endpoint");
}

function cdp(method, params = {}, sessionId) {
  const id = next++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    socket.send(JSON.stringify({ id, method, params, sessionId }));
  });
}

function autoAttach(sessionId) {
  return cdp("Target.setAutoAttach", {
    autoAttach: true, waitForDebuggerOnStart: false, flatten: true,
    filter: [{ type: "page" }, { type: "iframe" }, { type: "webview" }],
  }, sessionId);
}

function consume({ data }) {
  const { id, result, error, method, params, sessionId } = JSON.parse(data);
  if (id) {
    const waiter = pending.get(id);
    pending.delete(id);
    if (error) waiter?.reject(new Error(error.message));
    else waiter?.resolve(result);
    return;
  }
  if (method === "Target.attachedToTarget") {
    const child = params.sessionId;
    void Promise.all([cdp("Runtime.enable", {}, child), cdp("Log.enable", {}, child).catch(() => {}), autoAttach(child)]).catch(() => {
      // An editor startup frame may disappear before it can be inspected.
    });
  } else if (method === "Runtime.executionContextCreated" && params.context.auxData?.isDefault) {
    contexts.set(params.context.uniqueId, { sessionId, uniqueContextId: params.context.uniqueId });
  } else if (method === "Log.entryAdded" && params.entry.level === "error") {
    troubles.push(params.entry.text.slice(0, 400));
  } else if (method === "Runtime.exceptionThrown") {
    troubles.push((params.exceptionDetails.exception?.description ?? params.exceptionDetails.text).slice(0, 400));
  } else if (method === "Runtime.executionContextDestroyed") {
    contexts.delete(params.executionContextUniqueId);
  } else if (method === "Runtime.executionContextsCleared" || method === "Target.detachedFromTarget") {
    for (const [key, frame] of contexts) {
      if (frame.sessionId === (params?.sessionId ?? sessionId)) contexts.delete(key);
    }
  }
}

async function evaluate(expression, frame) {
  const value = await cdp("Runtime.evaluate", {
    expression, uniqueContextId: frame.uniqueContextId, returnByValue: true, awaitPromise: true,
  }, frame.sessionId);
  if (value.exceptionDetails) throw new Error(value.exceptionDetails.exception?.description ?? value.exceptionDetails.text);
  return value.result.value;
}

async function findFrame(mark, name) {
  const end = Date.now() + 15000;
  while (Date.now() < end) {
    for (const frame of contexts.values()) {
      if (await evaluate(mark, frame).catch(() => false)) return frame;
    }
    await pause(80);
  }
  throw new Error(`${name} did not load`);
}

const findPanel = () => findFrame(`window.ragonWindowType === "ide" && Boolean(document.getElementById("root"))`, "the Ragon production webview");
/** The editor's own window: its title bars, tabs and lists. */
const findWorkbench = () => findFrame(`Boolean(document.querySelector(".monaco-workbench .editor-group-container"))`, "the editor's window");

const ready = (async () => {
  await connect();
  socket.addEventListener("message", consume);
  await autoAttach();
  panel = await findPanel();
})();

process.on("message", async ({ id, expression, workbench }) => {
  try {
    await ready;
    if (expression === "troubles") return process.send({ id, value: troubles });
    const value = await evaluate(expression, workbench ? await findWorkbench() : panel);
    process.send({ id, value });
  } catch (error) {
    process.send({ id, error: String(error) });
  }
});
process.on("disconnect", () => { socket?.close(); });
void ready.catch(() => {});
