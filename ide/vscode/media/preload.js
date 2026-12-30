// The webview's preload (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3). It gives the page the
// bridge desktop/ui/src/bridge.ts was written against, over the editor's postMessage:
//   page -> extension host   { ragonRequest: <id>, message }          (the host message)
//   extension host -> page   { ragonReply: <id>, result | error }     (the answer to one request)
//                            { channel, payload }                     (an event; bridge.ts reads it from the window)
// It opens no connection of its own: the page's CSP has no connect-src.
(function () {
  "use strict";
  // acquireVsCodeApi() may be called once per webview: this is the one call, and the page never needs the handle.
  var vscode = acquireVsCodeApi();
  var pending = new Map();
  var next = 1;

  window.ragonWindowType = "ide";

  window.electronBridge = {
    sendMessageFromView: function (message) {
      var id = next++;
      return new Promise(function (resolve, reject) {
        pending.set(id, { resolve: resolve, reject: reject });
        vscode.postMessage({ ragonRequest: id, message: message });
      });
    },
    // A dropped file has no path in a webview; the extension host resolves files it is told about.
    pathForFile: function () {
      return "";
    },
    openTarget: function () {
      return null;
    },
  };

  window.addEventListener("click", function (event) {
    if (event.target && event.target.id === "ragon-container-retry") {
      vscode.postMessage({ type: "container/retry" });
    }
  });

  window.addEventListener("message", function (event) {
    var data = event.data;
    if (!data || typeof data !== "object" || typeof data.ragonReply !== "number") return;
    var waiting = pending.get(data.ragonReply);
    if (!waiting) return;
    pending.delete(data.ragonReply);
    if (typeof data.error === "string") waiting.reject(new Error(data.error));
    else waiting.resolve(data.result === undefined ? null : data.result);
  });
})();
