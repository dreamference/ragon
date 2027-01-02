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
    const password = document.getElementById("password");
    password.required = false;
    signin.addEventListener("submit", async (event) => {
      event.preventDefault();
      const pair = {
        username: document.getElementById("username").value,
        password: password.value,
      };
      if (!pair.password) {
        say(document.getElementById("remote-empty-password").textContent);
        return;
      }
      submit.disabled = true;
      say("");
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
      password.value = "";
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
        if (token.status === 401) {
          // No session to end: the sign-in page is the right place.
          window.location.replace("/auth/signin");
          return;
        }
        if (!token.ok) {
          say("Could not sign out. Try again.");
          submit.disabled = false;
          return;
        }
        const { csrf } = await token.json();
        const answer = await fetch("/auth/logout", { method: "POST", credentials: "same-origin", headers: { "x-ragon-csrf": csrf } });
        if (answer.ok) {
          window.location.replace("/auth/signin");
          return;
        }
        // A refused sign-out leaves the session alive: keep the page and say so.
        say(answer.status === 429 ? "Too many attempts. Try again later." : "Could not sign out. Try again.");
      } catch (error) {
        say("The node did not answer. Try again.");
      }
      submit.disabled = false;
    });
  }
})();
