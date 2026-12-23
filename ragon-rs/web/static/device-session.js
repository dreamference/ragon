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
  // an IndexedDB write transaction queues the tabs the same way. A browser that gives no turn gets a
  // rejection, never an unordered write: nothing has changed then, and the person can try again.
  async function exclusive(run) {
    const locks = window.navigator?.locks;
    if (locks) return locks.request(key, async () => run());
    let ran = false;
    const once = () => { ran = true; return run(); };
    for (let left = 2; ; left--) {
      try { return await inTransaction(once); } catch (error) { if (ran || !left) throw error; }
      await new Promise((next) => setTimeout(next, 50));
    }
  }
  function inTransaction(run) {
    return new Promise((done, failed) => {
      const open = window.indexedDB.open(key, 1);
      open.onupgradeneeded = () => { open.result.createObjectStore("turns"); };
      open.onerror = () => failed(open.error);
      open.onsuccess = () => {
        try {
          const work = open.result.transaction("turns", "readwrite");
          const asked = work.objectStore("turns").get(0);
          asked.onsuccess = () => { try { done(run()); } catch (error) { failed(error); } };
          work.oncomplete = () => open.result.close();
          work.onabort = () => { open.result.close(); failed(work.error); };
        } catch (error) { open.result.close(); failed(error); }
      };
    });
  }
  // Which sign-in a stored session is: the same through all its renewals, never that of another sign-in,
  // whatever tokens it holds. A session stored before there were ids is named by its first content.
  function signin(session) {
    return session ? session.id ?? `${session.at} ${session.refresh_token}` : null;
  }
  // The sign-ins this browser holds: the session's, and the Account page's, which is the same one while
  // both hold the same tokens. Whoever changes something later remembers these when the person acts, and
  // changes only what still belongs to them.
  function held() {
    const session = saved();
    const account = localStorage.getItem(token);
    return { session: signin(session), account: session && session.access_token === account ? signin(session) : account };
  }
  function write(set, id, device, account) {
    localStorage.setItem(key, JSON.stringify({
      access_token: set.access_token, refresh_token: set.refresh_token, at: Date.now(),
      expires: Date.now() + set.expires_in * 1000, device, id
    }));
    if (!account) return;
    localStorage.setItem(token, set.access_token);
    localStorage.setItem(refresh, set.refresh_token);
  }
  // A new sign-in: of the session alone, or of the Account page too.
  const add = (set) => write(set, Math.random(), undefined, false);
  const remember = (set, device = true) => write(set, Math.random(), device, true);
  // The next tokens of the sign-in stored now: all that is stored of it changes together, the rest stays.
  function renewed(set) {
    const now = held();
    write(set, now.session, saved().device, now.account === now.session);
  }
  // Ends the sign-ins `ids`, in the renewal they are at now, and no other.
  function end(ids) {
    const now = held();
    const over = (id) => id !== null && ids.includes(id);
    if (over(now.session)) localStorage.removeItem(key);
    if (over(now.account)) for (const name of [token, refresh]) localStorage.removeItem(name);
  }
  function freshEnough(session) {
    return !session?.device || session.access_token !== localStorage.getItem(token) || Date.now() + 30000 < session.expires;
  }
  const current = () => ({ token: localStorage.getItem(token), refused: false });
  async function renew() {
    // A turn first: a browser that gives none could not keep the answer, and the token would be spent.
    const session = await exclusive(saved);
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
      renewed(set);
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
  window.ragonDeviceSession = { access, check, exclusive, held, add, remember, renewed, end, active: () => saved()?.device === true };
})();
