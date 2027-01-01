"use strict";
// The phone page: sessions, attach, approvals and a cloud task. Sessions travel on /ws, the relay
// every tab uses (through the primary the router lists every node's sessions); the cloud task is
// one POST. Text is only ever put in with textContent.
(function () {
  if (location.search && new URLSearchParams(location.search).get("phone_retry") === "1") {
    const clean = new URL(location.href);
    clean.searchParams.delete("phone_retry");
    history.replaceState(history.state, "", clean.href);
  }
  const $ = (id) => document.getElementById(id);
  const APPROVALS = ["item/commandExecution/requestApproval", "item/fileChange/requestApproval"];
  // The agent's other questions: this page has no form for them, so it says that the session waits.
  const ELSEWHERE = ["item/permissions/requestApproval", "item/tool/requestUserInput", "mcpServer/elicitation/request"];
  const MAX_FRAME = 1 << 20, MAX_THREADS = 64, MAX_PENDING = 128, MAX_LOG = 64 << 10, MAX_ITEMS = 64, MAX_ENDED = 16384, HANDLED_MS = 60000;
  let connection = null, stopped = "";
  // The public front's CSRF value: it goes with everything that changes something and, as a
  // subprotocol, with the socket. The other routes have none.
  let csrf = null;
  const signed = (headers = {}) => (csrf === null ? headers : { ...headers, "x-ragon-csrf": csrf });
  let ws = null, calls = 1, rpc = 1, thread = null;
  const waiting = new Map(), pending = new Map();
  // Everything the node sends is filed by thread id: a log and the approvals still waiting. Only the
  // attached thread is drawn, so an event of one session never shows under another's title.
  const logs = new Map(), approvals = new Map();
  // What came before in the attached session: the node sends it in parts, when asked. The answers of
  // the turns in `followed`, heard from their start, are in the log already.
  const followed = new Set();
  // Thread and turn -> when this page heard it end: what it answers the worker with, once.
  const finished = new Map();
  let past = null;
  // Notifications: off until the user switches them on here. This node pushes them to the browser, so
  // they reach a suspended or closed page (phone_push.rs, phone-sw.js). A browser without push gets
  // the ones the page itself raises from its own socket while it runs in the background.
  const NOTIFY_KEY = "ragon-phone-notify", THREAD = /^[A-Za-z0-9._:-]{1,200}$/;
  const names = new Map();
  let notifying = false, worker = null, pushed = false;
  // The linked computer this page is open on, from its address; null for this node.
  let host = null;
  const address = () => {
    const m = /^#(?:host=([^&]+)&)?thread=([^&]+)$/.exec(location.hash || "");
    return m && THREAD.test(m[2]) && (m[1] === undefined || THREAD.test(m[1])) ? { host: m[1] ?? null, thread: m[2] } : null;
  };
  const threadOf = (m) => { const p = m.params || {}; return p.threadId || (p.thread && p.thread.id) || ""; };

  function say(node, text) { node.textContent = text; }

  // What an approval asks for, as lines of text: the same list as the app's (desktop/ui/src/
  // approval-scope.ts), both held to vectors/approval-scope.json. A field that is not known here, or
  // that cannot be put into words, is named in `unshown`; with anything there the card has no Approve.
  // `mayAnswer` is the one decision made from it, asked by the buttons and by what sends the answer.
  const isObject = (v) => typeof v === "object" && v !== null && !Array.isArray(v);
  const absent = (v) => v === null || v === undefined;
  const COMMON = ["threadId", "turnId", "itemId", "startedAtMs", "reason", "availableDecisions"];
  const KNOWN = {
    "item/commandExecution/requestApproval": [...COMMON, "kind", "approvalId", "environmentId", "networkApprovalContext", "command", "cwd",
      "additionalPermissions", "commandActions", "proposedExecpolicyAmendment", "proposedNetworkPolicyAmendments"],
    "item/fileChange/requestApproval": [...COMMON, "grantRoot"],
  };
  // Characters that are not seen, or that reorder the text around them, are written out.
  const UNSEEN = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g;
  const escaped = (c) => c === "\n" ? "\\n" : c === "\t" ? "\\t" : "\\u{" + c.charCodeAt(0).toString(16) + "}";
  const plainLine = (v) => v.replace(UNSEEN, escaped);
  const plainText = (v) => v.replace(UNSEEN, (c) => c === "\n" || c === "\t" ? c : escaped(c));
  const SPECIAL = { root: "the whole disk", minimal: "the system's own files", project_roots: "the project's folders",
    tmpdir: "the temporary folder ($TMPDIR)", slash_tmp: "/tmp" };
  const ACCESS = { read: "May read", write: "May write", deny: "May not open" };
  const PROTOCOL = ["http", "https", "socks5Tcp", "socks5Udp"];
  const onlyKeys = (v, known) => Object.entries(v).every(([key, entry]) => known.includes(key) || absent(entry));
  function keysIn(v, known, at, unshown) {
    for (const [key, entry] of Object.entries(v)) if (!known.includes(key) && !absent(entry)) unshown.push(at + key);
  }
  // A place a file permission names: what it is, as the protocol has it, and its words.
  const aPath = (path) => [JSON.stringify(["path", path]), plainLine(path)];
  function place(path) {
    if (!isObject(path)) return null;
    if (path.type === "path" && typeof path.path === "string" && path.path && onlyKeys(path, ["type", "path"])) return aPath(path.path);
    if (path.type === "glob_pattern" && typeof path.pattern === "string" && path.pattern && onlyKeys(path, ["type", "pattern"])) return [JSON.stringify(["glob_pattern", path.pattern]), plainLine(path.pattern) + " (pattern)"];
    if (path.type !== "special" || !isObject(path.value) || !onlyKeys(path, ["type", "value"])) return null;
    const { kind, subpath } = path.value;
    if (typeof kind !== "string" || !Object.hasOwn(SPECIAL, kind) || !onlyKeys(path.value, ["kind", "subpath"])) return null;
    const key = JSON.stringify(["special", kind, absent(subpath) ? null : subpath]);
    if (absent(subpath)) return [key, SPECIAL[kind]];
    return kind === "project_roots" && typeof subpath === "string" ? [key, SPECIAL[kind] + ", " + plainLine(subpath)] : null;
  }
  // What an eye reads of a text: blanks alike, nothing for what is not drawn, one form of an accented letter.
  const DRAWN_AS_NOTHING = /[\p{Cf}\p{Cc}\u034f\u115f\u1160\u17b4\u17b5\u180b-\u180f\u3164\uffa0\ufe00-\ufe0f]/gu;
  const reading = (text) => text.replace(DRAWN_AS_NOTHING, "").replace(/[\s\p{Z}]+/gu, " ").trim().normalize("NFC");
  // One answer of a request's list, read whole: a plain answer, or for a command one of its lasting rules.
  // A list with one that is not takes Approve away: what is offered cannot be told.
  const ANSWERS = ["accept", "acceptForSession", "decline", "cancel"];
  const lone = (v, field) => isObject(v) && onlyKeys(v, [field]) ? v[field] : undefined;
  function answerRead(answer, command) {
    if (typeof answer === "string") return ANSWERS.includes(answer);
    if (!command) return false;
    const words = lone(lone(answer, "acceptWithExecpolicyAmendment"), "execpolicy_amendment");
    if (Array.isArray(words)) return words.length > 0 && words.every((word) => typeof word === "string");
    const rule = lone(lone(answer, "applyNetworkPolicyAmendment"), "network_policy_amendment");
    return isObject(rule) && onlyKeys(rule, ["host", "action"]) && typeof rule.host === "string" && rule.host.trim() !== "" && (rule.action === "allow" || rule.action === "deny");
  }
  function permissionLines(profile, at, unshown) {
    if (absent(profile)) return [];
    if (!isObject(profile)) { unshown.push(at); return []; }
    const lines = [], { network, fileSystem } = profile;
    keysIn(profile, ["network", "fileSystem"], at + ".", unshown);
    if (isObject(network)) {
      keysIn(network, ["enabled"], at + ".network.", unshown);
      if (typeof network.enabled === "boolean") lines.push(["Network access", network.enabled ? "on, to any host" : "off"]);
      else if (!absent(network.enabled)) unshown.push(at + ".network.enabled");
    } else if (!absent(network)) unshown.push(at + ".network");
    if (isObject(fileSystem)) {
      // The same place can come in `entries` and in the older lists: it is said once.
      const files = at + ".fileSystem.", places = { read: new Map(), write: new Map(), deny: new Map() };
      const add = (access, [key, words]) => { places[access].set(key, words); };
      keysIn(fileSystem, ["read", "write", "entries", "globScanMaxDepth"], files, unshown);
      for (const access of ["read", "write"]) {
        const list = fileSystem[access];
        if (absent(list)) continue;
        if (Array.isArray(list) && list.every((entry) => typeof entry === "string" && entry)) for (const entry of list) add(access, aPath(entry));
        else unshown.push(files + access);
      }
      if (Array.isArray(fileSystem.entries)) {
        for (const entry of fileSystem.entries) {
          const name = isObject(entry) && onlyKeys(entry, ["path", "access"]) ? place(entry.path) : null;
          const access = isObject(entry) && typeof entry.access === "string" && Object.hasOwn(ACCESS, entry.access) ? entry.access : null;
          if (name && access) add(access, name);
          else if (!unshown.includes(files + "entries")) unshown.push(files + "entries");
        }
      } else if (!absent(fileSystem.entries)) unshown.push(files + "entries");
      // Two places that are not the same and read the same, whatever their access, cannot be told apart.
      const read = new Map();
      for (const [key, words] of Object.values(places).flatMap((named) => [...named])) {
        const glance = reading(words);
        if ((read.get(glance) ?? key) !== key && !unshown.includes(at + ".fileSystem")) unshown.push(at + ".fileSystem");
        read.set(glance, read.get(glance) ?? key);
      }
      for (const access of ["read", "write", "deny"]) if (places[access].size) lines.push([ACCESS[access], [...places[access].values()].join("\n")]);
      if (typeof fileSystem.globScanMaxDepth === "number") lines.push(["Patterns reach", fileSystem.globScanMaxDepth + " folders deep"]);
      else if (!absent(fileSystem.globScanMaxDepth)) unshown.push(files + "globScanMaxDepth");
    } else if (!absent(fileSystem)) unshown.push(at + ".fileSystem");
    return lines;
  }
  const CHANGE = { add: "Create", delete: "Delete", update: "Change" };
  function changeLines(changes) {
    // One entry that is not understood, in its path or any part of its operation, and the list says nothing.
    const lines = (Array.isArray(changes) ? changes : []).map((c) => {
      if (!isObject(c) || !onlyKeys(c, ["path", "kind", "diff"]) || typeof c.diff !== "string" || typeof c.path !== "string" || !c.path.trim()) return "";
      const kind = c.kind;
      if (!isObject(kind) || typeof kind.type !== "string" || !Object.hasOwn(CHANGE, kind.type)) return "";
      if (!onlyKeys(kind, kind.type === "update" ? ["type", "move_path"] : ["type"])) return "";
      if (absent(kind.move_path)) return CHANGE[kind.type] + " " + plainLine(c.path);
      return typeof kind.move_path === "string" && kind.move_path.trim() ? "Move " + plainLine(c.path) + " to " + plainLine(kind.move_path) : "";
    });
    return lines.includes("") ? [] : lines;
  }
  function approvalScope(method, params, item) {
    const p = isObject(params) ? params : {}, unshown = [], lines = [];
    keysIn(p, KNOWN[method], "", unshown);
    const read = (key) => {
      if (typeof p[key] === "string") return p[key];
      if (!absent(p[key])) unshown.push(key);
      return "";
    };
    const line = (label, value) => { if (value) lines.push([label, plainLine(value)]); };
    const reason = plainText(read("reason"));
    // A list that is none, or holds one answer that is not read, says nothing of what is offered.
    const offered = p.availableDecisions, ofCommand = method === "item/commandExecution/requestApproval";
    if (!absent(offered) && !(Array.isArray(offered) && offered.every((answer) => answerRead(answer, ofCommand)))) unshown.push("availableDecisions");
    let command = "";
    if (method === "item/commandExecution/requestApproval") {
      command = read("command") || item.command || "";
      if (p.kind === "writeStdin") lines.push(["Kind", "input for a program that is already running"]);
      else if (!absent(p.kind) && p.kind !== "command") unshown.push("kind");
      line("In folder", read("cwd"));
      const network = p.networkApprovalContext;
      if (isObject(network)) {
        keysIn(network, ["host", "protocol"], "networkApprovalContext.", unshown);
        if (typeof network.host === "string" && network.host.trim()) {
          const known = PROTOCOL.includes(network.protocol);
          if (!known) unshown.push("networkApprovalContext.protocol");
          line("Network host", network.host + (known ? " (" + network.protocol + ")" : ""));
        } else unshown.push("networkApprovalContext.host");
      } else if (!absent(network)) unshown.push("networkApprovalContext");
      lines.push(...permissionLines(p.additionalPermissions, "additionalPermissions", unshown));
      if (!command.trim() && !isObject(network)) unshown.push("command");
      if (p.environmentId !== "local") line("Environment", read("environmentId"));
    } else {
      line("Write anywhere under, until this session ends", read("grantRoot"));
      if (!item.files.length) unshown.push("files");
    }
    return { command: plainText(command), reason, lines, unshown };
  }
  // The one decision about an answer: a refusal is always possible; an approval needs a request that is
  // shown whole, an item that is in progress and, where it lists its answers, one that lists this. No list is an older server's: each.
  function mayAnswer(method, params, item, decision) {
    if (decision === "decline") return true;
    if (item.state) return false;
    const listed = isObject(params) ? params.availableDecisions : null;
    return decision === "accept" && !approvalScope(method, params, item).unshown.length && (absent(listed) || listed.includes("accept"));
  }
  // Whether two values of a message are the same one, whatever the order of their fields.
  function same(one, other) {
    if (Array.isArray(one)) return Array.isArray(other) && one.length === other.length && one.every((v, i) => same(v, other[i]));
    if (!isObject(one)) return Object.is(one, other);
    const keys = Object.keys(one);
    return isObject(other) && Object.keys(other).length === keys.length && keys.every((k) => Object.hasOwn(other, k) && same(one[k], other[k]));
  }
  // Follows the connection: every message of the node, in the order it came. The same rule as the app's
  // (Asked in desktop/ui/src/approval-scope.ts). An item is known by its thread, turn and id: what it
  // says, readable or null, and its state, running, over or unreadable (none was told by a list of
  // changes alone). An approval keeps what its item said when it was asked: the agent fixes what it
  // will do before it asks, so a later message can only withdraw that; then only declining stays
  // possible. One that is over begins again only as the same kind of item that says what it said last
  // (`last`). An item there is no place for is kept in `ended` by its id and how it is closed; when not
  // even that is possible (`lost`), one that is not known may be over. The relay follows the same
  // connection and checks an approval again as it passes it on.
  const items = new Map(), ended = new Map(), asked = new Map();
  let changes = 0, lost = false;
  const only = (state) => ({ evidence: null, state, kind: "other", last: null });
  const knownOf = (key) => items.get(key) ?? (ended.has(key) ? only(ended.get(key)) : lost ? only("unreadable") : undefined);
  const kindOf = (item) => item.type === "commandExecution" ? "command" : item.type === "fileChange" ? "changes" : "other";
  const misses = (method, kind) => kind !== (method === "item/fileChange/requestApproval" ? "changes" : "command");
  const isClosed = (state) => state === "over" || state === "unreadable";
  const idOf = (v) => typeof v === "string" ? v : "";
  // The only place that decides whether an item can be read; undefined for a kind no request asks about.
  function evidenceOf(item) {
    if (item.type === "commandExecution") return typeof item.command === "string" ? { command: item.command } : null;
    if (item.type !== "fileChange") return typeof item.type === "string" ? undefined : null;
    if (!changeLines(item.changes).length) return null;
    return { changes: item.changes.map(({ path, kind }) => ({ path, kind: { type: kind.type, ...(absent(kind.move_path) ? {} : { move_path: kind.move_path }) } })) };
  }
  function stateOf(item) {
    if (item.status === "inProgress") return "running";
    return ["completed", "failed", "declined"].includes(item.status) ? "over" : "unreadable";
  }
  const CLOSED = {
    over: "The agent says that this step is already over, so it can only be declined.",
    unreadable: "The agent did not say that this step is in progress, so it can only be declined.",
  };
  function end(key) {
    if (asked.get(key)?.oversized) drop(JSON.parse(key));
    if (asked.delete(key)) changes++;
  }
  // News of the item these requests are about: what they showed goes when it says otherwise, and one that is closed stays so.
  function withdraw(from, evidence, closed, kind) {
    for (const entry of asked.values()) {
      if (!from(entry)) continue;
      const why = closed ?? (kind && misses(entry.method, kind) ? "unreadable" : undefined);
      const otherwise = entry.evidence && !same(entry.evidence, evidence), closes = why && !entry.closed;
      if (otherwise) entry.evidence = null;
      if (closes) entry.closed = why;
      if (otherwise || closes) changes++;
    }
  }
  function forget(key, state) {
    if (!ended.has(key) && ended.size >= MAX_ENDED) lost = true;
    else ended.set(key, state);
  }
  function keep(key, known) {
    items.delete(key); items.set(key, known);
    if (items.size <= MAX_ITEMS) return;
    // The oldest that is not in progress goes first.
    const gone = [...items].find(([, { state }]) => state !== "running")?.[0] ?? items.keys().next().value, { state } = items.get(gone);
    items.delete(gone);
    forget(gone, isClosed(state) ? state : "unreadable");
  }
  // Nothing is known any more of the items this names; an empty name is any.
  function unread(t, turn, item) {
    const about = (of, on, id) => (!t || of === t) && (!turn || !on || on === turn) && (!item || !id || id === item);
    const not = (known) => ({ ...known, evidence: null, state: "unreadable" });
    for (const [key, known] of items) if (about(...JSON.parse(key))) items.set(key, not(known));
    const key = JSON.stringify([t, turn, item]);
    if (t && turn && item) keep(key, not(knownOf(key) ?? only()));
    withdraw((e) => about(e.thread, e.turn, e.item), null, "unreadable");
  }
  // `said`: the state its message gives the item ("over", or "none" for a list of changes), where the item's own does not count.
  function tell(t, turn, item, said, snapshot) {
    const id = isObject(item) ? idOf(item.id) : "";
    // One that does not say whose it is may be about any.
    if (!t || !turn || !id) return unread(t, turn, id);
    const key = JSON.stringify([t, turn, id]), known = knownOf(key), typed = typeof item.type === "string";
    // One that does not say its kind is taken for the one it was.
    const kind = typed ? kindOf(item) : known?.kind ?? "other";
    const about = (e) => e.thread === t && e.turn === turn && e.item === id;
    if (typed && kind === "other" && (!known || known.kind === "other")) {
      if (!known) forget(key);
      return withdraw(about, null, isClosed(known?.state) ? known.state : undefined, kind);
    }
    let evidence = evidenceOf(item) ?? null;
    let state = said === "none" ? known?.state : said ?? stateOf(item);
    let last = evidence ?? known?.last ?? null;
    // Whether this can be the one that was known: what it says now is what it said last, or cannot be read.
    const itself = known && known.last !== null && (evidence === null || same(known.last, evidence));
    if (known && known.kind !== kind) {
      // Another kind of item under the id is another operation.
      state = known.state === "over" || state === "over" ? "over" : "unreadable";
      last = null;
    } else if (known && snapshot) {
      if (!same(known.evidence, evidence)) evidence = null;
      // From before what is known, or after: an end stays one, and nothing else makes up for a state that is not known.
      if (known.state !== undefined && known.state !== state) state = known.state === "over" || state === "over" ? "over" : "unreadable";
      last = itself ? known.last : null;
    } else if (isClosed(known?.state)) {
      // It begins again only as what it was: the agent asks again about a command that the sandbox refused.
      if (state === "running" && !(itself && evidence)) state = known.state;
      last = itself ? known.last : null;
    }
    keep(key, { evidence, state, kind, last });
    withdraw(about, evidence, isClosed(state) ? state : undefined, kind);
  }
  // Takes in one message. Returns the ids of the approvals a newer request took the place of.
  function take(m, oversized) {
    const p = isObject(m.params) ? m.params : {};
    if (typeof m.method === "string") {
      if (m.id !== undefined) return ask(m.id, m.method, p, oversized);
      notice(m.method, p);
    } else if (isObject(m.result) && isObject(m.result.thread)) {
      const { id, turns } = m.result.thread;
      for (const turn of Array.isArray(turns) ? turns : []) for (const item of Array.isArray(turn?.items) ? turn.items : []) tell(idOf(id), idOf(turn.id), item, undefined, true);
    }
    return [];
  }
  function ask(id, method, p, oversized) {
    const key = JSON.stringify(id), before = asked.get(key), ended = [];
    const again = before !== undefined && !oversized && !before.oversized && before.method === method && same(before.params, p);
    if (before && !again) { end(key); ended.push(id); }
    if (!Object.hasOwn(KNOWN, method)) return ended;
    const t = idOf(p.threadId), turn = idOf(p.turnId), item = idOf(p.itemId), named = idOf(p.approvalId) || item;
    // The agent keeps one waiting question for each call of a turn: an answer to an older one would reach this one.
    for (const [other, e] of [...asked]) {
      if (other === key || !named || e.thread !== t || e.turn !== turn || e.named !== named) continue;
      end(other); ended.push(JSON.parse(other));
    }
    if (oversized) {
      // Retain only the identity needed to retire or supersede the notice. It cannot be answered here.
      const bounded = (value) => value.length <= 256 ? value : "";
      if (t && t.length <= 256 && (typeof id === "string" || Number.isSafeInteger(id)) && String(id).length <= 256) {
        asked.set(key, { method, thread: t, turn: bounded(turn), item: bounded(item), named: bounded(named), oversized });
      }
      return ended;
    }
    const known = t && turn && item ? knownOf(JSON.stringify([t, turn, item])) : undefined, now = known?.evidence;
    // Sent again as it was (a session opened again): what was withdrawn stays so.
    const evidence = again && before.evidence !== undefined ? (same(before.evidence, now) ? before.evidence : null) : now;
    // The agent says that a change began before it asks about it: one it only listed is not known to be in progress.
    const state = known?.state ?? (known && method === "item/fileChange/requestApproval" ? "unreadable" : undefined);
    const closed = (again ? before.closed : undefined) ?? (isClosed(state) ? state : known && misses(method, known.kind) ? "unreadable" : undefined);
    if (!again || !same(before.evidence, evidence) || before.closed !== closed) changes++;
    asked.set(key, { method, params: p, thread: t, turn, item, named, evidence, closed });
    return ended;
  }
  function notice(method, p) {
    const t = idOf(p.threadId), cut = !absent(p.truncated);
    if (method === "serverRequest/resolved") end(JSON.stringify(p.requestId));
    else if (["item/started", "item/completed", "item/fileChange/patchUpdated"].includes(method)) {
      const item = method === "item/fileChange/patchUpdated" ? { type: "fileChange", id: p.itemId, changes: p.changes } : p.item;
      if (cut) unread(t, idOf(p.turnId), idOf(p.itemId) || idOf(isObject(item) ? item.id : null));
      else tell(t, idOf(p.turnId), item, method === "item/fileChange/patchUpdated" ? "none" : method === "item/completed" ? "over" : undefined);
    } else if (method === "turn/started" || method === "turn/completed") {
      const turn = isObject(p.turn) ? p.turn : {}, id = idOf(turn.id) || idOf(p.turnId);
      if (cut || !(absent(turn.items) || Array.isArray(turn.items))) unread(t, id, "");
      else for (const item of turn.items || []) tell(t, id, item);
      // The agent withdraws what a turn asked when it ends and when another begins.
      for (const [key, e] of [...asked]) {
        if (t && e.thread !== t) continue;
        if (method === "turn/completed" ? !id || e.turn === id : id && e.turn && e.turn !== id) end(key);
      }
    }
  }
  // What a card shows of an approval; null when it does not wait.
  function seenOf(id) {
    const entry = asked.get(JSON.stringify(id));
    if (!entry || entry.oversized) return null;
    const { method, params, evidence, closed } = entry;
    const wants = method === "item/fileChange/requestApproval" ? "changes" : idOf(params.command) ? null : "command";
    return { method, params, item: wants && evidence && wants in evidence ? evidence : null, ...(closed ? { state: closed } : {}) };
  }
  // The item of an approval as a card takes it.
  function askedOf(seen) {
    const item = seen && seen.item;
    return { files: item && item.changes ? changeLines(item.changes.map((c) => ({ ...c, diff: "" }))) : [], ...(item && item.command !== undefined ? { command: item.command } : {}), ...(seen && seen.state ? { state: seen.state } : {}) };
  }
  // One frame of the relay's tab protocol: {call, message} out, {answer, result|error} back.
  function call(message) {
    if (!ws || stopped) return Promise.reject(new Error("disconnected"));
    if (waiting.size >= MAX_PENDING || !Number.isSafeInteger(calls)) return Promise.reject(new Error("too many relay calls"));
    const call = calls++;
    return new Promise((resolve, reject) => {
      waiting.set(call, { resolve, reject });
      try { ws.send(JSON.stringify({ call, message })); }
      catch (error) { waiting.delete(call); reject(error); }
    });
  }
  // One app-server request, answered by the app-server's message with the same id.
  // `bounded`: the relay cuts the answer to what this page takes (phone_history.rs).
  function send(method, params, bounded) {
    if (pending.size >= MAX_PENDING || !Number.isSafeInteger(rpc)) return Promise.reject(new Error("too many requests"));
    const id = rpc++;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      call({ type: "work/send", ...(bounded ? { bounded } : {}), message: { id, method, params } }).catch((e) => { pending.delete(id); reject(e); });
    });
  }
  const canNotify = () => notifying && !pushed && worker && document.hidden && Notification.permission === "granted";
  async function notificationsAllowed() {
    const r = await fetch("/api/phone/route", { cache: "no-store" });
    return r.ok && (await jsonOr(r, null))?.notifications === true;
  }
  // Whether the node lets this browser open a session on `on` (null: this node) now.
  async function mayOpen(on) {
    if (!await notificationsAllowed()) return false;
    if (on === null) return true;
    const r = await fetch("/api/phone/push?host=" + encodeURIComponent(on), { cache: "no-store" });
    return r.ok && (await jsonOr(r, null))?.allowed === true;
  }
  async function notify(kind, id) {
    if (!canNotify()) return;
    if (typeof id !== "string" || !THREAD.test(id)) return;
    try {
      if (!await notificationsAllowed() || !canNotify()) return;
      const body = kind === "approval" ? "An approval is waiting." : "A turn finished.";
      await worker.showNotification("Ragon", { body, tag: [kind, host || "", id].join("|"), renotify: true, data: { host, thread: id } });
    } catch { say($("notifyout"), "Could not show the notification."); }
  }
  const turnKey = (t, turn) => JSON.stringify([t, turn]);
  // The worker asks whether this page heard the turn a push names end, on a connection that still stands.
  function has(asked) {
    if (stopped || document.hidden || asked.host !== host) return false;
    const key = turnKey(asked.thread, asked.turn), at = finished.get(key);
    return finished.delete(key) && Date.now() - at < HANDLED_MS;
  }
  // A tap on a notification opens exactly the computer and the thread it names, or nothing.
  async function open(id, on) {
    if (typeof id !== "string" || !THREAD.test(id) || (on !== null && !(typeof on === "string" && THREAD.test(on)))) return;
    try {
      if (localStorage.getItem(NOTIFY_KEY) !== "on" || !await mayOpen(on)) {
        say($("route"), "That session cannot be opened from this device now.");
        return;
      }
      if (stopped || on !== host) {
        // This page's socket is gone, or is another computer's: load the page again at the address.
        location.hash = "#" + (on === null ? "" : "host=" + on + "&") + "thread=" + id;
        location.reload();
        return;
      }
      await attach(id, names.get(id) || id);
    } catch (e) { say($("route"), e.message); }
  }
  function showSwitch() {
    say($("notify"), notifying ? "Stop notifying me" : "Notify me when a session needs me");
  }
  // The permission question is asked only from the button.
  async function subscribe(ask) {
    if (!await notificationsAllowed()) throw new Error("Remote session notifications are disabled.");
    if (ask && Notification.permission !== "granted") await Notification.requestPermission();
    if (Notification.permission !== "granted") throw new Error("Notifications are blocked in this browser.");
    await navigator.serviceWorker.register("/phone-sw.js", { scope: "/phone" });
    worker = await navigator.serviceWorker.ready;
    notifying = true;
    await push();
  }
  // Gives this browser's push subscription to the node, which forgets it when it restarts.
  async function push() {
    pushed = false;
    if (!worker.pushManager) return say($("notifyout"), "This browser notifies only while this page runs in the background.");
    try {
      const r = await fetch("/api/phone/push", { cache: "no-store" });
      const key = r.ok ? (await jsonOr(r, null))?.key : null;
      if (typeof key !== "string") throw new Error("the node gave no key");
      const bytes = Uint8Array.from(atob(key.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
      let mine = await worker.pushManager.getSubscription();
      const old = mine && new Uint8Array(mine.options.applicationServerKey || []);
      if (mine && (old.length !== bytes.length || old.some((b, i) => b !== bytes[i]))) { await mine.unsubscribe(); mine = null; }
      mine ||= await worker.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: bytes });
      const kept = await fetch("/api/phone/push", { method: "POST", headers: signed({ "content-type": "application/json" }), body: JSON.stringify(mine) });
      if (!kept.ok) throw new Error((await jsonOr(kept, null))?.error || "the node refused");
      pushed = true;
    } catch (e) {
      say($("notifyout"), "Only while this page runs in the background: " + e.message);
    }
  }
  async function unsubscribe() {
    notifying = pushed = false;
    localStorage.removeItem(NOTIFY_KEY);
    const told = await fetch("/api/phone/push", { method: "DELETE", headers: signed() }).then((r) => r.ok, () => false);
    // Without its subscription the browser takes no push, whatever the node still holds.
    const ended = worker?.pushManager ? await worker.pushManager.getSubscription().then((mine) => !mine || mine.unsubscribe()) : true;
    if (!told && !ended) throw new Error("Could not switch the notifications off. Try again.");
  }
  function notifications() {
    if (typeof Notification === "undefined" || typeof navigator === "undefined" || !navigator.serviceWorker) {
      $("notify").hidden = true;
      say($("notifyout"), "Notifications need a browser that supports them, on an https address.");
      return;
    }
    $("notify").hidden = false;
    navigator.serviceWorker.addEventListener("message", (event) => {
      if (event.data?.type === "ragon-open") open(event.data.thread, event.data.host ?? null);
      if (event.data?.type === "ragon-handled") event.ports[0].postMessage(has(event.data));
    });
    showSwitch();
    $("notify").onclick = async () => {
      say($("notifyout"), "");
      try {
        if (notifying) {
          await unsubscribe();
        } else {
          await subscribe(true);
          localStorage.setItem(NOTIFY_KEY, "on");
        }
      } catch (e) { say($("notifyout"), e.message); }
      showSwitch();
    };
    if (localStorage.getItem(NOTIFY_KEY) === "on") {
      subscribe(false).then(showSwitch, (e) => say($("notifyout"), e.message));
    }
  }
  function onMessage(m) {
    const before = changes;
    // One that a newer question took the place of has no card any more, whatever the newer one is.
    const oversized = m.id !== undefined && APPROVALS.includes(m.method) && (JSON.stringify(m).length > 8192 || !absent(m.params?.truncated));
    for (const id of take(m, oversized)) drop(id);
    if (m.id !== undefined && m.method && !APPROVALS.includes(m.method) && !ELSEWHERE.includes(m.method)) drop(m.id);
    route(m, oversized);
    if (changes !== before) renderApprovals();
  }
  // Ids are the connection's, not a session's.
  function drop(id) {
    for (const [t, cards] of [...approvals]) if (cards.delete(id) && !cards.size) approvals.delete(t);
  }
  function route(m, oversized) {
    if (m.id !== undefined && !m.method && pending.has(m.id)) {
      const w = pending.get(m.id); pending.delete(m.id);
      m.error ? w.reject(new Error(m.error.message || "refused")) : w.resolve(m.result);
    } else if (m.method === "serverRequest/resolved") {
      drop(m.params?.requestId);
      renderApprovals();
    } else if ((APPROVALS.includes(m.method) || ELSEWHERE.includes(m.method)) && m.id !== undefined) {
      const elsewhere = ELSEWHERE.includes(m.method), t = threadOf(m), of = [...approvals].find(([, cards]) => cards.has(m.id));
      // A question is known by its id alone; one of another session or kind takes its place.
      if (of && (of[0] !== t || Boolean(of[1].get(m.id).elsewhere) !== elsewhere)) drop(m.id);
      if (!t || typeof t !== "string" || t.length > 256) return;
      if (!approvals.has(t)) {
        if (approvals.size >= MAX_THREADS) return stopOnOverflow();
        approvals.set(t, new Map());
      }
      const cards = approvals.get(t);
      // Sent again as it was: the card stands. With anything else under its id it is another request.
      const known = cards.get(m.id);
      if (known && (elsewhere ? known.elsewhere : same(known.message, m))) return;
      if (typeof m.id !== "string" && !Number.isSafeInteger(m.id)) return;
      if (String(m.id).length > 256) return stopOnOverflow();
      let count = 0;
      for (const group of approvals.values()) count += group.size;
      if (count >= MAX_PENDING) return stopOnOverflow();
      // Of a question answered elsewhere only the thread is kept: its form can be large and is never drawn.
      cards.set(m.id, elsewhere || oversized ? { message: { id: m.id, method: m.method, params: { threadId: t } }, elsewhere, oversized }
        : { message: m, sending: false, note: "" });
      notify("approval", t);
      if (t === thread) renderApprovals();
      else say($("route"), (elsewhere ? "A question" : "An approval") + " is waiting in another session.");
    } else if (m.method === "turn/started" && m.params) {
      if (followed.size < MAX_ENDED) followed.add(m.params.turn?.id);
    } else if (m.method === "turn/completed" && m.params) {
      // A message cut for its size keeps the turn's id as `turnId` (sync_live.rs).
      const t = threadOf(m), turn = m.params.turn?.id ?? m.params.turnId;
      if (finished.size >= MAX_THREADS) finished.delete(finished.keys().next().value);
      if (typeof turn === "string") finished.set(turnKey(t, turn), Date.now());
      if (m.params.turn?.status !== "interrupted") notify("turn", t);
    } else if (m.method === "item/agentMessage/delta" && m.params) {
      const t = threadOf(m);
      if (!t || typeof t !== "string" || t.length > 256) return;
      if (!logs.has(t) && logs.size >= MAX_THREADS) return stopOnOverflow();
      // A long session keeps the end of its log, never half a character at the cut.
      const log = (logs.get(t) || "") + (m.params.delta || "");
      logs.set(t, log.length > MAX_LOG ? log.slice(-MAX_LOG).replace(/^[\uDC00-\uDFFF]/, "") : log);
      if (t === thread) $("log").textContent = logs.get(t);
    }
  }
  function stopOnOverflow() {
    stopped = "Session limit reached. Reload to reconnect.";
    if (ws) ws.close();
    say($("route"), stopped);
  }
  function connect() {
    return new Promise((resolve, reject) => {
      const scheme = location.protocol === "https:" ? "wss:" : "ws:";
      const url = scheme + "//" + location.host + "/ws";
      ws = csrf === null ? new WebSocket(url) : new WebSocket(url, ["ragon-csrf." + csrf]);
      ws.onerror = () => reject(new Error("no connection"));
      ws.onclose = () => {
        ws = connection = null;
        stopped ||= "Disconnected: pending approvals are still waiting; reload to answer them.";
        reject(new Error("disconnected"));
        for (const [, w] of waiting) w.reject(new Error("disconnected"));
        waiting.clear();
        for (const w of pending.values()) w.reject(new Error("disconnected"));
        pending.clear();
        say($("route"), stopped);
      };
      ws.onmessage = (event) => {
        if (stopped) return;
        if (typeof event.data !== "string" || event.data.length > MAX_FRAME) return stopOnOverflow();
        let f; try { f = JSON.parse(event.data); } catch (_) { return; }
        if (f.answer !== undefined && waiting.has(f.answer)) {
          const w = waiting.get(f.answer); waiting.delete(f.answer);
          f.error ? w.reject(new Error(f.error)) : w.resolve(f.result);
        } else if (f.event && f.event.channel === "work://message") {
          onMessage(f.event.payload || {});
        } else if (f.event && f.event.channel === "work://exit" && host !== null) {
          stopped = "The linked computer is not connected any more. Reload to try again.";
          ws.close();
        }
      };
      ws.onopen = async () => {
        try {
          // `bounded`: the relay cuts a live event to what this page takes, as it always does for a linked computer.
          await call(host === null ? { type: "work/start", bounded: true } : { type: "work/start", host });
          await send("initialize", { clientInfo: { name: "ragon-phone", title: "Ragon phone page", version: "1" },
            // Without it the app-server leaves `additionalPermissions` out of what it asks.
            capabilities: { experimentalApi: true } });
          await call({ type: "work/send", message: { method: "initialized" } });
          resolve();
        } catch (e) { reject(e); }
      };
    });
  }
  async function ready() {
    if (stopped) throw new Error(stopped);
    if (!connection) connection = connect();
    await connection;
  }

  function renderApprovals() {
    $("approvals").textContent = "";
    for (const entry of (approvals.get(thread) || new Map()).values()) showApproval(entry);
  }

  function showApproval(entry) {
    const message = entry.message, t = threadOf(message);
    const box = document.createElement("div"); box.className = "card";
    const what = document.createElement("div");
    if (entry.elsewhere || entry.oversized) {
      say(what, entry.oversized
        ? "This approval is too large to display here. Answer it in the Ragon app or the terminal."
        : "This session waits for an answer that this page cannot give. Answer it in the Ragon app or the terminal.");
      box.append(what); $("approvals").append(box);
      return;
    }
    const p = message.params || {}, file = message.method === "item/fileChange/requestApproval";
    // What the card is drawn with is what its buttons answer for, and goes with the answer.
    const seen = seenOf(message.id), item = askedOf(seen), scope = approvalScope(message.method, p, item);
    const may = (decision) => decision === "decline" || (seen !== null && same(seen.params, p) && mayAnswer(message.method, p, item, decision));
    what.className = "ask";
    say(what, scope.command || (file ? "Change these files?" : isObject(p.networkApprovalContext) ? "Reach this host?" : "Run a command?"));
    const lines = [...(file && item.files.length ? [["Files", item.files.join("\n")]] : []), ...(scope.reason ? [["Why", scope.reason]] : []), ...scope.lines];
    for (const [label, value] of lines) {
      const row = document.createElement("div");
      say(row, label + ": " + value); what.append(row);
    }
    if (item.state) {
      const row = document.createElement("div");
      say(row, CLOSED[item.state]); what.append(row);
    }
    if (!may("accept") && (scope.unshown.length || !item.state)) {
      const row = document.createElement("div");
      say(row, (scope.unshown.length ? "This request asks for something this page cannot show (" + scope.unshown.join(", ") + ")." : "This request cannot be approved from this page.") +
        " Answer it in the Ragon app or the terminal.");
      what.append(row);
    }
    const yes = document.createElement("button"); say(yes, "Approve");
    const no = document.createElement("button"); say(no, "Decline"); no.className = "no";
    const note = document.createElement("div"); note.className = "note";
    // The card stays until the node confirmed the answer; a refusal or a dropped connection is shown on it.
    yes.disabled = no.disabled = entry.sending;
    say(note, entry.note);
    const answer = async (decision) => {
      if (thread !== t || approvals.get(t)?.get(message.id) !== entry || entry.sending || !may(decision)) return;
      if (decision !== "decline" && !same(seenOf(message.id), seen)) return;
      // Its turn is over: nothing waits for this answer, and the card goes.
      if (!seenOf(message.id)) {
        const cards = approvals.get(t);
        cards.delete(message.id);
        if (!cards.size) approvals.delete(t);
        return renderApprovals();
      }
      entry.sending = true; entry.note = "Sending...";
      renderApprovals();
      try {
        if (!ws) throw new Error("disconnected");
        await call({ type: "work/send", message: { id: message.id, result: { decision }, seen } });
        const cards = approvals.get(t);
        if (cards?.get(message.id) === entry) {
          cards.delete(message.id);
          if (!cards.size) approvals.delete(t);
        }
      } catch (e) {
        entry.sending = false;
        entry.note = "Not sent: " + (e.message || "refused") + ". The approval is still waiting.";
      }
      if (thread === t) renderApprovals();
    };
    yes.onclick = () => answer("accept"); no.onclick = () => answer("decline");
    box.append(what, ...(may("accept") ? [yes] : []), no, note); $("approvals").append(box);
  }

  async function sessions() {
    await ready();
    const out = await send("thread/list", { limit: 30 });
    const list = $("sessions"); list.textContent = "";
    if (!Array.isArray(out.data) || out.data.length > 30) return stopOnOverflow();
    for (const t of out.data) {
      const b = document.createElement("button");
      say(b, (t.preview || t.id || "session").slice(0, 80));
      names.set(t.id, b.textContent);
      b.onclick = () => attach(t.id, b.textContent);
      list.append(b);
    }
  }
  async function attach(id, name) {
    await ready();
    // Only the newest turn, for what an approval that waits is about: a whole history can be more than one message may be.
    const opened = await send("thread/resume", { threadId: id, excludeTurns: true, initialTurnsPage: { limit: 1, sortDirection: "desc", itemsView: "full" } }, true);
    thread = id; $("open").hidden = false; say($("title"), name);
    past = opened?.thread?.turns?.length ? { text: "", cursor: null, more: true, loading: false, failed: "" } : null;
    showPast();
    say($("log"), logs.get(id) || ""); renderApprovals();
  }
  function showPast() {
    $("past").hidden = !past;
    if (!past) return say($("older"), "");
    const full = past.text.length >= MAX_LOG;
    say($("older"), past.text);
    say($("pastnote"), !past.more ? "" : "Older messages are not shown." +
      (full ? " Read them in the Ragon app or the terminal." : past.failed && " They could not be loaded: " + past.failed));
    $("loadolder").hidden = !past.more || full;
    $("loadolder").disabled = past.loading;
  }
  async function loadOlder() {
    const of = past;
    if (!of || of.loading) return;
    of.loading = true; of.failed = "";
    showPast();
    try {
      const out = await send("thread/turns/list", { threadId: thread, limit: 5, sortDirection: "desc", itemsView: "summary", ...(of.cursor === null ? {} : { cursor: of.cursor }) }, true);
      if (!Array.isArray(out?.data)) throw new Error("the answer cannot be read");
      for (const turn of out.data) {
        const said = (turn.items || []).filter((item) => item.type === "userMessage" || !followed.has(turn.id));
        of.text = said.map((item) => (item.type === "userMessage" ? "You: " : "Ragon: ") + item.text + (item.cut ? " … (cut)" : "") + "\n\n").join("") + of.text;
      }
      of.cursor = typeof out.nextCursor === "string" ? out.nextCursor : null;
      of.more = of.cursor !== null;
    } catch (e) { of.failed = e.message || "refused"; }
    of.loading = false;
    if (past === of) showPast();
  }
  async function speak() {
    const text = $("say").value.trim();
    if (!thread || !text) return;
    await send("turn/start", { threadId: thread, input: [{ type: "text", text }] });
    $("say").value = "";
  }
  async function jsonBody(response) {
    const reader = response.body.getReader(), bytes = new Uint8Array(MAX_FRAME);
    let size = 0;
    try {
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        if (value.byteLength > MAX_FRAME - size) {
          await reader.cancel();
          throw new Error("Response too large");
        }
        bytes.set(value, size);
        size += value.byteLength;
      }
    } finally { reader.releaseLock(); }
    return JSON.parse(new TextDecoder().decode(bytes.subarray(0, size)));
  }

  // A body that is not JSON is `empty`; one that is too large is an error, never read on.
  async function jsonOr(response, empty) {
    try { return await jsonBody(response); } catch (e) { if (e instanceof SyntaxError) return empty; throw e; }
  }

  async function task() {
    const body = { environment_id: $("env").value.trim(), branch: $("branch").value.trim() || "main", prompt: $("prompt").value };
    const r = await fetch("/api/phone/cloud-task", { method: "POST", headers: signed({ "content-type": "application/json" }), body: JSON.stringify(body) });
    const j = await jsonOr(r, {});
    if (!r.ok || j?.error != null) {
      const why = typeof j?.error === "string" ? j.error : j?.error?.message;
      say($("taskout"), (r.status === 429 ? "Too many tasks. " : "") + (why || "Refused"));
      return;
    }
    const valid = (v) => typeof v === "string" && /^[A-Za-z0-9._:-]{1,200}$/.test(v);
    const id = valid(j?.task?.id) ? j.task.id : j?.id;
    say($("taskout"), valid(id) ? "Started: " + id : "The primary's answer had no task id.");
  }
  async function start() {
    const r = await fetch("/api/phone/route");
    if (!r.ok) { say($("route"), "Sign in first."); return; }
    const j = await jsonOr(r, null);
    if (!["lan", "overlay", "internet"].includes(j?.route)) {
      say($("route"), "Cannot determine the connection route.");
      return;
    }
    say($("route"), "Connected by " + j.route);
    // The internet route shows the risk sentence the node sends and nothing opens without it.
    if (j.route === "internet") {
      if (typeof j.risk !== "string" || !j.risk.trim()) { say($("route"), "The internet route cannot be used: no risk notice."); return; }
      say($("risk"), j.risk);
      $("risk").hidden = false;
      const given = await fetch("/auth/csrf", { cache: "no-store" });
      const value = given.ok ? (await jsonOr(given, null))?.csrf : null;
      if (typeof value === "string" && value) csrf = value;
    }
    $("refresh").onclick = () => sessions().catch((e) => say($("route"), e.message));
    $("loadolder").onclick = loadOlder;
    $("send").onclick = () => speak().catch((e) => say($("route"), e.message));
    $("task").onclick = () => task().catch((e) => say($("taskout"), e.message));
    // A tap after the page was closed opens it with the computer and the thread in the address.
    const tapped = j.notifications === true ? address() : null;
    if (tapped && tapped.host !== null) {
      if (localStorage.getItem(NOTIFY_KEY) === "on" && await mayOpen(tapped.host)) {
        host = tapped.host;
        say($("route"), "Connected by " + j.route + ", on a linked computer");
        $("back").hidden = false;
        $("back").onclick = () => { location.hash = ""; location.reload(); };
      } else {
        location.hash = "";
        say($("route"), "That session cannot be opened from this device now.");
      }
    }
    sessions().catch((e) => say($("route"), e.message));
    if (j.notifications === true) {
      notifications();
      if (tapped && tapped.host === host) open(tapped.thread, host);
    }
  }
  start().catch((e) => say($("route"), e.message));
})();
