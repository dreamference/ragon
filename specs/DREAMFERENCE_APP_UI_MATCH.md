# Ragon desktop app: matching the Codex app's UI

*Draft, 2026-12-01, not built. Research and spec only; no product code changed. Companion to
[DREAMFERENCE_RAGON_DESKTOP_PARITY.md](./DREAMFERENCE_RAGON_DESKTOP_PARITY.md): that spec lists the
missing **features** (its §9.3 rows 13–40) and records the owner's decisions (its §9.5); this spec
lists where the features we already have **look, sit, are named or behave** differently from the
Codex app, and sets the target for each. Where a row here needs a feature that DESKTOP_PARITY already
lists, the row points there instead of repeating it.*

The owner, 2026-12-01: "the ui of our app does not match codex app ui". This spec answers that.

---

## 0. Sources and how sure each row is

**Theirs.** Two kinds of source, and nothing else:

- **C##: the owner's own captures** of the Codex app installed on our primary box (desktop app on
  Linux, Codex mode, captured 2026-12-01, about 80 windows). They are **private**: they show an
  account greeting, initials and chat titles. This spec cites them by number and describes only
  structure, placement, names of functions and shortcuts. No capture, path to one, or text from one
  beyond function names goes into the repository. The numbers used here:
  C02 home window · C10 product switch menu · C11 bell / activity view · C12 search · C13 "Choose
  project" popover · C14 "+" menu · C15 approval popover · C16 model picker · C17 effort picker ·
  C18 File menu · C19 Edit menu · C20 View menu · C21 Help menu · C22/C37/C39 avatar menu ·
  C30–C32 a vendor-only rail space · C33 Scheduled · C34 Customize · C36/C40 side panel ·
  C51–C92 Settings pages (C70 the Settings navigation, C74–C84 Plugins, C85 Hooks, C90 Git,
  C91 Worktrees, C92 Archived chats).
- **S#: the vendor's public Codex documentation** (the desktop-app pages, the commands and
  shortcuts reference, the changelog up to the 2026-11-23 app release). Paths below are relative to
  the documentation site; the job's private notes hold the full addresses.
  S1 `/docs/projects?surface=app` · S2 `/docs/reference/commands` (keyboard shortcuts) ·
  S3 `/docs/reference/troubleshooting` · S4 `/docs/quickstart?surface=app` ·
  S5 `/docs/notifications?surface=app` · S6 `/docs/automations?surface=app` ·
  S7 `/docs/integrated-terminal?surface=app` · S8 `/docs/changelog` ·
  S9 `/docs/code-review?surface=app` · S10 `/docs/reference/settings` ·
  S11 `/docs/artifacts-viewer?surface=app`.

**Ours.** The code on `origin/main` (d8819c61d) under `desktop/ui/src` and `desktop/electron/src`,
cited as `file:line`, and screenshots of every screen at 1440x900 and 1024x768, dark and light,
taken with the e2e stand-in data and the UI dev server (no build). Screenshots are cited by scenario
name (`O:work-empty`); the set lives in the job's scratch folder, not in the repository.

**How sure.**

- **Established**: seen in an owner capture, or stated in the vendor's documentation text.
- **Inferred**: only a vendor mockup or a screenshot from before the Codex app was merged into the
  vendor's general app (2026-07-09). Rows marked inferred say "confirm against a capture".
- **Not established**: neither. Such a row gets no requirement; it becomes a question or a
  capture to take (§9).

Requirements (§5) are written only for established rows. Later captures may amend this spec.

---

## 1. Principles

1. **A Codex user should not have to look for anything.** Same layout, same structure, same
   order, same names of functions, same keyboard shortcuts, same behaviour on the same click.
2. **We do not copy their artwork.** No icon files, logo, fonts, illustrations or copy text beyond
   function names. Our icons, colours, logo and wording of descriptions stay ours.
3. **Ragon-only features stay** (air-gapped switch, Night Shift, nodes, messengers, Ask) and sit
   where they disturb the match least: inside a place Codex already has (Settings, a menu, a status
   popover), never as a new permanent element on a screen Codex keeps empty.
4. **No dead ends.** Every screen in which a Codex user would type has a composer. A missing
   prerequisite (no folder, no model, no node) is said in the composer's row with a button that
   fixes it, never by taking the composer away.
5. **Names follow Codex's current names** ("chat", "Scheduled", "Customize", "Ask for approval"),
   not the older ones we copied from earlier builds ("thread", "Automations").
6. **Behaviour before pixels.** Stage order (§7) is what a Codex user notices first, not what is
   easiest.

---

## 2. What a Codex user sees first (summary)

Opening our app at 1440x900 beside Codex (C02 vs `O:work-empty`), the first differences are:

1. Work with nothing selected shows **no composer**, only a sentence (Codex: a heading and a
   composer, always). Same with a project that has no folder (the owner's finding).
2. A **row of status chips** across the top (working count, node, signed-in name, air-gapped), which
   wraps to two rows at 1440 (Codex: the top is almost empty).
3. **Ask / Work** tabs at the top of the sidebar and a "/path/to/project" text field (Codex: a
   product switch "Codex ▾" with a bell and a search icon; no path field anywhere).
4. **No icon rail** at the far left (Codex: Home, Scheduled, Customize, More, code review; avatar at
   the bottom).
5. Composer differences: no project / location row above the box, a paperclip instead of "+",
   "Workspace" instead of "Ask for approval", the effort inside the model chip.
6. "thread" everywhere (Codex: "chat").
7. Settings is a modal (Codex: a full page with its own navigation and search).

---

## 3. Difference table

Columns: **#** · **screen** · **element** · **theirs** (source) · **ours** (source) · **kind**
(missing / different: place, name, order, shape, behaviour / extra) · **how sure** · **what users
trip over** · **size** (S < 1 day, M 1–3 days, L > 3 days).

| # | screen | element | theirs | ours | kind | how sure | what users trip over | size |
|---|---|---|---|---|---|---|---|---|
| D1 | Home / new chat | composer when nothing is selected | Heading "What should we build?" centred, composer under it, always present (C02, C13–C17) | No composer; text "Pick a project…" (`App.tsx:3058` `canCompose`, text at `:3434`; `O:work-empty`) | missing (behaviour) | established | Opens the app and cannot type; must find "New thread" or a project first | M |
| D2 | Home / new chat | project without a folder | A project does not need a folder (S1 "use local projects"); the composer stays; folder is added via **Edit project › Add folder** (S1 "organize") | No composer and a line that reads as if the app were broken (owner's finding; `O:work-project-no-folder`). **0.9.9.1** (branch `fix/app-folderless-project`) adds "The project X has no folder yet. Add a folder before work can start." with **Add folder**, and a "no folder" mark in the sidebar, but still no composer | missing (behaviour); partly fixed in 0.9.9.1 | established | Creates a project, clicks it, sees no way to start | M |
| D3 | Home / new chat | how a project is created | Four ways: composer chip **Choose project › + New project** (C13); **+ › Work in a project** (C14); **File › Open Folder… Ctrl+O** (C18, S2); **Add new project** beside the chats header, Ctrl+O (S3). Picker Ctrl+Alt+Shift+O (S2). **Edit project** has Add folder / Make primary (S1). What "+ New project" opens next is not established | **New project** button opening a modal, plus a "/path/to/project" text field in the sidebar (`App.tsx:3177`, aria-label "Project folder"; `O:work-new-project-dialog`); File › Open Folder… Ctrl+O (`shell.ts:31–69`) | different (place, shape) | established (entry points); not established (the New project dialog) | Looks for the project chip in the composer; finds a raw path field instead | M |
| D4 | Home / new chat | row above the composer | Two tabs: "Choose project" and "This computer" (location) (C02, C13) | None; the location is a "local · main" chip in the top bar (`O:work-thread`) | different (place) | established | Cannot see which project / where a new chat will run | M |
| D5 | Composer | "+" / attach | "+" opens a menu: **Add**: Files and folders, Work in a project, Goal, Plan mode, Sketch; **Plugins**: Browser, Code Review, Visualize, Pages (C14) | Paperclip (files only); Plan is a separate chip | different (shape) | established | Looks for Plan mode and attachments under "+" | M |
| D6 | Composer | approval picker | "Ask for approval" (default), "Approve for me", "Full access" (warning colour), each with a one-line description, under a question heading with "Learn more" (C15) | Select "Read only / Workspace / Full Access" (`store.ts:479–481`) | different (name, shape) | established | Does not recognise the choices; "Workspace" means nothing to a Codex user | S (names) / M (Approve for me, see DESKTOP_PARITY §9.5) |
| D7 | Composer | model and effort | Model name chip and a separate effort chip "Medium ▾" (C02, C16, C17) | One model chip with effort inside (`O:work-new-thread-folder`) | different (shape) | established | Cannot find effort | S |
| D8 | Composer | placeholder, buttons | Placeholder "Do anything"; right side: mic, round send/voice button (C02) | "Ask Ragon… (@ for a file, $ for a skill, / for commands)"; mic left of the model chip | different (name, order) | established | Minor | S |
| D9 | Sidebar | top of the sidebar | Product switch "Codex ▾" (menu of the vendor's products with a check), then bell and search icons (C02, C10) | Ask / Work segmented tabs (`O:work-empty`, `O:ask-empty`), Alt+1 / Alt+2 (`shell.ts`) | different (shape, place) | established | Sees tabs that Codex does not have; no bell, no search icon in the header | M |
| D10 | Sidebar | icon rail | A narrow rail left of the sidebar: Home, (vendor-only space), Scheduled, Customize, More "…", separator, code review; avatar at the bottom (C02, C30–C34) | No rail; Scheduled / Activity / Skills and tools / Settings are rows at the bottom of the sidebar | missing (shape, place) | established | Looks at the far left for Scheduled and Customize | L |
| D11 | Sidebar | body | **New chat**; **Projects** section; **Recents** (chat titles); a "Getting started N of 5" checklist card at the bottom (C02) | New thread; New project; path field; Search threads + Chronological filter; Recent; one group per folder | different (order, name, shape) | established | Projects and Recents are not where expected; "New thread" | M |
| D12 | Sidebar | Activity | Bell icon in the sidebar header toggles the sidebar into an activity view; tooltip names Ctrl+Alt+U; first section **Priority** with "…" and "Nothing needs attention" (C11, S5) | "Activity" row at the bottom opens a page with tabs "Needs you" / "What the agent did" (`ActivityView.tsx`) | different (place, shape) | established | Clicks the bell that is not there; Activity takes over the main area instead of the sidebar | M |
| D13 | Sidebar / Activity | filter names | Options Work, **Chat**, Pinned, Scheduled; Mark all as read (S5) | Work, **Ask**, Pinned, Scheduled (`ActivityView.tsx:46`) | different (name) | established | Minor (Ask is ours, see §6) | S |
| D14 | Sidebar | search | Search icon in the header opens a chat search (C12); Search chats has no default key (S2) | "Search threads" field in the sidebar body | different (place, name) | established | Minor | S |
| D15 | Everywhere | the word for a conversation | "chat": New chat, Search chats, Archived chats, Previous/Next chat (C02, C18, C20, C92, S2) | "thread": New thread, Search threads, Archived threads, Previous/Next thread or tab (`keymap.json`, `SettingsDialog.tsx:54`) | different (name) | established | Every label reads as a different product | M (many strings, tests) |
| D16 | Top bar | status chips | Almost empty: back / forward / sidebar toggle at the left of the title row; a side-panel icon at the top right (C02, C36) | Chips "N working", node, "Signed in as … Sign out", "airgapped …", context; fork, pop-out, "local · main", Hand off, folder, Review. Wraps to 2 rows at 1440 in a chat (`O:work-thread`) | extra (ours) | established | Visual noise; the chat starts lower than in Codex | M |
| D17 | Window | menu bar | Visible: File, Edit, View, Help (C02, C18–C21) | Hidden, Alt shows it (`work.ts:59–60` `autoHideMenuBar`) | different (behaviour) | established | Cannot find menu commands | S |
| D18 | Window | File menu | New Window (no key); New Chat Ctrl+N; New Temporary Chat Ctrl+Shift+N; Open Folder… Ctrl+O; Close Ctrl+W; Settings… Ctrl+,; Log Out; Quit Ctrl+Q (C18). S2 marks the temporary chat as belonging to the vendor's general product | New Window **Ctrl+Shift+N**; New Thread Ctrl+N; Open Folder… Ctrl+O; Ask Alt+1; Work Alt+2; Settings…; Quit (`shell.ts:31–69`) | different (name, order, key) | established | Ctrl+Shift+N opens a window instead of what they expect | S |
| D19 | Window | View menu | Toggle Sidebar Ctrl+Shift+S; Toggle Bottom Panel Ctrl+J; Toggle Pinned Summary; Open Terminal Ctrl+\`; Toggle navigation panel Ctrl+Shift+E; Switch between Chat and tabs Alt+Ctrl+B; Browser ›; Find Ctrl+F; Previous/Next Chat Ctrl+Shift+[ / ]; Back Ctrl+[; Forward; Zoom In / Out / Actual Size; Toggle Full Screen F11 (C20) | Full screen only (and developer tools in development) (`shell.ts`) — although `keymap.json` already has almost all of these keys | missing (menu entries) | established | Menu discoverability; the keys work but nobody finds them | S |
| D20 | Window | Edit and Help menus | Present (C19, C21; Help has a submenu, C38) | Edit: standard roles; Help: Show Logs | different (contents) | inferred (contents not yet read in detail; confirm against C19, C21, C38) | Minor | S |
| D21 | Shortcuts | keymap | S2 list | `keymap.json` matches S2 closely. Differences: `newWindow` Ctrl+Shift+N; labels say "thread"; Alt+1 / Alt+2 (ours only) | different (key, name) | established | See D15, D18 | S |
| D22 | Side panel | right panel | Top-right icon splits the window: a narrow chat column and a right panel with tabs (a browser-like new tab with back, forward, reload, address field; **Tools**: Terminal Ctrl+\`, New page); top right: New tab, expand, close (C36, C40). Default terminal location is the bottom panel or the right panel, set in General (S7, S8) | Terminal only in the bottom panel (`BottomPanel.tsx`); Review opens a right pane; no tabbed side panel | missing (shape) | established | Opens the right panel for the terminal and finds none | L (see DESKTOP_PARITY §9.3 for the browser itself) |
| D23 | Settings | container | A full page that replaces the sidebar with its own navigation; **Search** at the top; groups **Personal** (General, Notifications, Import, Profile ↗, Appearance, …, Configuration, Personalization, Mini & Pets, Keyboard shortcuts, Usage & billing, Account ↗), **Integrations** (Plugins, Passwords, Computer use, Browser, Cloud computer), **Coding** (Hooks, Connections, the vendor's cloud pages, Code review, Git, Worktrees, Archived chats) (C55, C70, C85–C92). Opened from the avatar menu and Ctrl+, (C22, C18) | A modal dialog over the app with 18 flat entries in our own order: General, Your documents, Profile, Keyboard shortcuts, Notifications, Appearance, Personalization, Memories, Archived threads, Git, Project and terminal, Worktrees, Browser, Pets, Voice, Suggested prompts, Agents, Node (`SettingsDialog.tsx:45–64`) | different (shape, order, name) | established | Looks for a group or a search; finds a modal | M |
| D24 | Settings | Appearance page | Mode as thumbnails, Theme, Accent, Background, Foreground, Font, Advanced › (C55, C56) | Our appearance page (`O:settings-appearance`) | different (shape) | established for their page; the detailed row-by-row comparison is not done | Minor | S–M |
| D25 | Customize | plugins and skills | Rail **Customize** turns the sidebar into "Customize" (search; Plugins; Skills; Installed); main area: Plugins page with Search, refresh, settings, **Add ▾**, tabs Public / Personal, sections with "+" rows (C34). Settings › Plugins has its own tabs including MCP servers and Skills (C74–C84); Hooks is a Settings page (C85) | "Skills and tools" page with tabs Skills / Plugins / MCP servers / Apps / Hooks / Import (`O:skills-tab-*`) | different (place, shape, name) | established | Looks for Customize; finds Hooks and Import in an unexpected place | M |
| D26 | Scheduled | page | Rail **Scheduled** turns the sidebar into "Scheduled" (search, **+ New task**, **Upcoming** with a filter, empty line); main area "Schedule a task" with suggestion cards (C33, S6) | The Night Shift page in the main area (`O:scheduled`) | different (shape) | established | Different layout for the same idea; Night Shift wording | M (the scheduler itself: DESKTOP_PARITY §9.5) |
| D27 | First run | welcome | No modal; a "Getting started N of 5" checklist card in the sidebar and the home heading (C02) | A welcome modal over Ask (`O:work-first-run`) | different (shape) | established | A modal blocks the first look | S–M |
| D28 | Errors | non-fatal errors | Resume and chat errors as toasts (S8, 2026-03-16, before the merge) | Server exit replaces the app with a full error page (`O:error-server-exit`) | different (shape) | inferred (confirm against a capture of an error) | The whole window goes away for a recoverable error | M |
| D29 | Account | avatar menu | Avatar at the bottom of the rail; menu: account line, Usage, Show Mini, Invite a friend, Settings Ctrl+,, Help ›, Log out (C22, C37, C39) | "Signed in as … Sign out" chip in the top bar; Settings at the bottom of the sidebar | different (place) | established | Looks bottom-left for the account and Settings | S |
| D30 | Chat | message rendering (commands run, "Worked for …", file changes) | Vendor mockups and pre-merge screenshots only | Our thread view (`O:work-thread`, `O:work-thread-running`) | different (shape) | inferred (confirm against a capture of a chat with tool calls) | Unknown until captured | — |
| D31 | Review | labels and placement | Commit or push from the review area; Review opens diffs (S9, S1) | GitBar Commit / Push / Update / Merge / PR / Work on main; Review pane labels Commit, Push, Pull request (`O:work-review`) | different (name, shape) | inferred (no capture of their review pane yet) | Unknown until captured | — |
| D32 | Sign-in | node sign-in | Browser sign-in | Username and password in the app (node accounts dialog) | different (behaviour) | established | Deliberate, owner decision 2026-11-19 (§6) | — |
| D33 | Home | Ask | No equivalent in Codex mode; the product switch moves to the vendor's general chat app (C10) | Ask: a second space with its own threads (`O:ask-*`) | extra (ours) | established | Tabs at the top of the sidebar look foreign | M (see Q3) |

---

## 4. Target per screen

Sketches are plain text; widths are not to scale. `[…]` is a button, `(…)` a chip, `▾` a menu.

### 4.1 Window frame and home (D1, D4, D9–D11, D16, D17, D27, D29)

```
 ← →  ▯  File  Edit  View  Help                                        _ □ ×
┌──┬──────────────────────┬────────────────────────────────────────────────┐
│⌂ │ Ragon ▾        🔔 🔍 │                                            ▯▯  │
│◷ │ [✎ New chat]         │                                                │
│✦ │ Projects        +    │                                                │
│… │   fetcher            │                  (logo)                        │
│──│   website            │          What should we build?                 │
│⎇ │ Recents              │                                                │
│  │   Fix the flaky …    │     ┌──────────────────────────────────────┐   │
│  │   Log every retry …  │     │(Choose project ▾) (This computer ▾)  │   │
│  │                      │     ├──────────────────────────────────────┤   │
│  │ ┌ Getting started ┐  │     │ Do anything                          │   │
│  │ │ 0 of 5   ▢ ▢ ▢   │  │     │ [+] (✋ Ask for approval ▾)            │   │
│  │ └─────────────────┘  │     │          (model ▾) (Medium ▾) 🎤 (●) │   │
│◯ │                      │     └──────────────────────────────────────┘   │
└──┴──────────────────────┴────────────────────────────────────────────────┘
```

- Left rail: Home, Scheduled, Customize, More, separator, code review; avatar at the bottom.
  The vendor-only space is left out (§6).
- Sidebar header: our product switch "Ragon ▾" (§6, Q3) with bell and search icons.
- Home shows the composer always. With a folderless project selected the composer stays and the
  row above it says "no folder" with **Add folder** (D2).
- The top of the main area is empty apart from the side-panel toggle. Our status chips move into
  one status button (§6).
- Menu bar visible.

### 4.2 Composer (D4–D8)

```
(Choose project ▾)  (This computer ▾)                ← row above the box
┌────────────────────────────────────────────────────────────┐
│ Do anything                                                │
│ [+]  (✋ Ask for approval ▾)       (model ▾) (Medium ▾) 🎤 (●) │
└────────────────────────────────────────────────────────────┘
[+] ▾  Add: Files and folders · Work in a project · Goal · Plan mode · Sketch
       Plugins: (ours, from the plugin list)
(✋ … ▾)  How should actions be approved?            Learn more
          Ask for approval   – one line
          Approve for me     – one line
          Full access        – one line, warning colour
```

- "Choose project ▾" opens: Search projects, the project list or "No projects found",
  **+ New project** (C13).
- The location chip lists "This computer" and, ours only, the paired nodes (§6).
- Our "Read only" profile is not in the picker (Q6).

### 4.3 Sidebar views: Activity, Scheduled, Customize (D12–D14, D25, D26)

```
Activity (bell on)        Scheduled (rail)          Customize (rail)
┌──────────────────┐      ┌──────────────────┐      ┌──────────────────┐
│ Ragon ▾   🔔 🔍   │      │ Scheduled     🔍 │      │ Customize     🔍 │
│ [✎ New chat]     │      │ [+ New task]     │      │ Plugins          │
│ Priority     …   │      │ Upcoming     ⚲   │      │ Skills           │
│  Nothing needs   │      │  No scheduled    │      │ Installed        │
│  attention       │      │  tasks           │      │  No installed …  │
└──────────────────┘      └──────────────────┘      └──────────────────┘
main: unchanged           main: Schedule a task      main: Plugins page
                          + suggestion cards         (Search, Add ▾, tabs)
```

Night Shift stays our scheduler; its page becomes this Scheduled layout and its tasks show under
Upcoming (§6).

### 4.4 Side panel (D22)

```
┌──────────┬───────────────────────────────────────────────┐
│ Chat     │ (tab) (+ New tab)                    ⤢  ▯▯  │
│          │ ← → ⟳  [ Search or enter a URL ]         …    │
│          │ Tools:  [Terminal  Ctrl+`]  [New page]         │
│ composer │                                               │
│ (icons)  │                                               │
└──────────┴───────────────────────────────────────────────┘
```

The browser tab itself is DESKTOP_PARITY §9.3; this spec asks only for the panel, its tabs, and
the terminal as a tab in it, with the location setting of S7.

### 4.5 Settings (D23, D24)

```
┌──┬──────────────────────┬──────────────────────────────────┐
│⌂ │ Settings             │  General                         │
│  │ [🔍 Search        ]  │  …                               │
│  │ Personal             │                                  │
│  │   General            │                                  │
│  │   Notifications      │                                  │
│  │   Import             │                                  │
│  │   Profile            │                                  │
│  │   Appearance         │                                  │
│  │   Configuration      │                                  │
│  │   Personalization    │                                  │
│  │   Pets               │                                  │
│  │   Keyboard shortcuts │                                  │
│  │ Integrations         │                                  │
│  │   Plugins            │                                  │
│  │   Browser            │                                  │
│  │ Coding               │                                  │
│  │   Hooks · Connections│                                  │
│  │   Git · Worktrees    │                                  │
│  │   Archived chats     │                                  │
│  │ Ragon                │                                  │
│  │   Node · Air-gapped  │                                  │
│  │   Night Shift        │                                  │
│  │   Messengers         │                                  │
└──┴──────────────────────┴──────────────────────────────────┘
```

Pages they have and we do not (Passwords, Computer use, Cloud computer, Usage & billing, the
vendor's cloud pages) are left out, not faked. Our pages without a Codex counterpart (Your
documents, Memories, Suggested prompts, Agents) go in the group whose subject they share
(Personal or Coding), and Node, air-gapped, Night Shift settings and messengers go in a last group
"Ragon" (§6). Voice and Mini & Pets keep the Codex names where we have the page.

### 4.6 Menus (D17–D20)

```
File: New Window · New Chat Ctrl+N · Open Folder… Ctrl+O · Close Ctrl+W · Settings… Ctrl+, · Quit Ctrl+Q
View: Toggle Sidebar Ctrl+Shift+S · Toggle Bottom Panel Ctrl+J · Open Terminal Ctrl+` ·
      Toggle navigation panel Ctrl+Shift+E · Switch between Chat and tabs Ctrl+Alt+B · Find Ctrl+F ·
      Previous Chat Ctrl+Shift+[ · Next Chat Ctrl+Shift+] · Back Ctrl+[ · Forward Ctrl+] ·
      Zoom In · Zoom Out · Actual Size · Toggle Full Screen F11
```

Ask and Work leave the File menu if Q3 is answered with the product switch.

---

## 5. Requirements

Each requirement names the rows it closes and an acceptance check. "e2e" means a Playwright test in
`desktop/electron/e2e/` against the stand-in data (`stand-in.ts`), run with `npm run e2e`; a new
file `ui-match.e2e.ts` holds them. "unit" means vitest in `desktop/ui` (`npm test`). Selectors are
accessible names, so the checks survive restyling.

**Stage 1: the first look**

- **R1** (D1) Work with nothing selected shows the composer.
  *Check (e2e):* start with the stand-in, select nothing; `getByRole("textbox", { name: "Message" })`
  is visible and enabled, and `getByRole("heading", { name: "What should we build?" })` is visible.
- **R2** (D2) A project without a folder keeps the composer. The row above it shows "No folder"
  and an **Add folder** button that opens Edit project. The first message either runs as a chat with
  no workspace or asks for the folder in place (Q1 decides which). Builds on the 0.9.9.1 fix
  (`needsFolder`, `canComposeHere` in `projects.ts`); does not change its wording.
  *Check (e2e):* stand-in with a project that has no folders; select it; the Message textbox is
  visible; `getByRole("button", { name: "Add folder" })` is visible. *Unit:*
  `canComposeHere(folderlessProject, "work")` returns true.
- **R3** (D4, D3) A row above the composer holds a project chip and a location chip. The project
  chip reads "Choose project" with no project and the project's name with one; its popover has a
  search field, the projects or "No projects found", and **New project**.
  *Check (e2e):* click `getByRole("button", { name: "Choose project" })`; the popover has
  `getByRole("searchbox", { name: "Search projects" })` and `getByRole("menuitem", { name: "New project" })`;
  choosing "fetcher" changes the chip's name to "fetcher".
- **R4** (D3) The sidebar has no path text field. Creating a project works from the project chip,
  from **+ › Work in a project**, from **File › Open Folder…** (Ctrl+O) and from a **+** beside the
  Projects header. *Check (e2e):* `getByRole("textbox", { name: "Project folder" })` has count 0;
  each of the four entry points opens the project dialog or a folder picker (bridge stub records the call).
- **R5** (D6) The approval picker shows "Ask for approval", "Approve for me", "Full access", each
  with a description, in that order, under a heading and a "Learn more" link to our docs. Full
  access uses the warning colour. Air-gapped keeps Full access disabled with its reason (today's
  rule, `store.ts:485`). *Check (unit):* `permissionChoices(...)` labels equal that list in order;
  *(e2e):* the picker's options have those names.
- **R6** (D7) Effort is its own chip next to the model chip, named by the effort ("Medium").
  *Check (e2e):* `getByRole("button", { name: /^(Low|Medium|High)/ })` is a sibling of the model chip.
- **R7** (D5) "+" replaces the paperclip and opens a menu with an "Add" group (Files and folders,
  Work in a project, Plan mode, plus Goal and Sketch once those exist) and a "Plugins" group listing
  installed plugins. The separate Plan chip goes. *Check (e2e):* `getByRole("button", { name: "Add" })`
  opens a menu containing menuitems "Files and folders", "Work in a project", "Plan mode".
- **R8** (D8) Placeholder "Do anything"; the mic sits right of the effort chip, the send button last.
  *Check (e2e):* the Message textbox's placeholder is "Do anything".
- **R9** (D16, D29) The top of the main area holds no status chips. Working count, node health and
  air-gapped state move into one status button at the top right (Ragon-only, §6); the signed-in
  user and Sign out move to the avatar menu. *Check (e2e, 1440x900, chat open):* the header's height
  equals its height with no chat open (one row); `getByText(/^Signed in as/)` is not in the header;
  the avatar menu contains "Settings" and "Log out".
- **R10** (D15) "chat" replaces "thread" in every user-visible label (menus, keymap labels,
  sidebar, Settings › Archived chats, empty states, toasts). Internal names and RPC names stay.
  *Check (unit):* no `label` in `keymap.json` and no string literal rendered by `desktop/ui/src/*.tsx`
  matches `/\bthreads?\b/i` (a test walks `keymap.json` and greps the TSX text nodes, with an
  allow-list for code comments).

**Stage 2: navigation**

- **R11** (D10) An icon rail left of the sidebar: Home, Scheduled, Customize, More, separator, code
  review; the avatar at the bottom. Each icon has a tooltip with its name. *Check (e2e):*
  `getByRole("navigation", { name: "Spaces" })` contains buttons named "Home", "Scheduled",
  "Customize", "More", "Code review" in that order, then the avatar button.
- **R12** (D11) Sidebar body order: New chat, Projects (with + and the project list), Recents.
  *Check (e2e):* the sidebar's headings, top to bottom, are "Projects", "Recents".
- **R13** (D12, D13) A bell icon in the sidebar header toggles the activity view in the sidebar,
  with tooltip "Turn off activity view" / "Turn on activity view" and Ctrl+Alt+U. The first section is
  "Priority" with "Nothing needs attention" when empty. The filter that reads "Ask" keeps its name
  only if Q3 keeps Ask. *Check (e2e):* click the bell, `getByRole("heading", { name: "Priority" })` is
  in the sidebar, the main area is unchanged; Ctrl+Alt+U toggles it back.
- **R14** (D14) A search icon in the sidebar header opens chat search; the in-sidebar search field
  goes. *Check (e2e):* `getByRole("button", { name: "Search" })` in the sidebar header opens a
  searchbox named "Search chats".
- **R15** (D17) The menu bar is visible by default on Linux and Windows. *Check (e2e):* the main
  window's `isMenuBarVisible()` is true (Electron `BrowserWindow`).
- **R16** (D18, D19, D21) File and View menus have the entries and accelerators of §4.6, from
  `keymap.json` so the two cannot drift. New Window has no accelerator; Ctrl+Shift+N is unbound
  (Q9). *Check (e2e):* `Menu.getApplicationMenu()` read through the test hook lists the View items
  of §4.6 in order with those accelerators; a unit test checks every View item's accelerator equals
  its `keymap.json` entry.

**Stage 3: pages**

- **R17** (D23) Settings is a full page in the main window: the rail stays, the sidebar becomes the
  Settings navigation with a search field at the top and the groups of §4.5, in that order. Ctrl+,
  and the avatar menu open it; Esc or the rail's Home leaves it. *Check (e2e):* Ctrl+, shows
  `getByRole("navigation", { name: "Settings pages" })` inside the sidebar (not in a
  `role="dialog"`); its group headings are "Personal", "Integrations", "Coding", "Ragon"; typing
  "worktree" in its search leaves only "Worktrees".
- **R18** (D25) Customize: the rail entry turns the sidebar into Customize (Plugins, Skills,
  Installed) and the main area into the selected page. MCP servers and Apps live under Plugins as
  tabs; Hooks and Import move to Settings (Coding › Hooks, Personal › Import).
  *Check (e2e):* rail "Customize" shows sidebar items "Plugins", "Skills"; Settings has "Hooks" and
  "Import" pages; the old "Skills and tools" row is gone.
- **R19** (D26) Scheduled: the rail entry turns the sidebar into Scheduled (search, New task,
  Upcoming) and the main area into "Schedule a task" when nothing is selected. Night Shift's tasks
  list under Upcoming; the Night Shift window setting moves to Settings › Ragon › Night Shift.
  *Check (e2e):* rail "Scheduled" shows `getByRole("button", { name: "New task" })` and heading
  "Upcoming" in the sidebar.
- **R20** (D27) First run shows no modal; a "Getting started" card with our own steps (for example:
  pick a model node, open a folder, start a chat, try Ask, set up Night Shift) sits at the bottom of
  the sidebar and can be dismissed. *Check (e2e):* first-run stand-in; no `role="dialog"` is open;
  `getByRole("region", { name: "Getting started" })` shows "0 of 5".

**Stage 4: inside a chat**

- **R21** (D22) A side-panel toggle at the top right opens a right panel with tabs; "New tab" offers
  Terminal and New page; the terminal opens there or in the bottom panel by the setting "Default
  terminal location" (General). *Check (e2e):* toggle, `getByRole("tablist", { name: "Side panel" })`
  is visible; New tab › Terminal adds a tab whose panel holds the terminal; with the setting at
  "Bottom panel", Ctrl+\` opens the bottom one.
- **R22** (D28) A recoverable app-server error (a turn fails, a resume fails, a reconnect) is a toast;
  the full error page stays only for "the server cannot start". Depends on D28 being confirmed.
  *Check (e2e):* stand-in makes `turn/start` fail once; a `role="status"` toast appears and the chat
  stays on screen.

Rows D20, D24, D30, D31 get requirements once their captures are read (§9).

---

## 6. Deliberate differences and why

| What | Why | Where it goes |
|---|---|---|
| Our name, logo, colours, icons, fonts, illustrations | Brand; we never copy artwork | Everywhere; the home heading and layout match, the art does not |
| The product switch says "Ragon ▾" and lists Work (code) and Ask (Q3) | We have no second vendor product; Ask is ours | Sidebar header, where Codex has its switch |
| Air-gapped switch | Ragon-only; owner feature | One entry in the status button's popover and Settings › Ragon; disabled Full access keeps its reason in the approval picker |
| Node health, working count | Ragon-only (local nodes) | One status button at the top right (R9) |
| Location chip lists paired nodes | Ragon-only (nodes) | The "This computer" chip's menu, under "This computer" |
| Night Shift | Ragon-only | Inside Scheduled (R19), not its own page |
| Messengers | Ragon-only | Settings › Ragon |
| Sign-in with username and password | Owner decision 2026-11-19: auth exactly as Codex except the credentials are typed in the app | Unchanged |
| Read only permission | We have it; Codex's picker does not | Q6 |
| Vendor-only places (the vendor's space, cloud computer, passwords, billing, the cloud pages) | We have no such service | Left out, not faked |
| Approve for me | DESKTOP_PARITY §9.5: runs with a local reviewer | Same name and place as Codex |

---

## 7. Stages

Ordered by what a Codex user notices first; each stage is shippable on its own.

1. **First look** (R1–R10): composer always, project and location row, composer chips and names,
   empty top bar, "chat". About 2 weeks. Closes the owner's finding (D1, D2) first.
2. **Navigation** (R11–R16): rail, sidebar order, bell, search icon, visible menus with the full
   View menu. About 1–2 weeks.
3. **Pages** (R17–R20): Settings page, Customize, Scheduled, Getting started. About 2 weeks.
4. **Inside a chat** (R21–R22 and the rows still inferred): side panel, toasts, then chat rendering
   and review once captured. About 2 weeks plus the browser work in DESKTOP_PARITY.

---

## 8. Visual check procedure

1. Run the UI dev server and the stand-in host (as the e2e suite does; no app build needed) and take
   screenshots of every scenario at 1440x900 and 1024x768, dark and light. The scenario list is the
   screens of §4: home empty, home with a project, home with a folderless project, each composer
   popover, each sidebar view, Settings (every page), Customize, Scheduled, a chat with the side
   panel, first run, an error.
2. Put each of ours beside the owner's capture of the same screen (private; on the owner's box only).
3. For each pair, check, in this order: (a) the same elements exist; (b) in the same place and
   order; (c) with the same names and shortcuts; (d) the same thing happens on click. Colours, icons
   and fonts are not compared.
4. Record each mismatch as a new row in §3 with its capture number, or tick the row it closes.
5. The e2e checks of §5 run in CI; the side-by-side check runs once per stage, before the stage is
   called done, by someone who has the captures.

---

## 9. Not established yet, and the capture that settles it

| Item | Capture to take (owner's box, navigation only, no typing) |
|---|---|
| What "+ New project" opens (D3) | Choose project › New project |
| A chat with tool calls, file changes, "Worked for" lines (D30) | Any existing Codex chat that ran commands |
| The review / diff pane and its buttons (D31) | Open a chat with changes, click Review |
| Recoverable errors (D28) | Not capturable without causing one; leave inferred |
| Edit and Help menu contents (D20) | C19, C21, C38 are taken; read them |
| Their Appearance and General pages row by row (D24) | C51, C55, C56 are taken; read them |
| The More "…" rail entry contents | C33 region; read it |
| A project row's "…" menu in the sidebar | Hover a project, click "…" (needs a project) |

---

## 10. Relation to other work

- **0.9.9.1** (`fix/app-folderless-project`): adds the folderless notice, **Add folder** and the
  sidebar mark. R2 keeps all of that and adds the composer; it must land after 0.9.9.1 and not
  reword it.
- **DESKTOP_PARITY §9.3** rows 13–40 are features (browser, Approve for me's reviewer, export,
  several windows); this spec only places them. **§9.5** decisions are not reopened here.
