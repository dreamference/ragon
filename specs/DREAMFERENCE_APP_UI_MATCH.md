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
  Linux, Codex mode, captured 2026-12-01, about 140 windows). They are **private**: they show an
  account greeting, initials and chat titles. This spec cites them by number and describes only
  structure, placement, names of functions and shortcuts. No capture, path to one, or text from one
  beyond function names goes into the repository. The numbers used here:
  C02 home window · C10 product switch menu · C11 bell / activity view · C12 search palette ·
  C13 "Choose project" popover · C14 and C106 "+" menu · C15, C107, C108 approval popover · C16, C17,
  C109, C110, C113, C114 model chip and its popover · C18/C130 File, C19/C131 Edit, C20/C132 View,
  C21/C133 Help menu · C22/C37/C39 and C134/C136 avatar menu, C137 its Help submenu · C30–C32 a
  vendor-only rail space · C33/C95 Scheduled · C34/C96 and C98–C99k Customize (C34 also shows the
  More "…" menu open; C97 a click on More that opened none) · C36/C99l the code-review rail view · C38, C40, C100, C101 side panel · C102 the activity view's
  "…" menu · C120–C123 an open chat · C124 the chat header's "…" menu · C125 the changes-list
  popover · C140 Getting started · Settings pages: C50/C51 General (with the top of the Settings
  navigation), C52 Notifications, C55/C56 Appearance, C59 Voice, C60 Configuration, C66/C67 Keyboard
  shortcuts, C70 the bottom of the Settings navigation, C74 and C82–C84 Plugins, C85 Hooks, C86
  Connections, C89 Code Review, C90 Git, C91 Worktrees, C92 Archived chats.
- **Quoted words** in this spec are names of functions, menu entries, settings pages and
  shortcuts. Their headings, placeholders, descriptions and empty-state lines are described, never
  quoted, and ours stay our own wording (§6).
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

Requirements (§5) bind only on established rows; the one written on an inferred row is marked
pending. Later captures may amend this spec.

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
   "Workspace" instead of "Ask for approval", a model chip that hides the effort.
6. "thread" everywhere (Codex: "chat").
7. Settings is a modal (Codex: a full page with its own navigation and search).

---

## 3. Difference table

Columns: **#** · **screen** · **element** · **theirs** (source) · **ours** (source) · **kind**
(missing / different: place, name, order, shape, behaviour / extra) · **how sure** · **what users
trip over** · **size** (S < 1 day, M 1–3 days, L > 3 days).

| # | screen | element | theirs | ours | kind | how sure | what users trip over | size |
|---|---|---|---|---|---|---|---|---|
| D1 | Home / new chat | composer when nothing is selected | A centred heading with the composer under it, always present (C02, C13–C15). A chat can start outside any project: Settings › General has a switch to start new chats outside any project and a folder where such chats keep their data (C51) | No composer; a one-line hint to pick a project instead (`App.tsx:3058` `canCompose`, text at `:3434`; `O:work-empty`) | missing (behaviour) | established | Opens the app and cannot type; must find "New thread" or a project first | M |
| D2 | Home / new chat | project without a folder | A project does not need a folder (S1, "use local projects"); the composer stays; a folder is added through **Edit project › Add folder** (S1, "organize") | No composer and a line that reads as if the app were broken (owner's finding; `O:work-project-no-folder`). The **0.9.9.1** branch (`fix/app-folderless-project`, under review again, not on `main`) adds a notice that the project has no folder, an **Add folder** button and a "no folder" mark in the sidebar, but still no composer | missing (behaviour); partly addressed on the 0.9.9.1 branch | established | Creates a project, clicks it, sees no way to start | M |
| D3 | Home / new chat | how a project is created | Four ways: composer chip **Choose project › + New project** (C13); **+ › Work in a project** (C14); **File › Open Folder… Ctrl+O** (C18, S2); **Add new project** beside the chats header, Ctrl+O (S3). Picker Ctrl+Alt+Shift+O (S2). **Edit project** has Add folder / Make primary (S1). What "+ New project" opens next is not established | **New project** button opening a modal, plus a "/path/to/project" text field in the sidebar (`App.tsx:3177`, aria-label "Project folder"; `O:work-new-project-dialog`); File › Open Folder… Ctrl+O (`shell.ts:31–69`) | different (place, shape) | established (entry points); not established (the New project dialog) | Looks for the project chip in the composer; finds a raw path field instead | M |
| D4 | Home / new chat | row above the composer | Two tabs: "Choose project" and "This computer" (location) (C02, C13) | None; the location is a "local · main" chip in the top bar (`O:work-thread`) | different (place) | established | Cannot see which project / where a new chat will run | M |
| D5 | Composer | "+" / attach | "+" opens a menu: **Add**: Files and folders, Work in a project, Goal, Plan mode, Sketch; **Plugins**: Browser, Code Review, Visualize, Pages (C14) | Paperclip (files only); Plan is a separate chip | different (shape) | established | Looks for Plan mode and attachments under "+" | M |
| D6 | Composer | approval picker | "Ask for approval" (default), "Approve for me", "Full access" (warning colour), each with a one-line description, under a question heading with "Learn more" (C15) | Select "Read only / Workspace / Full Access" (`store.ts:479–481`) | different (name, shape) | established | Does not recognise the choices; "Workspace" means nothing to a Codex user | S (names) / M (Approve for me, see DESKTOP_PARITY §9.5) |
| D7 | Composer | model and effort | One chip shows the model **and the chosen effort** ("model · Medium ▾"); it opens a "Select model" popover with the models and a check (C16, C109, C113, C114). With one model installed the popover showed no effort choice, so where effort is chosen is not settled (C110, §9) | One chip shows the model only; its popover holds the models and the reasoning effort (low / medium / high) (`O:work-thread-model-picker`) | different (shape) | established for the chip; inferred for where effort is chosen | Cannot see the effort without opening the popover | S |
| D8 | Composer | placeholder, buttons | A short placeholder; at the right the mic, then a round send / voice button last (C02) | Our placeholder naming @, $ and /; the mic sits left of the model chip | different (order) | established | Minor | S |
| D9 | Sidebar | top of the sidebar | Product switch "Codex ▾" (menu of the vendor's products with a check), then bell and search icons (C02, C10) | Ask / Work segmented tabs (`O:work-empty`, `O:ask-empty`), Alt+1 / Alt+2 (`shell.ts`) | different (shape, place) | established | Sees tabs that Codex does not have; no bell, no search icon in the header | M |
| D10 | Sidebar | icon rail | A narrow rail left of the sidebar: Home, (vendor-only space), Scheduled, Customize, More "…", separator, code review; avatar at the bottom (C02, C30–C34, C36). More opens a menu of the spaces that are not on the rail, each with a pin that puts it on the rail; Code review is pinned (C34) | No rail; Scheduled / Activity / Skills and tools / Settings are rows at the bottom of the sidebar | missing (shape, place) | established | Looks at the far left for Scheduled and Customize | L |
| D11 | Sidebar | body | **New chat**; **Projects** section; **Recents** (chat titles); a "Getting started N of 5" checklist card at the bottom (C02) | New thread; New project; path field; Search threads + Chronological filter; Recent; one group per folder | different (order, name, shape) | established | Projects and Recents are not where expected; "New thread" | M |
| D12 | Sidebar | Activity | A bell icon in the sidebar header toggles the sidebar itself into an activity view (the main area stays); its tooltip names Ctrl+Alt+U; the first section is a priority list with an empty-state line and a "…" menu holding **Show** (Priority section, Pinned, Scheduled, each with a check), **Mark all as read** and **Archive chats** (C11, C102, S5). No timeline was seen | An "Activity" row at the bottom of the sidebar opens a page in the main area with the attention list first and the timeline second (`ActivityView.tsx`; DESKTOP_PARITY §9.5 item 3) | different (place, shape) | established | Clicks the bell that is not there; Activity takes over the main area instead of the sidebar | M |
| D13 | Sidebar / Activity | filter names | Options Work, **Chat**, Pinned, Scheduled; Mark all as read (S5) | Work, **Ask**, Pinned, Scheduled (`ActivityView.tsx:46`) | different (name) | established | Minor (Ask is ours, see §6) | S |
| D14 | Sidebar | search | A search icon in the sidebar header opens a centred palette: a **Search chats** field, the chats with Alt+1…Alt+9 shown beside the first nine, **Quick actions** (New chat Ctrl+N, Open folder Ctrl+O) and **Settings** (C12). Search chats has no default key (S2) | A "Search threads" field in the sidebar body | different (place, shape, name) | established | Looks for the search icon and the palette; finds a field in the list | M |
| D15 | Everywhere | the word for a conversation | "chat": New chat, Search chats, Archived chats, Previous/Next chat (C02, C18, C20, C92, S2) | "thread": New thread, Search threads, Archived threads, Previous/Next thread or tab (`keymap.json`, `SettingsDialog.tsx:54`) | different (name) | established | Every label reads as a different product | M (many strings, tests) |
| D16 | Top bar | status chips | Almost empty: back / forward / sidebar toggle at the left of the title row; a side-panel icon at the top right (C02, C40) | Chips "N working", node, "Signed in as … Sign out", "airgapped …", context; fork, pop-out, "local · main", Hand off, folder, Review. Wraps to 2 rows at 1440 in a chat (`O:work-thread`) | extra (ours) | established | Visual noise; the chat starts lower than in Codex | M |
| D17 | Window | menu bar | Visible: File, Edit, View, Help (C02, C18–C21) | Hidden, Alt shows it (`work.ts:59–60` `autoHideMenuBar`) | different (behaviour) | established | Cannot find menu commands | S |
| D18 | Window | File menu | New Window (no key); New Chat Ctrl+N; New Temporary Chat Ctrl+Shift+N; Open Folder… Ctrl+O; Close Ctrl+W; Settings… Ctrl+,; Log Out; Quit Ctrl+Q (C18). S2 marks the temporary chat as belonging to the vendor's general product | New Window **Ctrl+Shift+N**; New Thread Ctrl+N; Open Folder… Ctrl+O; Ask Alt+1; Work Alt+2; Settings…; Quit (`shell.ts:31–69`) | different (name, order, key) | established | Ctrl+Shift+N opens a window instead of what they expect | S |
| D19 | Window | View menu | Toggle Sidebar Ctrl+Shift+S; Toggle Bottom Panel Ctrl+J; Toggle Pinned Summary; Open Terminal Ctrl+\`; Toggle navigation panel Ctrl+Shift+E; Switch between Chat and tabs Alt+Ctrl+B; Browser ›; Find Ctrl+F; Previous/Next Chat Ctrl+Shift+[ / ]; Back Ctrl+[; Forward; Zoom In / Out / Actual Size; Toggle Full Screen F11 (C20) | Full screen only (and developer tools in development) (`shell.ts`) — although `keymap.json` already has almost all of these keys | missing (menu entries) | established | Menu discoverability; the keys work but nobody finds them | S |
| D20 | Window | Edit and Help menus | Edit: Undo, Redo Ctrl+Shift+Z, Cut, Copy, Paste, Delete, Select All (C19). Help: Documentation, Keyboard Shortcuts Ctrl+/, What's New, Troubleshooting, System Status, Send Feedback, Task Manager, Start Performance Trace, About (C21) | Edit: Electron's standard roles (same set). Help: only Show Logs, and only when that action exists (`shell.ts:67`) | different (contents of Help) | established | Looks in Help for the shortcuts list and the docs | S |
| D21 | Shortcuts | keymap | Settings › Keyboard shortcuts: a search field, then a **Number shortcuts** setting (a drop-down) whose value on the captured box was "Ctrl+1–9 for Tabs": Ctrl+1…9 focus the tabs of the task tab strip, Alt+1…9 switch chats (C66, C67). S2 documents the other mode: Ctrl+1…9 go to chat 1–9 and Alt+1/2/3 switch between the vendor's products in the order shown. Which mode is the default is not established. Every row can be edited and can hold several keys (C66, C67). Named rows: New chat Ctrl+N and Ctrl+Shift+O, New Temporary Chat Ctrl+Shift+N, Quick chat Ctrl+Alt+N, Archive chat Ctrl+Shift+A, New standalone chat Ctrl+Alt+O, Open side chat Ctrl+Alt+S, Copy last code block Ctrl+Shift+; (C66); Back Ctrl+[, Forward Ctrl+], Next tab Ctrl+Tab (C67); Rename Ctrl+Alt+R, Pin Ctrl+Alt+P (C124); the full list in S2 | `keymap.json` follows S2's mode: **Ctrl+1…9 go to threads, Alt+1 / Alt+2 switch Ask / Work** (`goToChat1…9`, `viewAsk`, `viewWork`), and has Rename and Pin with the same keys. Differences: no Number shortcuts setting (we have no tab strip yet); no Copy last code block; `newWindow` takes Ctrl+Shift+N; labels say "thread" | different (key, name) | established | A user of the mode in C66 presses Alt+2 for the second chat and lands in Work; Ctrl+Shift+N opens a window | S |
| D22 | Side panel | right panel | The top-right icon splits the window: a narrow chat column and a right panel with tabs (a browser-like new tab with back, forward, reload, address field; **Tools**: Terminal Ctrl+\`, New page); top right: New tab, expand, close (C38, C40). The default terminal location is the bottom panel or the right panel, set in General (S7, S8) | Terminal only in the bottom panel (`BottomPanel.tsx`); Review opens a right pane; no tabbed side panel | missing (shape) | established | Opens the right panel for the terminal and finds none | L (see DESKTOP_PARITY §9.3 for the browser itself) |
| D23 | Settings | container | A full page that replaces the sidebar with its own navigation; **Search** at the top; four groups (C50, C70, C86–C92): **Personal** (General, Notifications, Import, Profile ↗, Appearance, Parental controls, Trusted contact, Voice, Configuration, Personalization, Mini & Pets, Keyboard shortcuts, Usage & billing, Account ↗), **Integrations** (Plugins, Passwords, Computer use, Browser, Cloud computer), **Coding** (Hooks, Connections, two cloud pages of the vendor, Code Review, Git, Worktrees), **Archived** (Archived chats). Opened from the avatar menu and Ctrl+, (C22, C18). Configuration holds the approval policy and the sandbox setting, including Read only, and opens the config file (C60) | A modal dialog over the app with 18 flat entries in our own order: General, Your documents, Profile, Keyboard shortcuts, Notifications, Appearance, Personalization, Memories, Archived threads, Git, Project and terminal, Worktrees, Browser, Pets, Voice, Suggested prompts, Agents, Node (`SettingsDialog.tsx:45–64`) | different (shape, order, name) | established | Looks for a group or a search; finds a modal | M |
| D24 | Settings | Appearance page | Mode as thumbnails, Theme, Accent, Background, Foreground, Font, Advanced › (C55, C56) | Our appearance page (`O:settings-appearance`) | different (shape) | established for their page; the row-by-row comparison with ours is not done | Minor | S–M |
| D25 | Customize | plugins and skills | The rail's **Customize** turns the sidebar into Customize (search; Plugins; Skills; Installed); the main area shows the Plugins page with Search, refresh, settings, **Add ▾**, tabs Public / Personal, sections with "+" rows (C34). **Settings › Plugins** has tabs **Apps / MCPs / Skills** with counts, Browse directory and **Add ▾**; the MCPs tab lists Servers, From plugins and MCP Apps (C74, C82–C84). **Hooks** is a Settings page in Coding (C85) | A "Skills and tools" page with tabs Skills / Plugins / MCP servers / Apps / Hooks / Import (`O:skills-tab-*`) | different (place, shape, name) | established | Looks for Customize, or for MCP servers under Plugins; finds Hooks and Import in an unexpected place | M |
| D26 | Scheduled | page | The rail's **Scheduled** turns the sidebar into Scheduled (search, **+ New task**, **Upcoming** with a filter, an empty-state line); the main area shows a heading that invites a new task, with suggestion cards (C33, S6) | Our Scheduled page (Night Shift tasks and runs) in the main area (`O:scheduled`) | different (shape) | established | Different layout for the same idea; Night Shift wording | M (the scheduler itself: DESKTOP_PARITY §9.5 item 7) |
| D27 | First run | welcome | No modal; a "Getting started N of 5" checklist card in the sidebar and the home heading (C02) | A welcome modal over Ask (`O:work-first-run`) | different (shape) | established | A modal blocks the first look | S–M |
| D28 | Errors | non-fatal errors | Resume and chat errors as toasts (S8, 2026-03-16, before the merge) | Server exit replaces the app with a full error page (`O:error-server-exit`) | different (shape) | inferred (confirm against a capture of an error) | The whole window goes away for a recoverable error | M |
| D29 | Account | avatar menu | Avatar at the bottom of the rail; menu: account line, Usage, Show Mini, Invite a friend, Settings Ctrl+,, Help ›, Log out (C22, C37, C39, C134, C136). Help › holds What's new, set-up entries for the vendor's phone app and browser extension, Keyboard shortcuts, User guide, Privacy center (C137) | "Signed in as … Sign out" chip in the top bar; Settings at the bottom of the sidebar | different (place) | established | Looks bottom-left for the account and Settings | S |
| D30 | Chat | message rendering | A centred date line opens the chat; the user's message is a bubble on the right; a step's commands show as **one collapsed row** with a terminal icon (its expanded state was not captured); the answer is plain text; code blocks carry a language label and two icons, one of them copy; under each reply sit a copy icon, a branch-shaped icon (tooltip not captured; read as fork) and the reply's time; a round arrow scrolls to the bottom (C120–C123). File changes and "Worked for" lines were not in the captured chat (§9) | User bubble on the right; **every command is its own row** with "Open output" (`App.tsx:3950`); edited files as their own rows; under the reply a copy icon and a "Changes in this turn" row with Revert, Edit, Fork from here, Edit in a new thread (`O:work-thread`) | different (shape) | established (command row, reply actions); inferred (expanded commands, file changes) | A long run fills the screen with command rows where Codex shows one line | M |
| D31 | Review | labels and placement | Commit or push from the review area; Review opens diffs (S9, S1) | GitBar Commit / Push / Update / Merge / PR / Work on main; Review pane labels Commit, Push, Pull request (`O:work-review`) | different (name, shape) | inferred (no capture of their review pane yet) | Unknown until captured | — |
| D32 | Sign-in | node sign-in | Sign-in in the browser (S4) | Username and password in the app (node accounts dialog) | different (behaviour) | established | Deliberate: owner decision 2026-11-19, auth exactly as Codex except that the credentials are typed in the app and the sign-in screen also offers creating an account (§6) | — |
| D33 | Home | Ask | No equivalent in Codex mode; the product switch moves to the vendor's general chat app (C10) | Ask: a second space with its own threads (`O:ask-*`) | extra (ours) | established | Tabs at the top of the sidebar look foreign | M (see Q3) |
| D34 | Chat | chat header | Title on the left; on the right a "…" menu, a changes-list icon (a popover with the project and its change counts, C125) and the side-panel toggle. The "…" menu: Rename Ctrl+Alt+R, Pin Ctrl+Alt+P, New side chat Ctrl+Alt+S, Fork ›, Add scheduled task…, Share, Copy ›, Open in new window, Open in ›, Archive Ctrl+Shift+A (C120, C124) | Title and path, then a row of icons and chips (fork, own window, branch, Hand off, folder, notes, working count, node); no "…" in the header; the thread's menu sits on its sidebar row: Rename, Mark unread, Open in a window of its own, Copy link, Recap in a saved copy, Export…, Move to a new section…, Delete for good… (`O:work-thread`, `O:thread-more-menu`) | different (place, shape, name) | established | Looks for "…" at the top right to rename, pin or archive the open chat | M |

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
│──│   website            │          (our heading)                         │
│⎇ │ Recents              │                                                │
│  │   Fix the flaky …    │     ┌──────────────────────────────────────┐   │
│  │   Log every retry …  │     │(Choose project ▾) (This computer ▾)  │   │
│  │                      │     ├──────────────────────────────────────┤   │
│  │ ┌ Getting started ┐  │     │ (our placeholder)                    │   │
│  │ │ 0 of 5   ▢ ▢ ▢   │  │     │ [+] (✋ Ask for approval ▾)            │   │
│  │ └─────────────────┘  │     │          (model · effort ▾)   🎤 (●) │   │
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
│ (our placeholder)                                          │
│ [+]  (✋ Ask for approval ▾)       (model · effort ▾)   🎤 (●) │
└────────────────────────────────────────────────────────────┘
[+] ▾  Add: Files and folders · Work in a project · Goal · Plan mode · Sketch
       Plugins: (ours, from the plugin list)
(✋ … ▾)  (our question heading)                     Learn more
          Ask for approval   – one line
          Approve for me     – one line
          Full access        – one line, warning colour
```

- "Choose project ▾" opens: Search projects, the project list (or an empty-state line of ours),
  **+ New project** (C13).
- The location chip lists "This computer" and, ours only, the paired nodes (§6).
- Our "Read only" profile is not in the picker (Q6).

### 4.3 Sidebar views: Activity, Scheduled, Customize (D12–D14, D25, D26)

```
Activity (bell on)        Scheduled (rail)          Customize (rail)
┌──────────────────┐      ┌──────────────────┐      ┌──────────────────┐
│ Ragon ▾   🔔 🔍   │      │ Scheduled     🔍 │      │ Customize     🔍 │
│ [✎ New chat]     │      │ [+ New task]     │      │ Plugins          │
│ (first section) …│      │ Upcoming     ⚲   │      │ Skills           │
│  (our empty      │      │  (our empty      │      │ Installed        │
│   line)          │      │   line)          │      │  (our empty line)│
└──────────────────┘      └──────────────────┘      └──────────────────┘
main: unchanged           main: (our heading)        main: Plugins page
                          + suggestion cards         (Search, Add ▾, tabs)
```

Night Shift stays our scheduler, with the scheduling model DESKTOP_PARITY §9.5 item 7 decided; only
its page changes to this Scheduled layout, its tasks listed under Upcoming (§6). The activity view
mirrors C102: the attention list is its first section, and its "…" menu holds Show (Priority
section, Pinned, Scheduled), Mark all as read and Archive chats. Codex shows no timeline there. The
timeline keeps its content and stays the second tab of our Activity page in the main area (§9.5
item 3); that page is one of the spaces in the rail's More menu, where Codex lists the spaces not
on the rail (C34), and a Quick action in the search palette (§6, Q5).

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
│  │   Voice              │                                  │
│  │   Mini & Pets        │                                  │
│  │   Keyboard shortcuts │                                  │
│  │ Integrations         │                                  │
│  │   Plugins            │                                  │
│  │   Browser            │                                  │
│  │ Coding               │                                  │
│  │   Hooks · Connections│                                  │
│  │   Git · Worktrees    │                                  │
│  │ Archived             │                                  │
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
"Ragon", after Codex's "Archived", so every group above keeps Codex's order (§6). Our "Pets" page
is renamed "Mini & Pets"; "Project and terminal" folds into General (where Codex keeps the
terminal location, S7), and a Configuration page holds the approval policy and sandbox setting, as
in C60.

### 4.6 Menus (D17–D20)

```
File: New Window · New Chat Ctrl+N · Open Folder… Ctrl+O · Close Ctrl+W · Settings… Ctrl+, · Quit Ctrl+Q
View: Toggle Sidebar Ctrl+Shift+S · Toggle Bottom Panel Ctrl+J · Open Terminal Ctrl+` ·
      Toggle navigation panel Ctrl+Shift+E · Switch between Chat and tabs Ctrl+Alt+B · Find Ctrl+F ·
      Previous Chat Ctrl+Shift+[ · Next Chat Ctrl+Shift+] · Back Ctrl+[ · Forward Ctrl+] ·
      Zoom In · Zoom Out · Actual Size · Toggle Full Screen F11
Edit: unchanged (standard roles; the same set as C19)
Help: Documentation · Keyboard Shortcuts Ctrl+/ · What's New · Troubleshooting · Show Logs (ours) · About
```

Help's System Status, Send Feedback, Task Manager and Start Performance Trace are left out until we
have those functions.

Ask and Work leave the File menu if Q3 is answered with the product switch.

### 4.7 Chat (D30, D34)

```
┌ (title) ──────────────────────────────────────────────  … ☰ ▯▯ ┐
│                          (date line)                           │
│                                     ( user message )           │
│ ▸ (commands row, collapsed)                                    │
│ (answer text)                                                  │
│ ┌ (language) ────────────────────────────── ⧉ ┐                │
│ │ code                                        │                │
│ └─────────────────────────────────────────────┘                │
│ ⧉ ⑂ (time)   then ours: Revert · Edit · Edit in a new thread   │
│                               ↓                                │
│ (composer)                                                     │
└────────────────────────────────────────────────────────────────┘
… → Rename Ctrl+Alt+R · Pin Ctrl+Alt+P · New side chat Ctrl+Alt+S · Fork › ·
    Add scheduled task… · Copy › · Open in new window · Archive Ctrl+Shift+A ·
    ── ours: Mark unread · Recap in a saved copy · Export… · Move to a new section… · Delete for good…
```

- The header keeps only the title at the left and "…", the changes list and the side-panel toggle at
  the right; our chips move to the status button (R9).

---

## 5. Requirements

Each requirement names the rows it closes and an acceptance check. "e2e" means a Playwright test in
`desktop/electron/e2e/` against the stand-in data (`stand-in.ts`), run with `npm run e2e`; a new
file `ui-match.e2e.ts` holds them. "unit" means vitest in `desktop/ui` (`npm test`). Selectors are
accessible names, so the checks survive restyling.

**Stage 1: the first look**

- **R1** (D1) Work with nothing selected shows the composer under a heading.
  *Check (e2e):* start with the stand-in, select nothing; `getByRole("textbox", { name: "Message" })`
  is visible and enabled, and a `heading` element is visible in the main area above it. The
  heading's words are ours and are not checked.
- **R2** (D2) A project without a folder keeps the composer. The row above it shows that the
  project has no folder and an **Add folder** button that opens Edit project. The first message
  either runs as a chat with no workspace or asks for the folder in place (Q1 decides which). Builds
  on the 0.9.9.1 branch (`fix/app-folderless-project`, under review again, not on `main`): keeps its
  notice, its **Add folder** and its sidebar mark, in whatever wording that branch lands with.
  *Check (e2e):* stand-in with a project that has no folders; select it; the Message textbox is
  visible and enabled; `getByRole("button", { name: "Add folder" })` is visible.
- **R3** (D4, D3) A row above the composer holds a project chip and a location chip. The project
  chip reads "Choose project" with no project and the project's name with one; its popover has a
  search field, the projects (or an empty-state line), and **New project**.
  *Check (e2e):* click `getByRole("button", { name: "Choose project" })`; the popover has
  `getByRole("searchbox", { name: "Search projects" })` and `getByRole("menuitem", { name: "New project" })`;
  choosing "fetcher" changes the chip's name to "fetcher".
- **R4** (D3) The sidebar has no path text field. Creating a project works from the project chip,
  from **+ › Work in a project**, from **File › Open Folder…** (Ctrl+O) and from a **+** beside the
  Projects header. *Check (e2e):* `getByRole("textbox", { name: "Project folder" })` has count 0;
  each of the four entry points opens the project dialog or a folder picker (bridge stub records the call).
- **R5** (D6) The approval picker shows "Ask for approval", "Approve for me", "Full access", each
  with a one-line description of our own, in that order, under a heading and a "Learn more" link to
  our docs. Full access uses the warning colour. Air-gapped keeps Full access disabled with its
  reason (today's rule, `store.ts:485`). *Check (unit):* `permissionChoices(...)` labels equal that
  list in order; *(e2e):* the picker's options have those names.
- **R6** (D7) The model chip shows the model and the chosen effort ("qwen3.8-27b · Medium"); its
  popover keeps our effort choices until where Codex chooses effort is settled (§9). *Check (unit):*
  the chip's label for a session with effort "high" ends with the effort's name; *(e2e):* choosing
  another effort in the popover changes the chip's accessible name.
- **R7** (D5) "+" replaces the paperclip and opens a menu with an "Add" group (Files and folders,
  Work in a project, Plan mode, plus Goal and Sketch once those exist) and a "Plugins" group listing
  installed plugins. The separate Plan chip goes. *Check (e2e):* `getByRole("button", { name: "Add" })`
  opens a menu containing menuitems "Files and folders", "Work in a project", "Plan mode".
- **R8** (D8) In the composer's bottom row the mic comes right after the model chip and the send
  button is last. The placeholder stays ours (§6). *Check (e2e):* in the composer's toolbar, the
  last button is "Send" and the one before it is the mic button.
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
  review; the avatar at the bottom. Each icon has a tooltip with its name. More opens a menu of the spaces not on the rail, each with a pin (C34); ours lists Activity. *Check (e2e):*
  `getByRole("navigation", { name: "Spaces" })` contains buttons named "Home", "Scheduled",
  "Customize", "More", "Code review" in that order, then the avatar button; "More" opens a `menu`
  holding "Activity".
- **R12** (D11) Sidebar body order: New chat, Projects (with + and the project list), Recents.
  *Check (e2e):* the sidebar's headings, top to bottom, are "Projects", "Recents".
- **R13** (D12, D13) A bell button in the sidebar header, and Ctrl+Alt+U, toggle the activity view
  inside the sidebar; the main area does not change. Its first section is the attention list that
  DESKTOP_PARITY §9.5 item 3 made Activity's main tab. The section's "…" menu holds Show (Priority
  section, Pinned, Scheduled, each a check), Mark all as read and Archive chats, as in C102. Our
  Activity page (attention list and timeline tabs) opens in the main area from the rail's More menu
  (R11) and the palette (R14).
  The filter that reads "Ask" keeps its name only if Q3 keeps Ask. *Check (e2e):* note the main
  area's content; click the bell; the sidebar holds a list region whose first heading is the
  attention list's, and the main area's content is unchanged; its "More" button opens a `menu` whose
  first items are "Priority section", "Pinned", "Scheduled", "Mark all as read", "Archive chats";
  Ctrl+Alt+U restores the normal sidebar.
- **R14** (D14) A search button in the sidebar header opens a centred palette with a **Search
  chats** field, the chats, a **Quick actions** group (New chat, Open folder, then ours: Activity) and **Settings**; the
  in-sidebar search field goes. The first nine chats show the key that opens them (Ctrl+1…9 in
  our mode, Alt+1…9 if Q3 adds the C66 mode). *Check (e2e):* `getByRole("button", { name: "Search" })` in the sidebar header
  opens a `dialog` holding `getByRole("searchbox", { name: "Search chats" })` and options "New chat"
  and "Open folder"; typing a chat title leaves that chat in the list.
- **R15** (D17) The menu bar is visible by default on Linux and Windows. *Check (e2e):* the main
  window's `isMenuBarVisible()` is true (Electron `BrowserWindow`).
- **R16** (D18–D21) File, View and Help menus have the entries and accelerators of §4.6, taken from
  `keymap.json` so the two cannot drift. New Window has no accelerator; Ctrl+Shift+N is unbound
  (Q9). `keymap.json` gains Copy last code block (Ctrl+Shift+;) and keeps S2's number mode
  (Ctrl+1…9 chats, Alt+1 / Alt+2 for the product switch's entries in the order shown); the C66 mode
  comes as a Number shortcuts setting together with a tab strip (Q3). *Check (e2e):* `Menu.getApplicationMenu()` read
  through the test hook lists the View and Help items of §4.6 in order with those accelerators;
  *(unit):* every menu item's accelerator equals its `keymap.json` entry.

**Stage 3: pages**

- **R17** (D23) Settings is a full page in the main window: the rail stays, the sidebar becomes the
  Settings navigation with a search field at the top and the groups of §4.5, in that order. Ctrl+,
  and the avatar menu open it; Esc or the rail's Home leaves it. *Check (e2e):* Ctrl+, shows
  `getByRole("navigation", { name: "Settings pages" })` inside the sidebar (not in a
  `role="dialog"`); its group headings are "Personal", "Integrations", "Coding", "Archived",
  "Ragon", in that order; typing "worktree" in its search leaves only "Worktrees".
- **R18** (D25) Customize: the rail entry turns the sidebar into Customize (Plugins, Skills,
  Installed) and the main area into the selected page. Settings › Plugins has the tabs Apps, MCPs
  and Skills, and MCP servers are added there; Hooks and Import move to Settings (Coding › Hooks,
  Personal › Import). *Check (e2e):* rail "Customize" shows sidebar items "Plugins", "Skills";
  Settings › Plugins has tabs "Apps", "MCPs", "Skills"; Settings has "Hooks" and "Import" pages; the
  old "Skills and tools" row is gone.
- **R19** (D26) Scheduled: the rail entry turns the sidebar into Scheduled (search, New task,
  Upcoming) and the main area into a page that invites a new task when nothing is selected. Night
  Shift's tasks list under Upcoming; the Night Shift window setting moves to Settings › Ragon ›
  Night Shift. The scheduling model (DESKTOP_PARITY §9.5 item 7) does not change. *Check (e2e):*
  rail "Scheduled" shows `getByRole("button", { name: "New task" })` and heading "Upcoming" in the
  sidebar.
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

- **R23** (D34) The chat header has a "…" button at the top right, beside the changes and
  side-panel icons. Its menu: Rename Ctrl+Alt+R, Pin Ctrl+Alt+P, New side chat Ctrl+Alt+S, Fork ›,
  Add scheduled task…, Copy ›, Open in new window, Archive Ctrl+Shift+A, in that order; our extra
  entries (Mark unread, Recap in a saved copy, Export…, Move to a new section…, Delete for good…)
  follow after a separator. Share and Open in › are left out until we have them. Ours, not captured
  in Codex: the sidebar row's "…" shows the same list. *Check (e2e):* open a thread; the header's
  `getByRole("button", { name: "More" })` opens a `menu` whose first eight items are those names in
  order; Ctrl+Alt+R starts renaming the open chat.
- **R24** (D30) A step's commands show as one collapsed row; opening it shows our per-command rows
  (each keeps "Open output"; the expanded look is ours until captured, §9). Under each finished
  reply: copy, fork and the reply's time, in that order; our Revert, Edit and Edit in a new thread
  follow them. *Check (e2e):* a stand-in turn that runs two commands shows one button with
  `aria-expanded="false"` and no command row; under the reply, buttons "Copy" and "Fork from here"
  precede a `time` element.

**Pending** (on inferred rows; written now so the check is ready, binding once the row is
established):

- **R22** (D28) A recoverable app-server error (a turn fails, a resume fails, a reconnect) is a toast;
  the full error page stays only for "the server cannot start". *Check (e2e):* stand-in makes
  `turn/start` fail once; a `role="status"` toast appears and the chat stays on screen.

Rows D24 and D31, and the inferred parts of D7 and D30, get requirements once their captures are taken or read (§9).

---

## 6. Deliberate differences and why

| What | Why | Where it goes |
|---|---|---|
| Our name, logo, colours, icons, fonts, illustrations | Brand; we never copy artwork | Everywhere; the layout matches, the art does not |
| Headings, placeholders, descriptions, empty-state lines, tooltips | Copy text is ours; only names of functions and shortcuts match (§0) | Everywhere; the checks of §5 test that the element exists, not its words |
| Number keys follow S2's mode (Ctrl+1…9 chats, Alt+1 / Alt+2 Ask / Work) | Codex offers two modes; S2 documents this one, C66 shows the other. We have no tab strip for the other mode yet (D21) | Q3 |
| The product switch says "Ragon ▾" and lists Ask and Work in that order, so Alt+1 / Alt+2 follow the order shown as in S2 (Q3) | We have no second vendor product; Ask is ours | Sidebar header, where Codex has its switch |
| Air-gapped switch | Ragon-only; owner feature | One entry in the status button's popover and Settings › Ragon; disabled Full access keeps its reason in the approval picker |
| Node health, working count | Ragon-only (local nodes) | One status button at the top right (R9) |
| Activity timeline | Ragon-only (DESKTOP_PARITY §9.5 item 3); Codex's activity view has none (C11, C102) | A main-area page, listed in the rail's More menu and the palette's Quick actions (R11, R13, R14, Q5) |
| Location chip lists paired nodes | Ragon-only (nodes) | The "This computer" chip's menu, under "This computer" |
| Night Shift | Ragon-only | Inside Scheduled (R19), not its own page |
| Messengers | Ragon-only | Settings › Ragon |
| Sign-in with username and password | Owner decision 2026-11-19: auth exactly as Codex except that the credentials are typed in the app and the sign-in screen also offers creating an account | Unchanged |
| Read only permission | We have it; Codex's picker does not | Q6 |
| Vendor-only places (the vendor's space, cloud computer, passwords, billing, the cloud pages) | We have no such service | Left out, not faked |
| Approve for me | DESKTOP_PARITY §9.5: runs with a local reviewer | Same name and place as Codex |

---

## 7. Stages

Ordered by what a Codex user notices first; each stage is shippable on its own.

1. **First look** (R1–R10): composer always, project and location row, composer
   chips and names, empty top bar, "chat". About 2 weeks. Closes the owner's finding (D1, D2) first.
2. **Navigation** (R11–R16): rail, sidebar order, bell, search palette, visible menus with the full
   View and Help menus, number shortcuts. About 1–2 weeks.
3. **Pages** (R17–R20): Settings page, Customize, Scheduled, Getting started. About 2 weeks.
4. **Inside a chat** (R21, R23, R24, then R22 and the rows still inferred once captured): side
   panel, chat header menu, chat rendering, then toasts and review. About 2 weeks plus the browser work in DESKTOP_PARITY.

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
| File changes and "Worked for" lines in a chat (D30; C120–C123 show commands only) | A Codex chat that edited files |
| The review / diff pane and its buttons (D31) | Open a chat with changes, click Review |
| Recoverable errors (D28) | Not capturable without causing one; leave inferred |
| Where effort is chosen (D7; C110 shows only the model list with one model installed) | Open the model chip on a box with two models, then the effort word on the chip |
| Their Appearance page row by row against ours (D24) | C55, C56 are taken; compare them with `O:settings-appearance` |
| What a step's commands row shows when opened (D30) | Click the commands row in a chat that ran commands |
| The Fork › and Copy › submenus and Open in › of the chat's "…" menu (D34) | Hover each entry in that menu |
| A project row's "…" menu in the sidebar | Hover a project, click "…" (needs a project) |

---

## 10. Relation to other work

- **0.9.9.1** (branch `fix/app-folderless-project`, under review again, not on `main` when this
  was written): adds the folderless notice, **Add folder** and the sidebar mark. R2 keeps all of
  that, in whatever wording lands, and adds the composer; it lands after 0.9.9.1.
- **DESKTOP_PARITY §9.3** rows 13–40 are features (browser, Approve for me's reviewer, export,
  several windows); this spec only places them. **§9.5** decisions are not reopened here: item 3
  (Activity's attention list first, timeline second) and item 7 (Night Shift's scheduling model)
  keep their content; R13 and R19 change only where they sit.
