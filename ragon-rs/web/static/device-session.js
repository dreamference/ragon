// The locked page, Account and the web UI share the password device's rotating session.
(function () {
  "use strict";
  if (window.ragonDeviceSession) return;
  const key = "ragon.session";
  const token = "ragon.account.token";
  const refresh = "ragon.account.refresh";
  const leaving = "ragon.session.leaving";
  const node = "/api/admin/v1/access";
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
  // What a sign-in replaces is settled when the person sends it: `submitted` then, `replaces` when its
  // answer is to be stored. It replaces the sign-in that was there, also when that one was already being
  // signed out and has gone since. A sign-in stored meanwhile, or a sign-out clicked meanwhile, is the
  // person's newer word: the answer is not stored then, and `discard` ends it. `leaving` holds the clicks on
  // a sign-out, the latest last: of the session, or of the Account page's own sign-in (which it does not
  // name). Each click is an entry of its own, and one that failed takes back only itself.
  // The script before this one kept the latest click alone, not a list, and called it `mark` in what
  // `submitted` returned; an open tab or a sign-in on its way can still bring that.
  const list = (kept) => [].concat(kept ?? []);
  function clicks() {
    try { return list(JSON.parse(localStorage.getItem(leaving))); } catch { return []; }
  }
  const submitted = () => ({ ...held(), clicks: clicks() });
  function replaces(then, parts) {
    const now = submitted(), before = then.clicks ?? list(then.mark);
    return parts.every((part) => {
      const of = part === "session" || then.account === then.session ? then[part] : "account";
      const mine = now.clicks.filter((click) => then[part] === null || click.of === of);
      const known = mine.filter((click) => before.some(({ turn }) => turn === click.turn));
      return known.length === mine.length && (now[part] === then[part] || (now[part] === null && known.length > 0));
    });
  }
  // The number the tokens of a sign-in carry through all renewals.
  function number(access) {
    try {
      return JSON.parse(atob(access.split(".")[1].replace(/-/g, "+").replace(/_/g, "/")))["https://ragon.dev/auth"].sid;
    } catch { return undefined; }
  }
  function ask(method, url, access, body, more) {
    const headers = body ? { "Content-Type": "application/json" } : { ...more };
    if (access) headers.Authorization = "Bearer " + access;
    return fetch(url, { method, headers, body: body ? JSON.stringify(body) : undefined })
      .then((r) => r.json().catch(() => null).then((said) => ({ ok: r.ok, status: r.status, body: said || {} })));
  }
  const drop = (sessions, access) => ask("DELETE", node + "/session", access, null, { "Admin-Overtaken-Sessions": sessions.join() });
  // Ends a grant that is not stored: at the node by its own number, so that no other sign-in of this
  // browser goes with it, and at the accounts service.
  async function discard(set) {
    const of = number(set.access_token);
    if (of) await drop([of], set.access_token);
    if (set.refresh_token) await ask("POST", "/api/admin/v1/account:sign-out", null, { token: set.refresh_token });
  }
  // The click on a sign-out of `id`: `run` is what asks for it, and only its success ends the sign-in here.
  async function signOut(id, run) {
    const click = { of: id === held().session ? id : "account", turn: Math.random() };
    // The last ones are enough: a sign-in on its way is measured against the clicks since it was sent.
    await exclusive(() => localStorage.setItem(leaving, JSON.stringify([...clicks(), click].slice(-99))));
    try {
      await run();
      await exclusive(() => end([id]));
    } catch (error) {
      await exclusive(() => localStorage.setItem(leaving, JSON.stringify(clicks().filter(({ turn }) => turn !== click.turn)))).catch(() => {});
      throw error;
    }
  }
  // The node ends `session`, the stored one at the click. Resolved once it has said so; rejected when it
  // could not be asked, and then everything is still stored for the next try, renewed tokens too.
  async function leave(session) {
    const id = signin(session);
    const latest = () => exclusive(() => { const now = saved(); return signin(now) === id ? now : null; });
    let first = true;
    for (let at = (await latest()) || session; ;) {
      const said = await ask("DELETE", node + "/session", at.access_token);
      // What was newer than this sign-in at the click, while the browser still held this one: grants that
      // were overtaken, or whose page was closed. They must not keep the browser signed in. The node names
      // them by their cookies, also when it refuses this sign-in: so a try after a failed one, or after a
      // lost answer, ends what that one left.
      if (first && (said.ok || said.status === 401) && said.body.newer?.length && (await latest())) {
        if (!(await drop(said.body.newer)).ok) throw new Error();
      }
      first = false;
      if (said.ok) return;
      if (said.status !== 401) throw new Error();
      // The access token ran out, or the node holds nothing of it: the next one tells.
      if (at.spent || !at.refresh_token) return;
      const next = await ask("POST", node + "/refresh", null, { refresh_token: at.refresh_token });
      if (next.ok && next.body.access_token && next.body.refresh_token) {
        const from = at;
        await exclusive(() => {
          const now = saved();
          if (signin(now) === id && now.refresh_token === from.refresh_token) renewed(next.body);
        });
        at = { access_token: next.body.access_token, spent: true };
        continue;
      }
      if (next.status !== 400 && next.status !== 401) throw new Error();
      // Refused: the service ended this sign-in, unless another tab has renewed it meanwhile.
      const now = await latest();
      if (!now || now.refresh_token === at.refresh_token) return;
      at = now;
    }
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
  window.ragonDeviceSession = { access, check, exclusive, held, add, remember, renewed, end, submitted, replaces, discard, leave, signOut, active: () => saved()?.device === true };
})();
