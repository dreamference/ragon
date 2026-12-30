// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it } from "vitest";

import { ExtensionsView } from "./ExtensionsView";
import { RpcClient } from "./rpc";
import type { Listen } from "./turns";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it.fails("bug #5847: requests_mcp_status_for_the_active_thread", async () => {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const requests: { id: number; params: { threadId?: string } }[] = [];
  const client = new RpcClient({
    async send(message) {
      const request = message as { id: number; method: string; params: { threadId?: string } };
      if (request.method === "mcpServerStatus/list") requests.push(request);
      else client.receive({ id: request.id, result: {} });
    },
  });
  const noop = () => {};
  const listen: Listen = () => noop;
  const show = (thread: string | null) => act(async () => {
    root.render(<ExtensionsView client={client} listen={listen} cwd={null} tab="mcp" thread={thread}
      setTab={noop} onClose={noop} notice={noop} />);
  });
  const answer = (id: number, status: string | null) => act(async () => {
    client.receive({ id, result: { data: [{
      name: "fixture", runtimeStatus: status, tools: {}, toolsError: null, authStatus: "unsupported", httpOrigin: null,
    }] } });
  });

  try {
    await show(null);
    expect(requests.map(({ params }) => params)).toEqual([{}]);
    await answer(requests[0].id, null);
    expect(host.textContent).toContain("fixture");
    await show("one");
    await show("two");
    expect(requests.map(({ params }) => params)).toEqual([{}, { threadId: "one" }, { threadId: "two" }]);
    await answer(requests[2].id, "connected");
    expect(host.querySelector(".planned-note")?.textContent).toContain("running");
    await answer(requests[1].id, "failed");
    expect(host.querySelector(".planned-note")?.textContent).toContain("running");
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
