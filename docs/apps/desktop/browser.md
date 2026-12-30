# Use a browser in Work

Ask Ragon to inspect a web page from a Work chat, or open a page yourself in the desktop app's preview tab.

![A Work chat with the preview tab open beside it, showing a page from a local development server.](../../assets/desktop/browser.png){ width="1280" height="800" loading="lazy" }

## Ask Ragon to inspect a page

Ragon's own browser use is on Linux and macOS only. On Windows you can still [open a preview yourself](#open-a-preview-yourself).

1. Open a [Work](use.md) chat on a computer with a supported Chromium-based browser.
2. Give Ragon the page and what you want checked. For example, “Open the documentation page I linked and tell me whether the mobile menu obscures the heading.”
3. If Ragon asks to open a site, check the address and approve it if you want the agent to proceed.

Browser tools are unavailable in air-gapped sessions. Your workspace's policy can also disable the tools.

Run `ragon browser status` to see which browser Work will use. If the clean browser is missing:

- On macOS, install a supported Chromium-family browser such as Google Chrome in `/Applications`, then rerun `ragon browser status`.
- On a Linux node, run `ragon-admin browser install`.
- On a Linux client, install Chromium or another Chromium-family browser with your system's package manager.

A client session without a screen, such as an SSH session, uses the clean browser in headless mode.

### Card fields on a page

Ragon does not type into password, one-time-code or card fields, and it does not show their values. It finds a card
field by the mark the page gives it (an `autocomplete` value that starts with `cc-`, such as `cc-number`) or, when the
page gives none, by the field's label, name or id. A card field with no mark and with a label Ragon does not know,
for example “Your 16 digits”, is treated like any other text field: its value can appear in the chat. Do not ask
Ragon to work on a payment page you have already filled in.

### Close a browser nobody uses

Ragon normally leaves its browser open until the session ends. To have it closed after ten minutes without use, add
this to `~/.ragon/config.toml`:

```toml
[features]
browser_idle_close = true
```

It is off by default. In your own browser only the pages Ragon opened are closed. The next page you ask for opens a
browser again, and Ragon says that the earlier one was closed. The setting also limits memory on Linux: a separate
browser that Ragon starts may use about 2.5 GB, and Ragon does not start one when less than about 5 GB of memory is
free.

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
