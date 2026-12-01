"use strict";
// Install box: system tabs, node or client role, copy. Without this script every variant stays visible.
(function () {
  var box = document.getElementById("install");
  if (!box) { return; }
  var q = function (s, r) { return Array.prototype.slice.call((r || box).querySelectorAll(s)); };
  var tabs = q(".install-tabs button"), roleBtns = q(".install-role"), vars = q(".install-variant");
  var roles = box.querySelector(".install-roles");
  var os = "linux", role = "node";

  function pick(o, r, quiet) {
    os = o; role = o === "linux" ? r : "client";
    var id = "";
    vars.forEach(function (v) {
      var on = v.getAttribute("data-os") === os && (os !== "linux" || v.getAttribute("data-role") === role);
      v.hidden = !on;
      if (on) { id = v.id; }
      v.querySelector(".install-status").textContent = "";
    });
    tabs.forEach(function (t) {
      var on = t.getAttribute("data-os") === os;
      t.setAttribute("aria-selected", on);
      t.tabIndex = on ? 0 : -1;
      if (on) { t.setAttribute("aria-controls", id); }
    });
    roles.hidden = os !== "linux";
    roleBtns.forEach(function (b) { b.setAttribute("aria-pressed", b.getAttribute("data-role") === role); });
    if (!quiet) { try { history.replaceState(null, "", "#" + id); } catch (e) { /* not saved */ } }
  }

  box.querySelector(".install-tabs").hidden = false;
  tabs.forEach(function (t, i) {
    t.addEventListener("click", function () { pick(t.getAttribute("data-os"), role); });
    t.addEventListener("keydown", function (e) {
      var s = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
      if (!s) { return; }
      if (document.documentElement.dir === "rtl") { s = -s; }
      var n = tabs[(i + s + tabs.length) % tabs.length];
      n.focus();
      pick(n.getAttribute("data-os"), role);
      e.preventDefault();
    });
  });
  roleBtns.forEach(function (b) { b.addEventListener("click", function () { pick("linux", b.getAttribute("data-role")); }); });

  q(".install-copy").forEach(function (b) {
    b.addEventListener("click", function () {
      var v = b.closest(".install-variant"), st = v.querySelector(".install-status"), c = v.querySelector("code");
      var ok = function () { st.textContent = box.getAttribute("data-done"); };
      var no = function () {
        var r = document.createRange(), s = getSelection(), done = false;
        r.selectNodeContents(c); s.removeAllRanges(); s.addRange(r);
        try { done = document.execCommand("copy"); } catch (e) { /* none */ }
        if (done) { ok(); } else { st.textContent = box.getAttribute("data-failed"); }
      };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(b.getAttribute("data-copy")).then(ok, no);
      } else { no(); }
    });
  });

  var h = vars.filter(function (v) { return v.id === location.hash.slice(1); })[0];
  var ua = ((navigator.userAgentData && navigator.userAgentData.platform) || "") + " " + navigator.userAgent;
  if (h) { pick(h.getAttribute("data-os"), h.getAttribute("data-role"), true); }
  else { pick(/iPhone|iPad|Android/i.test(ua) ? "linux" : /Win/i.test(ua) ? "windows" : /Mac/i.test(ua) ? "macos" : "linux", "node", true); }
})();
