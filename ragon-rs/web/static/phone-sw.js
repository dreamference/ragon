"use strict";
// The phone page's service worker: it shows what this node pushed to a page that is suspended or
// closed, and handles a tap. It caches nothing. A push holds ids and the kind of event only.
const ID = /^[A-Za-z0-9._:-]{1,200}$/;
const id = (value) => typeof value === "string" && ID.test(value);

// Whether a visible phone page says it heard this very turn end. No answer in time, or a page that
// cannot be asked, is a no.
function handled(page, m) {
  return new Promise((resolve) => {
    const { port1, port2 } = new MessageChannel();
    const end = (yes) => { clearTimeout(timer); port1.close(); resolve(yes); };
    const timer = setTimeout(() => end(false), 2000);
    port1.onmessage = (e) => end(e.data === true);
    try { page.postMessage({ type: "ragon-handled", host: m.host, thread: m.thread, turn: m.turn }, [port2]); } catch (_) { end(false); }
  });
}

self.addEventListener("push", (event) => {
  let m; try { m = event.data.json(); } catch (_) { return; }
  if (m?.v !== 1 || !id(m.thread) || (m.host !== null && !id(m.host)) || !["turn", "approval"].includes(m.kind)) return;
  event.waitUntil((async () => {
    // The node may have refused this browser since it sent the push. A node that cannot be reached
    // from here is no refusal: the phone may be off the LAN, and the text names nothing.
    try {
      const r = await fetch("/api/phone/push" + (m.host ? "?host=" + encodeURIComponent(m.host) : ""), { cache: "no-store" });
      if ([401, 403, 404].includes(r.status) || (r.ok && (await r.json())?.allowed !== true)) return;
    } catch (_) { /* not reachable now */ }
    // A visible phone page may be disconnected or listening to another host: only its answer counts.
    // Without the turn's id there is nothing to ask: which approval waits is not known to the node.
    const pages = m.kind !== "turn" || !id(m.turn) ? [] : (await self.clients.matchAll({ type: "window", includeUncontrolled: true }))
      .filter((c) => c.visibilityState === "visible" && new URL(c.url).pathname === "/phone");
    if ((await Promise.all(pages.map((page) => handled(page, m)))).includes(true)) return;
    const body = m.kind === "approval" ? "An approval is waiting." : "A turn finished.";
    await self.registration.showNotification("Ragon", {
      body, tag: [m.kind, m.host || "", m.thread].join("|"), renotify: true, data: { host: m.host, thread: m.thread },
    });
  })());
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const host = event.notification.data?.host ?? null, thread = event.notification.data?.thread;
  if (!id(thread) || (host !== null && !id(host))) return;
  event.waitUntil(self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((list) => {
    const page = list.find((c) => new URL(c.url).pathname === "/phone");
    // The page that opens asks the node again whether this browser may still open the session.
    if (!page) return self.clients.openWindow("/phone#" + (host ? "host=" + host + "&" : "") + "thread=" + thread);
    page.postMessage({ type: "ragon-open", host, thread });
    return page.focus();
  }));
});
