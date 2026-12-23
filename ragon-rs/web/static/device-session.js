// The locked page, Account and the web UI share the password device's rotating session.
(function () {
  "use strict";
  if (window.ragonDeviceSession) return;
  const key = "ragon.session";
  const token = "ragon.account.token";
  const refresh = "ragon.account.refresh";
  let pending;
  function saved() {
    try { return JSON.parse(localStorage.getItem(key)); } catch { return null; }
  }
  // Every script that writes these keys writes inside `exclusive`: one tab at a time, so that `run` can
  // compare and write as one step. `run` waits for nothing. Web Locks need a secure page; on plain HTTP
  // an IndexedDB write transaction queues the tabs the same way.
  function exclusive(run) {
    const locks = window.navigator?.locks;
    if (locks) return locks.request("ragon.session", async () => run());
    return new Promise((done, failed) => {
      const turn = () => { try { done(run()); } catch (error) { failed(error); } };
      let open;
      try { open = window.indexedDB.open("ragon.session", 1); } catch { turn(); return; }
      open.onupgradeneeded = () => { open.result.createObjectStore("turns"); };
      open.onerror = turn;
      open.onsuccess = () => {
        const work = open.result.transaction("turns", "readwrite");
        const asked = work.objectStore("turns").get(0);
        asked.onsuccess = asked.onerror = turn;
        work.oncomplete = work.onabort = () => open.result.close();
      };
    });
  }
  // Which sign-in a stored session is: the same through all its renewals, never that of another sign-in,
  // whatever tokens it holds. A session stored before there were ids is named by its first content.
  function signin(session) {
    return session ? session.id ?? `${session.at} ${session.refresh_token}` : null;
  }
  function remember(set, device = true, id = Math.random()) {
    const expires = Date.now() + set.expires_in * 1000;
    localStorage.setItem(key, JSON.stringify({
      access_token: set.access_token, refresh_token: set.refresh_token, at: Date.now(), expires, device, id
    }));
    localStorage.setItem(token, set.access_token);
    localStorage.setItem(refresh, set.refresh_token);
  }
  function clear() {
    for (const name of [key, token, refresh]) localStorage.removeItem(name);
  }
  function freshEnough(session) {
    return !session?.device || session.access_token !== localStorage.getItem(token) || Date.now() + 30000 < session.expires;
  }
  const current = () => ({ token: localStorage.getItem(token), refused: false });
  async function renew() {
    const session = saved();
    if (freshEnough(session)) {
      return current();
    }
    const response = await fetch("/api/admin/v1/access/refresh", {
      method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
      headers: { "Content-Type": "application/json" }, body: JSON.stringify({ refresh_token: session.refresh_token })
    });
    const set = await response.json().catch(() => null);
    return exclusive(() => {
      const now = saved();
      if (signin(now) !== signin(session) || now.refresh_token !== session.refresh_token || localStorage.getItem(token) !== session.access_token) {
        return current();
      }
      if (!response.ok) {
        const refused = response.status === 401 || (response.status === 400 && set?.error?.code === "invalid_grant");
        return { token: null, refused };
      }
      if (!set?.access_token || !set.refresh_token) return { token: null, refused: false };
      remember(set, true, signin(session));
      return current();
    });
  }
  async function check() {
    const session = saved();
    if (freshEnough(session)) {
      return current();
    }
    if (!pending) {
      const locks = window.navigator?.locks;
      pending = (locks ? locks.request("ragon.device.refresh", renew) : renew()).finally(() => { pending = null; });
    }
    return pending;
  }
  const access = async () => (await check()).token;
  window.ragonDeviceSession = { access, check, exclusive, signin, remember, clear, active: () => saved()?.device === true };
})();
