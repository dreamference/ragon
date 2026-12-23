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
  function remember(set) {
    const expires = Date.now() + set.expires_in * 1000;
    localStorage.setItem(key, JSON.stringify({
      access_token: set.access_token, refresh_token: set.refresh_token, at: Date.now(), expires, device: true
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
  async function renew() {
    const session = saved();
    if (freshEnough(session)) {
      return localStorage.getItem(token);
    }
    const response = await fetch("/api/admin/v1/access/refresh", {
      method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error",
      headers: { "Content-Type": "application/json" }, body: JSON.stringify({ refresh_token: session.refresh_token })
    });
    if (saved()?.refresh_token !== session.refresh_token) return localStorage.getItem(token);
    if (!response.ok) return null;
    const set = await response.json();
    if (!set.access_token || !set.refresh_token) return null;
    if (saved()?.refresh_token === session.refresh_token) remember(set);
    return localStorage.getItem(token);
  }
  async function access() {
    const session = saved();
    if (freshEnough(session)) {
      return localStorage.getItem(token);
    }
    if (!pending) {
      const locks = window.navigator?.locks;
      pending = (locks ? locks.request("ragon.device.refresh", renew) : renew()).finally(() => { pending = null; });
    }
    return pending;
  }
  window.ragonDeviceSession = { access, remember, clear, active: () => saved()?.device === true };
})();
