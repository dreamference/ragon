// Consent gate for the optional cookie component, built only when WEBSITE_COOKIES=1.
// This build sets no cookie and shows no banner: the gate reports that cookies are not allowed.
(function () {
  "use strict";
  window.ragonConsent = Object.freeze({ cookiesAllowed: false });
})();
