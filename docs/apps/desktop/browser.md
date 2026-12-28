# Use a browser in Work

Ask Ragon to inspect a web page from a Work chat, or open a page yourself in the desktop app's preview tab.

![A Work chat with the preview tab open beside it, showing a page from a local development server.](../../assets/desktop/browser.png){ width="1280" height="800" loading="lazy" }

## Ask Ragon to inspect a page

Ragon's own browser use is on Linux and macOS only. On Windows you can still [open a preview yourself](#open-a-preview-yourself).

1. Open a [Work](use.md) chat on a computer with a supported Chromium-based browser.
2. Give Ragon the page and what you want checked. For example, “Open the documentation page I linked and tell me whether the mobile menu obscures the heading.”
3. If Ragon asks to open a site, check the address and approve it if you want the agent to proceed.

Browser tools are unavailable in air-gapped sessions. Your workspace's policy can also disable the tools.

## Let scheduled tasks read web pages

[Scheduled tasks](../../night-shift/scheduled-tasks.md) run while nobody is there to approve a site, so they
cannot use the browser unless you allow it. You can allow it on Linux and macOS only. Add this to `~/.ragon/config.toml`:

```toml
[features]
bridge_browser = true
```

If the file already has a `[features]` section, add only the second line to it. From its next run on, every
scheduled task may open public web pages and read them, in a separate browser that is not signed in as you. It
cannot act on a page: clicking, typing, downloads and other actions are refused, and so are sites that would
ask for your approval: names without a dot, names that end in `.internal` or `.local`, link-local addresses
(`169.254.…`, `fe80:…`), addresses from `100.64.0.0/10`, and the metadata addresses of cloud machines. Pages on
this computer, ordinary addresses of your local network such as `192.168.1.10`, and local files open without a
question. Opening a page can still change something on a badly built
site. While `/airgapped` is on, a scheduled task has no browser at all, and your workspace's policy can also keep
it off.

A task's result ends with **Browser actions denied**, a list of what was refused. If that list could not be read
completely, the run is marked failed, so a missing refusal is never taken for a clean run.

## Open a preview yourself

Where the desktop preview is available, open a **Preview** tab from the tab bar and enter the page's address. This is useful for checking a local web project beside the chat. Open **Settings › Browser** to manage the desktop preview's site settings.
