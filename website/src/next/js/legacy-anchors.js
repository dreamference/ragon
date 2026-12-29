// Old install links (/#install, /#install-macos, ...) now open the install page in the docs.
(function () {
  "use strict";
  var MAP = {
    "#install": "",
    "#install-linux-node": "#install-node",
    "#install-linux-client": "#install-linux",
    "#install-macos": "#install-macos",
    "#install-windows": "#install-windows"
  };
  var hash = window.location.hash;
  if (Object.prototype.hasOwnProperty.call(MAP, hash)) {
    window.location.replace("/docs/get-started/installation/" + (window.location.search || "") + MAP[hash]);
  }
})();
