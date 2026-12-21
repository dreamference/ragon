// The internet sign-in page and sign-out page of the public listener (public_signin.rs). The page
// posts the pair as JSON to /auth/login; the node keeps the tokens and sets only a session cookie.
// Every failure reads the same: the answer does not say which part was wrong (PW-44).
"use strict";
(function () {
  const status = document.getElementById("status");
  const submit = document.getElementById("submit");
  const say = (text) => { status.textContent = text; };

  const signin = document.getElementById("signin");
  if (signin) {
    signin.addEventListener("submit", async (event) => {
      event.preventDefault();
      submit.disabled = true;
      say("");
      const pair = {
        username: document.getElementById("username").value,
        password: document.getElementById("password").value,
      };
      try {
        const answer = await fetch("/auth/login", {
          method: "POST",
          credentials: "same-origin",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(pair),
        });
        if (answer.ok) {
          window.location.replace("/");
          return;
        }
        say(answer.status === 429 ? "Too many attempts. Try again later." : "Sign-in failed. Check the username and password.");
      } catch (error) {
        say("The node did not answer. Try again.");
      }
      document.getElementById("password").value = "";
      submit.disabled = false;
    });
  }

  const signout = document.getElementById("signout");
  if (signout) {
    signout.addEventListener("submit", async (event) => {
      event.preventDefault();
      submit.disabled = true;
      try {
        const token = await fetch("/auth/csrf", { credentials: "same-origin" });
        if (token.ok) {
          const { csrf } = await token.json();
          await fetch("/auth/logout", { method: "POST", credentials: "same-origin", headers: { "x-ragon-csrf": csrf } });
        }
      } catch (error) {
        // The session may already be over; the sign-in page is shown either way.
      }
      window.location.replace("/auth/signin");
    });
  }
})();
