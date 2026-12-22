// Sections that moved to another page keep their old links: an address such as
// night-shift/#troubleshooting, redirected to night-shift/overview/, is sent on to
// the page that now holds that section. Keys are page paths below the site root.
(function () {
  var moved = {
  "": {
    "desktop-app": "apps/desktop/use/",
    "quick-start": "#quick-links",
    "ragon": "#introduction",
    "terminal-agent": "terminal/overview/",
    "web-ui": "apps/web/"
  },
  "apps/desktop/use/": {
    "from-a-zip-or-an-unpacked-folder-linux": "apps/desktop/install/#from-a-zip-or-an-unpacked-folder-linux",
    "install-and-run": "apps/desktop/install/#install-and-run",
    "on-a-mac-preview": "apps/desktop/install/#on-a-mac-preview",
    "on-windows-preview": "apps/desktop/install/#on-windows-preview",
    "other-ways-to-install": "apps/desktop/install/#other-ways-to-install"
  },
  "apps/messengers/overview/": {
    "discord": "apps/messengers/discord/#discord",
    "matrix-over-tailscale": "apps/messengers/matrix/#matrix-over-tailscale",
    "signal-in-note-to-self": "apps/messengers/signal/#signal-in-note-to-self",
    "telegram": "apps/messengers/telegram/#telegram",
    "work-on-a-repository-from-your-phone": "apps/messengers/telegram/#work-on-a-repository-from-your-phone"
  },
  "get-started/installation/": {
    "get-started": "get-started/installation/",
    "what-you-need": "get-started/installation/#prerequisites"
  },
  "models/overview/": {
    "changing-models": "models/changing-models/#changing-models"
  },
  "night-shift/overview/": {
    "bring-a-result-back": "night-shift/morning-report/#bring-a-result-back",
    "let-it-fill-its-own-queue": "night-shift/queue-tasks/#let-it-fill-its-own-queue",
    "queue-a-task": "night-shift/queue-tasks/#queue-a-task",
    "repeating-tasks": "night-shift/queue-tasks/#repeating-tasks",
    "the-chooser-in-words": "night-shift/morning-report/#the-chooser-in-words",
    "the-morning-report": "night-shift/morning-report/#the-morning-report",
    "tidying-up": "night-shift/manage/#tidying-up",
    "troubleshooting": "night-shift/manage/#troubleshooting"
  },
  "terminal/overview/": {
    "a-second-gb10": "nodes/connect/#a-second-dgx-spark",
    "commands-and-flags": "terminal/commands/#commands-and-flags",
    "debugging": "terminal/troubleshooting/#read-session-logs",
    "restarting-a-hung-node": "nodes/connect/#restarting-a-hung-node",
    "setting-up-a-node-from-far-away": "nodes/connect/#setting-up-a-node-from-far-away",
    "skills": "extend/skills/#skills",
    "using-a-gb10-from-another-computer": "nodes/connect/#using-a-gb10-from-another-computer"
  }
};
  var hash = decodeURIComponent(window.location.hash.slice(1));
  if (!hash || document.getElementById(hash)) return;
  var config = document.getElementById("__config");
  var base = config ? JSON.parse(config.textContent).base : ".";
  var root = new URL(base + "/", window.location.href).pathname;
  var page = window.location.pathname.slice(root.length).replace(/index\.html$/, "");
  var target = (moved[page] || {})[hash];
  if (target) window.location.replace(root + target);
})();
