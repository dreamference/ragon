// The "Ask Ragon" panel, loaded by assist-open.js on the first click. Text is only ever set with textContent; no cookie, no storage, no third party.
// Opened, it asks the service's health; when nothing answers in time it shows docs search and the address.
(function () {
  "use strict";
  var root = document.getElementById("assist");
  if (!root || !window.fetch || !window.AbortController) {
    return;
  }
  var WAIT_MS = 3000;
  var STALL_MS = 30000;
  var RECORD_MS = 30000;
  var endpoint = root.getAttribute("data-endpoint");
  var one = function (selector) { return root.querySelector(selector); };
  var say = function (name) { return one('[data-s="' + name + '"]').textContent; };
  var opener = one(".assist-open");
  var panel = one(".assist-panel");
  var log = one(".assist-log");
  var fallback = one(".assist-fallback");
  var lead = one(".assist-lead");
  var leadOpen = one(".assist-lead-open");
  var leadForm = one("#assist-lead-form");
  var status = one(".assist-status");
  var input = one("#assist-input");
  var mic = one(".assist-mic");
  var send = one(".assist-send");
  var turns = [];
  var busy = false;
  var recorder = null;

  function request(path, options, waitMs) {
    var control = new AbortController();
    var timer = setTimeout(function () { control.abort(); }, waitMs);
    options.signal = control.signal;
    options.credentials = "omit";
    return fetch(endpoint + path, options).then(function (response) {
      return { response: response, control: control, timer: timer };
    }, function (error) {
      clearTimeout(timer);
      throw error;
    });
  }

  function down(isDown) {
    fallback.hidden = !isDown;
  }

  function add(className, text) {
    var node = document.createElement("p");
    node.className = className;
    node.textContent = text;
    log.appendChild(node);
    node.scrollIntoView({ block: "nearest" });
    return node;
  }

  function label(node, who) {
    var span = document.createElement("span");
    span.className = "assist-hidden";
    span.textContent = who + ": ";
    node.insertBefore(span, node.firstChild);
  }

  function open(isOpen) {
    panel.hidden = !isOpen;
    opener.setAttribute("aria-expanded", isOpen ? "true" : "false");
    if (!isOpen) {
      stopRecording();
      opener.focus();
      return;
    }
    input.focus();
    request("/health", {}, WAIT_MS).then(function (got) {
      clearTimeout(got.timer);
      down(!got.response.ok);
    }, function () { down(true); });
  }

  function addSources(sources) {
    if (!sources || !sources.length) {
      return;
    }
    var node = add("assist-sources", say("sources"));
    sources.forEach(function (source) {
      if (typeof source.url !== "string" || !/^\/(?!\/)/.test(source.url)) {
        return;
      }
      var link = document.createElement("a");
      link.href = source.url;
      link.textContent = source.title;
      link.dir = "auto";
      node.appendChild(link);
    });
  }

  function ask(question) {
    var answer = "";
    var finished = false;
    busy = true;
    send.disabled = true;
    add("assist-turn-q", question);
    label(log.lastChild, say("you"));
    var node = add("assist-turn-a", "");
    node.setAttribute("aria-busy", "true");
    status.textContent = say("thinking");

    function end(text, note) {
      busy = false;
      send.disabled = false;
      node.removeAttribute("aria-busy");
      node.textContent = text;
      label(node, say("answer"));
      // The status region reads the whole answer once, not every piece as it streams.
      status.textContent = "";
      var spoken = document.createElement("span");
      spoken.className = "assist-hidden";
      spoken.textContent = note || text;
      status.appendChild(spoken);
    }

    function failed() {
      if (finished) {
        return;
      }
      finished = true;
      end(answer, "");
      if (!answer) {
        node.remove();
      }
      down(true);
    }

    function handle(event) {
      if (event.type === "queued") {
        status.textContent = say("queued");
      } else if (event.type === "delta") {
        answer += event.text;
        node.textContent = answer;
        node.scrollIntoView({ block: "nearest" });
      } else if (event.type === "done") {
        finished = true;
        var text = event.unknown ? say("unknown") : answer;
        end(text);
        if (event.unknown) {
          var mail = one('.assist-fallback a[href^="mailto:"]').cloneNode(true);
          node.appendChild(document.createTextNode(" "));
          node.appendChild(mail);
        }
        addSources(event.sources);
        turns.push({ q: question, a: text });
        turns = turns.slice(-6);
        if (!leadForm.getAttribute("data-sent")) {
          lead.hidden = false;
        }
      } else if (event.type === "error") {
        failed();
      }
    }

    var body = JSON.stringify({ question: question, lang: document.documentElement.lang });
    var options = { method: "POST", headers: { "Content-Type": "application/json" }, body: body };
    request("/ask", options, WAIT_MS).then(function (got) {
      clearTimeout(got.timer);
      if (got.response.status === 429) {
        finished = true;
        end(say("busy"));
        return;
      }
      if (!got.response.ok || !got.response.body) {
        failed();
        return;
      }
      down(false);
      var reader = got.response.body.getReader();
      var decoder = new TextDecoder();
      var buffered = "";
      var stall = 0;
      var read = function () {
        clearTimeout(stall);
        stall = setTimeout(function () { got.control.abort(); }, STALL_MS);
        return reader.read().then(function (part) {
          if (part.done) {
            clearTimeout(stall);
            failed();
            return;
          }
          buffered += decoder.decode(part.value, { stream: true });
          var events = buffered.split("\n\n");
          buffered = events.pop();
          events.forEach(function (raw) {
            if (raw.indexOf("data: ") === 0) {
              handle(JSON.parse(raw.slice(6)));
            }
          });
          return read();
        });
      };
      return read();
    }).catch(failed);
  }

  function stopRecording() {
    if (recorder && recorder.state === "recording") {
      recorder.stop();
    }
  }

  function transcribe(blob) {
    status.textContent = say("transcribing");
    var options = { method: "POST", headers: { "Content-Type": blob.type || "audio/webm" }, body: blob };
    request("/transcribe", options, STALL_MS).then(function (got) {
      return got.response.json().then(function (data) {
        clearTimeout(got.timer);
        if (!got.response.ok || !data.text) {
          throw new Error("no text");
        }
        status.textContent = "";
        // The visitor reads the words and sends them; speech is never sent as a question by itself.
        input.value = data.text.slice(0, input.maxLength);
        input.focus();
      });
    }).catch(function () { status.textContent = say("mic_failed"); });
  }

  function record() {
    if (!navigator.mediaDevices || !window.MediaRecorder) {
      status.textContent = say("mic_failed");
      return;
    }
    navigator.mediaDevices.getUserMedia({ audio: true }).then(function (stream) {
      var chunks = [];
      recorder = new MediaRecorder(stream);
      var timer = setTimeout(stopRecording, RECORD_MS);
      recorder.ondataavailable = function (event) { chunks.push(event.data); };
      recorder.onstop = function () {
        clearTimeout(timer);
        stream.getTracks().forEach(function (track) { track.stop(); });
        mic.setAttribute("aria-pressed", "false");
        transcribe(new Blob(chunks, { type: recorder.mimeType }));
      };
      recorder.start();
      mic.setAttribute("aria-pressed", "true");
      status.textContent = say("listening");
    }, function () { status.textContent = say("mic_failed"); });
  }

  opener.addEventListener("click", function () { open(panel.hidden); });
  open(true);
  one(".assist-close").addEventListener("click", function () { open(false); });
  panel.addEventListener("keydown", function (event) {
    if (event.key === "Escape") {
      event.preventDefault();
      open(false);
    }
  });
  one(".assist-ask").addEventListener("submit", function (event) {
    event.preventDefault();
    var question = input.value.trim();
    if (!question || busy) {
      return;
    }
    input.value = "";
    ask(question);
  });
  mic.addEventListener("click", function () {
    if (recorder && recorder.state === "recording") {
      stopRecording();
    } else {
      record();
    }
  });
  leadOpen.addEventListener("click", function () {
    leadForm.hidden = !leadForm.hidden;
    leadOpen.setAttribute("aria-expanded", leadForm.hidden ? "false" : "true");
    if (!leadForm.hidden) {
      one("#assist-email").focus();
    }
  });
  leadForm.addEventListener("submit", function (event) {
    event.preventDefault();
    var body = JSON.stringify({ email: one("#assist-email").value, turns: turns });
    var options = { method: "POST", headers: { "Content-Type": "application/json" }, body: body };
    request("/lead", options, WAIT_MS).then(function (got) {
      clearTimeout(got.timer);
      if (!got.response.ok) {
        throw new Error("refused");
      }
      leadForm.setAttribute("data-sent", "1");
      lead.hidden = true;
      status.textContent = say("lead_done");
      input.focus();
    }).catch(function () { status.textContent = say("lead_failed"); });
  });
})();
