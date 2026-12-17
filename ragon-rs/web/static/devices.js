// Submits the owner forms on /devices through a same-origin fetch so the browser sends a concrete
// Origin header under Referrer-Policy: no-referrer (PW-33), without loosening guard() or reloading
// away one-time pairing and phone setup codes.
(function () {
  "use strict";
  var I18N = {};
  try {
    var block = document.getElementById && document.getElementById("ragon-i18n");
    I18N = JSON.parse((block && block.textContent) || "{}");
  } catch (e) { I18N = {}; }
  var t = function (key, english) { return I18N[key] || english; };
  var TEXT = {
    failed: t("access.js.requestFailedPlain", "Request failed."),
    unreachable: t("access.js.unreachable", "Could not reach Ragon. Check your connection and try again.")
  };
  var ALLOWED = {
    "/devices/pair": true,
    "/devices/phone": true,
    "/devices/scope": true,
    "/devices/revoke": true
  };
  var $ = function (id) { return document.getElementById(id); };

  function say(text) {
    var box = $("devices-message");
    if (!box) return;
    box.textContent = text || "";
    box.hidden = !text;
  }

  function resolveActionPath(form) {
    var raw = form.getAttribute ? (form.getAttribute("action") || "") : (form.action || "");
    if (!raw) return "";
    try {
      var parsed = new URL(raw, location.origin);
      if (parsed.origin !== location.origin) return "";
      return ALLOWED[parsed.pathname] ? parsed.pathname : "";
    } catch (e) {
      return ALLOWED[raw] ? raw : "";
    }
  }

  function encodeForm(form) {
    var params = new URLSearchParams();
    if (typeof FormData !== "undefined") {
      try {
        var data = new FormData(form);
        data.forEach(function (value, key) {
          if (typeof value === "string") params.append(key, value);
        });
        return params.toString();
      } catch (e) {
        // Fall through to input enumeration in minimal test environments.
      }
    }
    var inputs = form.querySelectorAll ? form.querySelectorAll("input[name]") : [];
    for (var i = 0; i < inputs.length; i++) {
      var input = inputs[i];
      if (!input.disabled && input.name) {
        params.append(input.name, input.value || "");
      }
    }
    return params.toString();
  }

  function replaceMainFromHtml(bodyText) {
    if (typeof DOMParser === "undefined") return false;
    var doc = new DOMParser().parseFromString(bodyText, "text/html");
    var nextMain = doc && doc.querySelector ? doc.querySelector("main") : null;
    var currentMain = document.querySelector ? document.querySelector("main") : null;
    if (!nextMain || !currentMain || !currentMain.parentNode) return false;
    var scripts = nextMain.querySelectorAll ? nextMain.querySelectorAll("script") : [];
    for (var i = 0; i < scripts.length; i++) {
      if (scripts[i].parentNode) scripts[i].parentNode.removeChild(scripts[i]);
    }
    var imported = document.importNode ? document.importNode(nextMain, true) : nextMain.cloneNode(true);
    currentMain.parentNode.replaceChild(imported, currentMain);
    if (doc.title && doc.title.trim()) {
      document.title = doc.title.trim();
    }
    return true;
  }

  function extractFallbackMessage(type, bodyText) {
    var plain = (bodyText || "").trim();
    if (plain && type.indexOf("text/plain") !== -1) return plain;
    return TEXT.failed;
  }

  function resetSubmitting(form, button) {
    if (form.dataset) delete form.dataset.submitting;
    if (button) button.disabled = false;
  }

  if (!document.addEventListener) return;

  document.addEventListener("submit", function (event) {
    var form = event && event.target;
    if (!form) return;
    var method = (form.getAttribute ? (form.getAttribute("method") || form.method || "") : (form.method || "")).toLowerCase();
    if (method !== "post") return;
    var actionPath = resolveActionPath(form);
    if (!actionPath) return;

    event.preventDefault();
    if (form.dataset && form.dataset.submitting === "1") return;
    if (form.dataset) form.dataset.submitting = "1";

    var button = form.querySelector ? form.querySelector('button[type="submit"]') : null;
    var body = encodeForm(form);
    if (button) button.disabled = true;
    say("");

    fetch(actionPath, {
      method: "POST",
      headers: {
        "Content-Type": "application/x-www-form-urlencoded",
        "Accept": "text/html"
      },
      body: body,
      credentials: "same-origin"
    })
      .then(function (response) {
        if (response.ok && response.redirected) {
          var target = "/devices";
          if (response.url) {
            try {
              var parsed = new URL(response.url, location.origin);
              if (parsed.origin === location.origin) {
                target = parsed.pathname + parsed.search;
              }
            } catch (e) {
              target = "/devices";
            }
          }
          location.assign(target);
          return null;
        }
        return response.text().then(function (text) {
          var type = ((response.headers && response.headers.get && response.headers.get("Content-Type")) || "").toLowerCase();
          if (type.indexOf("text/html") !== -1 && replaceMainFromHtml(text)) {
            return;
          }
          say(extractFallbackMessage(type, text));
          resetSubmitting(form, button);
        });
      })
      .catch(function () {
        say(TEXT.unreachable);
        resetSubmitting(form, button);
      });
  });
})();
