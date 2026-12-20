// Submits the pairing form through a same-origin fetch so the browser sends a concrete Origin
// header under Referrer-Policy: no-referrer (PW-33), making the titled invalid/expired-code
// result reachable in real browsers without changing origin/referrer checks.
(function () {
  "use strict";
  var I18N = {};
  try {
    var block = document.getElementById && document.getElementById("ragon-i18n");
    I18N = JSON.parse((block && block.textContent) || "{}");
  } catch (e) { I18N = {}; }
  var t = function (key, english) { return I18N[key] || english; };
  var TEXT = {
    headingRejected: t("access.js.pairHeadingRejected", "Pairing code not accepted"),
    codeRejected: t("access.js.pairCodeRejected", "That pairing code was not accepted. Check the eight digits, or run `ragon web pair` for a new one."),
    unreachable: t("access.js.unreachable", "Could not reach Ragon. Check your connection and try again.")
  };
  var $ = function (id) { return document.getElementById(id); };
  var form = document.querySelector ? document.querySelector('form[action="/pair"]') : null;
  if (!form) return;

  function say(text) {
    var box = $("message");
    if (!box) return;
    box.textContent = text || "";
    box.hidden = !text;
  }

  function setHeading(heading, fullTitle) {
    var h1 = document.querySelector ? document.querySelector("h1") : null;
    if (h1 && heading) h1.textContent = heading;
    if (fullTitle) {
      document.title = fullTitle;
    } else if (heading) {
      document.title = heading + " - Ragon";
    }
  }

  function decodeEntities(raw) {
    return raw
      .replace(/&quot;/g, '"')
      .replace(/&gt;/g, ">")
      .replace(/&lt;/g, "<")
      .replace(/&amp;/g, "&");
  }

  function extractTag(html, tag) {
    var re = new RegExp("<" + tag + "\\b[^>]*>([\\s\\S]*?)<\\/" + tag + ">", "i");
    var m = re.exec(html);
    return m ? decodeEntities(m[1].replace(/<[^>]+>/g, "").trim()) : "";
  }

  function extractError(html) {
    var m = /<p\b[^>]*class="[^"]*\berror\b[^"]*"[^>]*>([\s\S]*?)<\/p>/i.exec(html);
    return m ? decodeEntities(m[1].replace(/<[^>]+>/g, "").trim()) : "";
  }

  function parseOutcome(response, bodyText) {
    var type = ((response.headers && response.headers.get && response.headers.get("Content-Type")) || "").toLowerCase();
    if (type.indexOf("text/html") !== -1) {
      if (typeof DOMParser !== "undefined") {
        var doc = new DOMParser().parseFromString(bodyText, "text/html");
        var errNode = doc.querySelector(".error");
        var h1Node = doc.querySelector("h1");
        return {
          title: (doc.title || "").trim(),
          heading: h1Node && h1Node.textContent ? h1Node.textContent.trim() : "",
          message: errNode && errNode.textContent && errNode.textContent.trim() ? errNode.textContent.trim() : TEXT.codeRejected
        };
      }
      var errText = extractError(bodyText);
      return {
        title: extractTag(bodyText, "title"),
        heading: extractTag(bodyText, "h1"),
        message: errText || TEXT.codeRejected
      };
    }
    var plain = (bodyText || "").trim();
    if (plain && type.indexOf("text/plain") !== -1) {
      return { title: "", heading: TEXT.headingRejected, message: plain };
    }
    return { title: "", heading: TEXT.headingRejected, message: TEXT.codeRejected };
  }

  form.addEventListener("submit", function (event) {
    event.preventDefault();
    var codeInput = $("code");
    var nameInput = $("name");
    var button = form.querySelector ? form.querySelector('button[type="submit"]') : null;
    var body = new URLSearchParams();
    body.set("code", codeInput ? codeInput.value : "");
    body.set("name", nameInput ? nameInput.value : "");
    if (button) button.disabled = true;
    say("");
    fetch("/pair", {
      method: "POST",
      headers: {
        "Content-Type": "application/x-www-form-urlencoded",
        "Accept": "text/html"
      },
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
          return null;
        }
        return response.text().then(function (text) {
          var outcome = parseOutcome(response, text);
          setHeading(outcome.heading, outcome.title);
          say(outcome.message);
          if (button) button.disabled = false;
        });
      })
      .catch(function () {
        say(TEXT.unreachable);
        if (button) button.disabled = false;
      });
  });
})();
