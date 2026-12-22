"use strict";
// The phone page's service worker: it only handles a tap on a notification the page raised. It
// fetches and caches nothing, and there is no push handler.
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const thread = event.notification.data?.thread;
  if (typeof thread !== "string" || !/^[A-Za-z0-9._:-]{1,200}$/.test(thread)) return;
  event.waitUntil(self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((list) => {
    const page = list.find((c) => new URL(c.url).pathname === "/phone");
    if (!page) return self.clients.openWindow("/phone#thread=" + thread);
    page.postMessage({ type: "ragon-open", thread });
    return page.focus();
  }));
});
