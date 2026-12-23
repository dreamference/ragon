// @vitest-environment happy-dom
import { readFileSync } from "node:fs";
import path from "node:path";
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { connectAdmin, webAuthority } from "../../../production";
import { AuthorityCard } from "./AuthorityCard";
import { certificateOnly, fingerprint, trustLines, type Authority } from "./authority";
import { authorityText as text } from "./text";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// Any bytes do: the fingerprint is over what the PEM holds.
const pem = "-----BEGIN CERTIFICATE-----\nYWJj\n-----END CERTIFICATE-----\n";
const print = "BA:78:16:BF:8F:01:CF:EA:41:41:40:DE:5D:AE:22:23:B0:03:61:A3:96:17:7A:9C:B4:10:FF:61:F2:00:15:AD";
const origin = "https://primary.local:8443";

const roots: (() => void)[] = [];
afterEach(() => { roots.splice(0).forEach(done => done()); vi.unstubAllGlobals(); });

async function mount(load: () => Promise<Authority>) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const save = vi.fn();
  await act(async () => { root.render(h(AuthorityCard, { load, save })); });
  await act(async () => { await new Promise(done => setTimeout(done, 20)); });
  roots.push(() => { act(() => root.unmount()); host.remove(); });
  return { host, save };
}
const button = (host: HTMLElement, name: string) =>
  [...host.querySelectorAll("button")].find(item => (item.getAttribute("aria-label") ?? item.textContent) === name);

it("downloads the certificate and shows its fingerprint and one line per tool", async () => {
  const copy = vi.fn(async () => {});
  vi.stubGlobal("navigator", { clipboard: { writeText: copy } });
  const { host, save } = await mount(async () => ({ pem, origin }));
  expect(await fingerprint(pem)).toBe(print);
  expect(host.textContent).toContain(print);
  expect(host.textContent).toContain("https://primary.local:8000/v1");
  act(() => { button(host, text.download)!.click(); });
  expect(save).toHaveBeenCalledWith("ragon-ca.pem", pem);
  const lines = trustLines(origin);
  expect(lines.map(item => item.id)).toEqual(["curl", "requests", "openai", "node", "git", "linux", "macos", "windows"]);
  for (const { line } of lines) expect(host.textContent).toContain(line);
  await act(async () => { button(host, text.copyLine("git"))!.click(); });
  expect(copy).toHaveBeenCalledWith('git config --global http.https://primary.local:8443/.sslCAInfo "$PWD/ragon-ca.pem"');
  expect(host.textContent).toContain(text.copied("git"));
});

it("says there is no certificate yet, with no button", async () => {
  const { host } = await mount(async () => ({ pem: null, origin }));
  expect(host.textContent).toContain(text.none);
  expect(host.querySelector("button")).toBeNull();
});

it("says when the certificate cannot be read and reads it again on request", async () => {
  const load = vi.fn<() => Promise<Authority>>().mockRejectedValueOnce(new Error("away")).mockResolvedValue({ pem, origin });
  const { host } = await mount(load);
  expect(host.textContent).toContain(text.failed);
  expect(button(host, text.download)).toBeUndefined();
  await act(async () => { button(host, text.retry)!.click(); await new Promise(done => setTimeout(done, 20)); });
  expect(button(host, text.download)).toBeDefined();
});

it("offers one certificate and never a key or a page", () => {
  expect(certificateOnly(pem)).toBe(pem);
  for (const bad of ["<!doctype html>", `${pem}-----BEGIN PRIVATE KEY-----\nYWJj\n-----END PRIVATE KEY-----\n`, pem + pem]) {
    expect(() => certificateOnly(bad)).toThrow();
  }
});

it("reads the file the web page's own server serves", async () => {
  vi.stubGlobal("location", { origin });
  const fetched = vi.fn<(url: string) => Promise<Response>>()
    .mockResolvedValueOnce(new Response(pem))
    .mockResolvedValueOnce(new Response("This server has no node certificate.\n", { status: 404 }))
    .mockResolvedValueOnce(new Response("", { status: 500 }));
  vi.stubGlobal("fetch", fetched);
  expect(await webAuthority()).toEqual({ pem, origin });
  expect(await webAuthority()).toEqual({ pem: null, origin });
  await expect(webAuthority()).rejects.toThrow();
  expect(fetched.mock.calls[0]![0]).toBe("/ragon/v1/ca.pem");
});

it("asks for it through the app's bridge", async () => {
  const transport = await connectAdmin(async message => {
    switch (message.type) {
      case "admin/nodes": return { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "one" }] } };
      case "admin/catalogue": return { status: 200, body: { actions: {} } };
      case "admin/public/authority": return { status: 200, body: { ok: true, pem, origin } };
      default: throw new Error("Unexpected request");
    }
  }, true);
  expect(await transport.authority!()).toEqual({ pem, origin });
});

it("says in the account documentation exactly what the page says", () => {
  const doc = readFileSync(path.resolve(__dirname, "../../../../../../../docs/nodes/accounts.md"), "utf8");
  for (const { line } of trustLines("https://node.local:8443")) expect(doc).toContain(line.replace(/node\.local/g, "<node>.local"));
});
