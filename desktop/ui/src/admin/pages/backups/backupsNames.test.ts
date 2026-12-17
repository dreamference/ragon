// @vitest-environment happy-dom
// Every list on the Backups page has an accessible name.
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { presentedActions } from "../../production";
import { mockPrimary, previewActions, type AdminTransport, type Result, type Session } from "../../transport";
import { BackupsPage } from "./BackupsPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

function transport(): AdminTransport {
  const base = mockPrimary();
  const status = { ok: true, summary: "", fields: {
    destination: "this-node", fingerprint: "abcd1234abcd1234", timezone: "UTC", next: "", schedule: { every: "day", at: "02:30" },
    last: null, backups: [],
  } } as Result;
  return {
    ...base,
    catalogue: node => [...base.catalogue(node), ...presentedActions(), ...previewActions()],
    fetchPicks: () => Promise.resolve(["this-node"]),
    run: (request, token) => request.action === "backup.status" ? Promise.resolve(status) : base.run(request, token),
  };
}

describe("backups form names", () => {
  it("names every list", async () => {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const fleet = transport();
    await act(async () => { root.render(h(BackupsPage, { node: fleet.nodes[0], session, transport: fleet })); });
    const lists = [...host.querySelectorAll("select")];
    expect(lists.map(list => list.name)).toContain("every");
    const unnamed = lists.filter(list => !list.getAttribute("aria-label")
      && ![...list.labels].some(label => [...label.childNodes].some(node => node.nodeType === 3 && node.textContent?.trim())));
    expect(unnamed.map(list => list.name)).toEqual([]);
    act(() => root.unmount());
    host.remove();
  });
});
