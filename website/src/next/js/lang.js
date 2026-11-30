// Language switch in the top bar. The select lists the twenty languages, each in its own script, and
// going to one of them opens /next/<code>/. On the root page (/next/) the page goes to the first browser
// language that the site has; when none matches, the page stays on the English root. The select shows
// the language of the page it is on.
(function () {
  "use strict";
  var select = document.querySelector(".top-lang");
  if (!select) {
    return;
  }
  var ROOT = /^\/next\/?(index\.html)?$/;
  var CURRENT = /^\/next\/([a-z]+)\//;
  var offered = {};
  Array.prototype.forEach.call(select.options, function (option) {
    offered[option.value] = true;
  });

  function hasLanguage(code) {
    return offered["/next/" + code + "/"] === true;
  }

  var path = window.location.pathname;
  if (ROOT.test(path)) {
    var tags = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || ""];
    for (var i = 0; i < tags.length; i++) {
      var primary = String(tags[i]).split("-")[0].toLowerCase();
      if (primary && hasLanguage(primary)) {
        window.location.replace("/next/" + primary + "/");
        return;
      }
    }
    return;
  }

  var match = CURRENT.exec(path);
  if (match && hasLanguage(match[1])) {
    select.value = "/next/" + match[1] + "/";
  }
  select.addEventListener("change", function () {
    window.location.href = select.value;
  });
})();
