// Consent gate for the optional cookie component, built only when WEBSITE_COOKIES=1.
// This build sets no cookie and shows no banner: the gate reports that cookies are not allowed.
// Order matters: the opt-out signals are read before any cookie write, and the guard comes first.
(function () {
  "use strict";
  var OPT_OUT_KEY = "front.optout";

  function storedOptOut() {
    try {
      return window.localStorage.getItem(OPT_OUT_KEY) === "1";
    } catch (error) {
      return false;
    }
  }

  // Guard: Global Privacy Control, Do Not Track or a stored opt-out means no cookie at all.
  function optedOut() {
    if (navigator.globalPrivacyControl === true) {
      return true;
    }
    if (navigator.doNotTrack === "1" || navigator.doNotTrack === "yes") {
      return true;
    }
    return storedOptOut();
  }

  // The opt-out stays until clearOptOut() removes it.
  function optOut() {
    try {
      window.localStorage.setItem(OPT_OUT_KEY, "1");
    } catch (error) {
      // Storage is blocked: nothing can be remembered, and no cookie is set either way.
    }
  }

  function clearOptOut() {
    try {
      window.localStorage.removeItem(OPT_OUT_KEY);
    } catch (error) {
      // Storage is blocked: there is no stored opt-out to clear.
    }
  }

  window.ragonConsent = Object.freeze({
    cookiesAllowed: false,
    isOptedOut: optedOut,
    optOut: optOut,
    clearOptOut: clearOptOut
  });
})();
