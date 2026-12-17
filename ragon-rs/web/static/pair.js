// Submits the pairing form through a same-origin fetch so the browser sends a concrete Origin
// header even though GET /pair is served with Referrer-Policy: no-referrer (PW-33).
(function () {
  "use strict";
  var $ = function (id) { return document.getElementById(id); };
  var form = document.querySelector('form[action="/pair"]');
  if (!form) return;

  function say(text) {
    var box = $("message");
    if (!box) return;
    box.textContent = text || "";
    box.hidden = !text;
  }

  function readError(response, text) {
    var type = (response.headers.get("Content-Type") || "").toLowerCase();
    if (type.indexOf("text/html") !== -1 && typeof DOMParser !== "undefined") {
      var doc = new DOMParser().parseFromString(text, "text/html");
      var err = doc.querySelector(".error");
      if (err && err.textContent && err.textContent.trim()) return err.textContent.trim();
    }
    var plain = (text || "").trim();
    if (plain && type.indexOf("text/plain") !== -1) return plain;
    return "That code is wrong or has expired. Run `ragon web pair` for a new one.";
  }

  form.addEventListener("submit", function (event) {
    event.preventDefault();
    var codeInput = $("code");
    var nameInput = $("name");
    var button = form.querySelector('button[type="submit"]');
    var body = new URLSearchParams();
    body.set("code", codeInput ? codeInput.value : "");
    body.set("name", nameInput ? nameInput.value : "");
    if (button) button.disabled = true;
    say("");
    fetch("/pair", {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: body.toString(),
      credentials: "same-origin"
    })
      .then(function (response) {
        if (response.ok) {
          var target = "/";
          if (response.redirected && response.url) {
            try {
              var parsed = new URL(response.url, location.origin);
              if (parsed.origin === location.origin) target = parsed.pathname + parsed.search;
            } catch (e) {
              target = "/";
            }
          }
          location.assign(target);
          return;
        }
        return response.text().then(function (text) {
          say(readError(response, text));
          if (button) button.disabled = false;
        });
      })
      .catch(function () {
        say("Could not reach Ragon. Check your connection and try again.");
        if (button) button.disabled = false;
      });
  });
})();
