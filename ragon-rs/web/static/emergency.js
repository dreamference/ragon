// The emergency page of a secondary (ADMIN_UI RQ-25.1-25.3, row A31): status, restart the model
// server, make this node the primary. It talks only to this node's /api/emergency routes, which
// answer only at the node itself. The code and the passphrase are sent once and never kept.
"use strict";
const text = {
  unknown: "Unknown",
  none: "None pinned",
  yes: "Yes: use Admin on the primary",
  no: "No",
  running: port => `Running on port ${port}`,
  stopped: "Not running",
  working: "Working…",
  unreadable: "The status could not be read. Check again.",
  silent: "This node did not answer. Check again.",
  thisNode: "This node",
};
// After a promote this node is the primary: the page's routes no longer answer (they serve only
// a secondary), so the result stays on screen and the forms stay disabled.
let promoted = false;
const byId = id => document.getElementById(id);
const say = message => { byId("emergency-result").textContent = message; };

function greyed(verb, action) {
  const form = byId(`emergency-${verb}`);
  const note = byId(`emergency-${verb}-greyed`);
  for (const element of form.elements) element.disabled = !action.available;
  note.hidden = action.available;
  note.textContent = action.available ? "" : action.reason;
  if (!action.available && action.command) {
    const command = document.createElement("code");
    command.textContent = action.command;
    note.append(" ", command);
  }
}

async function load() {
  if (promoted) return;
  let status;
  try {
    const reply = await fetch("/api/emergency", { cache: "no-store" });
    if (!reply.ok) throw new Error(String(reply.status));
    status = await reply.json();
  } catch {
    say(text.unreadable);
    return;
  }
  const primary = status.primary || {};
  byId("emergency-node").textContent = status.node || text.unknown;
  byId("emergency-primary").textContent = primary.id
    ? `${primary.id}${primary.address ? ` (${primary.address})` : ""}` : text.none;
  byId("emergency-reach").textContent = primary.reachable ? text.yes : text.no;
  const server = status.modelServer || {};
  byId("emergency-server").textContent = server.running ? text.running(server.port) : text.stopped;
  for (const verb of ["restart", "promote"]) greyed(verb, (status.actions || {})[verb] || { available: false, reason: text.unknown });
}

async function send(verb, body) {
  say(text.working);
  try {
    const reply = await fetch(`/api/emergency/${verb}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
      cache: "no-store",
    });
    const answer = await reply.json();
    say(answer.ok ? answer.summary : answer.error);
    if (verb === "promote" && answer.ok) {
      promoted = true;
      byId("emergency-primary").textContent = text.thisNode;
      byId("emergency-reach").textContent = text.no;
      for (const form of ["restart", "promote"]) {
        for (const element of byId(`emergency-${form}`).elements) element.disabled = true;
      }
      byId("emergency-refresh").disabled = true;
    }
  } catch {
    say(text.silent);
  }
  await load();
}

byId("emergency-restart").addEventListener("submit", event => {
  event.preventDefault();
  const form = event.currentTarget;
  const body = { code: form.elements.code.value };
  form.reset();
  void send("restart", body);
});
byId("emergency-promote").addEventListener("submit", event => {
  event.preventDefault();
  const form = event.currentTarget;
  const body = { code: form.elements.code.value, passphrase: form.elements.passphrase.value };
  form.reset();
  void send("promote", body);
});
byId("emergency-refresh").addEventListener("click", () => { void load(); });
void load();
