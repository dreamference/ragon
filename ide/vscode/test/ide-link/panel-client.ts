// Webview client loaded after media/preload.js inside the real VS Code WebviewPanel during the
// ide-link extension-host suite (tracker #152 / b-ide-02). It exercises the shared UI bridge,
// JSON-RPC client and Work reducer over window.electronBridge and renders live DOM elements into
// #root under the extension's strict Content-Security-Policy (no inline scripts, no connect-src).

import * as bridge from "../../../../desktop/ui/src/bridge";
import { RpcClient, type ParamsOf } from "../../../../desktop/ui/src/rpc";
import { SERVER_EXITED, initialState, reduce, type Action, type WorkState } from "../../../../desktop/ui/src/store";

interface Snapshot {
  host: string;
  serverStatus: string;
  serverExits: number;
  threadId: string | null;
  turnStatus: string;
  airgapLevel: string;
  airgapSource: string;
  agentMessages: string[];
  rootText: string;
}

let state: WorkState = initialState;
let airgap: bridge.Airgapped = { level: "off", source: "default" };
let activeThreadId: string | null = null;
let servedModel: string | null = null;
let serverExits = 0;

const client = new RpcClient(bridge.bridgeTransport);

function render(): void {
  const root = document.getElementById("root");
  if (!root) return;
  root.replaceChildren();

  const header = document.createElement("div");
  header.dataset.role = "panel-header";

  const hostBadge = document.createElement("span");
  hostBadge.dataset.role = "host-kind";
  hostBadge.textContent = bridge.host();

  const serverBadge = document.createElement("span");
  serverBadge.dataset.role = "server-status";
  serverBadge.textContent = state.server;

  const airgapBadge = document.createElement("span");
  airgapBadge.dataset.role = "airgap-status";
  airgapBadge.dataset.level = airgap.level;
  airgapBadge.textContent = `airgapped:${airgap.level} (${airgap.source})`;

  header.append(hostBadge, " ", serverBadge, " ", airgapBadge);
  root.appendChild(header);

  const entry = activeThreadId ? state.threads[activeThreadId] : undefined;
  const turnsBox = document.createElement("div");
  turnsBox.dataset.role = "thread-turns";
  const latestTurn = entry && entry.turns.length > 0 ? entry.turns[entry.turns.length - 1] : null;
  const turnBadge = document.createElement("div");
  turnBadge.dataset.role = "turn-status";
  turnBadge.textContent = latestTurn ? latestTurn.status : "none";
  turnsBox.appendChild(turnBadge);

  if (entry) {
    for (const turn of entry.turns) {
      for (const item of turn.items) {
        if (item.type === "agentMessage") {
          const msg = document.createElement("article");
          msg.dataset.role = "agent-message";
          msg.textContent = item.text;
          turnsBox.appendChild(msg);
        }
      }
    }
  }
  root.appendChild(turnsBox);
}

function dispatch(action: Action): void {
  state = reduce(state, action);
  render();
}

client.onNotification = (notification) => {
  dispatch({ type: "notification", notification });
};

client.onServerRequest = (request) => {
  dispatch({ type: "serverRequest", request });
};

function snapshot(): Snapshot {
  const root = document.getElementById("root");
  const serverStatus = document.querySelector('[data-role="server-status"]')?.textContent ?? "";
  const turnStatus = document.querySelector('[data-role="turn-status"]')?.textContent ?? "";
  const airgapEl = document.querySelector('[data-role="airgap-status"]') as HTMLElement | null;
  const agentMessages = Array.from(document.querySelectorAll('[data-role="agent-message"]')).map(
    (el) => el.textContent ?? "",
  );
  return {
    host: bridge.host(),
    serverStatus,
    serverExits,
    threadId: activeThreadId,
    turnStatus,
    airgapLevel: airgapEl?.dataset.level ?? airgap.level,
    airgapSource: airgap.source,
    agentMessages,
    rootText: root?.textContent ?? "",
  };
}

function assertConnected(): void {
  if (serverExits > 0 || state.server !== "ready") {
    throw new Error(`ragon app-server disconnected (status=${state.server}, exits=${serverExits})`);
  }
}

async function waitForTurnAnswer(expectedText: string, timeoutMs = 25_000): Promise<Snapshot> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    assertConnected();
    const snap = snapshot();
    if (snap.turnStatus === "completed" && snap.agentMessages.some((msg) => msg.includes(expectedText))) {
      return snap;
    }
    await new Promise((resolve) => setTimeout(resolve, 40));
  }
  assertConnected();
  throw new Error(`timed out waiting for rendered answer ${JSON.stringify(expectedText)}: ${JSON.stringify(snapshot())}`);
}

let bridgeReady: Promise<() => void> | null = null;

function ensureListening(): Promise<() => void> {
  if (!bridgeReady) {
    bridgeReady = bridge.listenBridge({
      message: (payload) => client.receive(payload),
      stderr: () => undefined,
      protocolError: (line) => dispatch({ type: "notice", message: line }),
      exit: () => {
        serverExits += 1;
        client.fail(SERVER_EXITED);
        dispatch({ type: "server", status: "exited", error: SERVER_EXITED });
      },
    });
  }
  return bridgeReady;
}

async function handleCommand(cmd: Record<string, unknown>): Promise<unknown> {
  await ensureListening();
  switch (cmd.action) {
    case "connect": {
      dispatch({ type: "server", status: "starting" });
      const started = await bridge.startServer();
      servedModel = started.served_model;
      await client.request("initialize", {
        clientInfo: { name: "ragon_vscode", title: "Ragon for VS Code", version: "0.9.10" },
        capabilities: { experimentalApi: true, requestAttestation: false },
      });
      await client.initialized();
      dispatch({ type: "server", status: "ready" });
      const target = await bridge.workTarget();
      airgap = await bridge.airgapped(null);
      render();
      return { started, target, snapshot: snapshot() };
    }
    case "sendTurn": {
      assertConnected();
      const cwd = typeof cmd.cwd === "string" ? cmd.cwd : null;
      const prompt = typeof cmd.prompt === "string" ? cmd.prompt : "Say pong.";
      const expected = typeof cmd.expected === "string" ? cmd.expected : "pong";
      if (!activeThreadId) {
        const opened = await client.request("thread/start", {
          cwd,
          model: servedModel,
        } as ParamsOf<"thread/start">);
        activeThreadId = opened.thread.id;
        dispatch({ type: "opened", thread: opened.thread });
      }
      await client.request("turn/start", {
        threadId: activeThreadId,
        input: [{ type: "text", text: prompt, text_elements: [] }],
      });
      const snap = await waitForTurnAnswer(expected);
      return { threadId: activeThreadId, snapshot: snap };
    }
    case "setAirgapped": {
      assertConnected();
      const level = cmd.level === "on" ? "on" : "off";
      const output = await bridge.airgappedDefault(level);
      airgap = await bridge.airgapped(activeThreadId);
      render();
      return { output, airgap, snapshot: snapshot() };
    }
    case "readAirgapped": {
      airgap = await bridge.airgapped(activeThreadId);
      render();
      return { airgap, snapshot: snapshot() };
    }
    case "tryShellCommand": {
      if (!activeThreadId) throw new Error("no active thread");
      await bridge.bridgeTransport.send({
        id: 9001,
        method: "thread/shellCommand",
        params: { threadId: activeThreadId, command: "echo hi" },
      });
      return { accepted: true };
    }
    case "snapshot":
      return { snapshot: snapshot() };
    default:
      throw new Error(`unknown panel command ${String(cmd.action)}`);
  }
}

window.addEventListener("message", (event: MessageEvent) => {
  const data = event.data as Record<string, unknown> | null;
  if (!data || typeof data !== "object" || typeof data.ideLinkCommand !== "number") return;
  const commandId = data.ideLinkCommand;
  handleCommand(data)
    .then((result) => {
      // Deliver the report to suite.cjs's panel.webview.onDidReceiveMessage listener through preload's
      // postMessage transport; extension.ts replies with an ignored unknown-type error that we catch.
      return window.electronBridge
        ?.sendMessageFromView({
          type: "ideLink/report",
          commandId,
          ok: true,
          result,
        })
        .catch(() => undefined);
    })
    .catch((error: unknown) => {
      const message = error instanceof Error ? error.message : String(error);
      return window.electronBridge
        ?.sendMessageFromView({
          type: "ideLink/report",
          commandId,
          ok: false,
          error: message,
          snapshot: snapshot(),
        })
        .catch(() => undefined);
    });
});

render();
void ensureListening().then(() =>
  window.electronBridge
    ?.sendMessageFromView({ type: "ideLink/ready", host: bridge.host(), snapshot: snapshot() })
    .catch(() => undefined),
);
