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
  beyond function names goes into the repository. Where several captures share a number, a suffix
  tells them apart (C51-top, C51-bottom, C86g, C99b). The numbers used here:
  C01 first-run window · C02 home window · C10 product switch menu · C11, C104 bell / activity view
  on and off · C12 search palette · C13 "Choose project" popover · C14 and C106 "+" menu · C15,
  C107, C108 approval popover · C16, C17, C109, C110, C113, C114 model chip and its popover ·
  C18/C130 File, C19/C131 Edit, C20/C132 View, C21/C133 Help menu · C22, C39, C134, C136 avatar
  menu, C137 its Help submenu · C30–C32, C94 a vendor-only rail space · C33/C95 Scheduled ·
  C34/C96 Customize › Plugins (More closed), C98 the same scrolled, C99 a plugin's page, C99e the
  Personal tab, C99b, C99c, C99j, C99k Customize › Skills, C99h a skill's dialog · C35 the rail's
  More "…" menu open; C97, C97m a click on More that opened none · C36 the code-review space while
  loading, C99l its set-up page · C37 the side panel opening, C38, C93, C99m, C100 open, C101 its
  "…" menu, C105 closed again · C40, C138, C139 the Getting started card on hover · C99r, C140 a
  new chat · C102 the activity view's "…" menu · C120–C123 an open chat · C124 the chat header's
  "…" menu · C125 the changes-list popover · Settings pages: C50/C86g General (top, with the top of
  the Settings navigation), C51-bottom General (bottom), C52/C53 Notifications, C54 Import,
  C55/C56 Appearance, C57 Parental controls, C58 Trusted contact, C59 Voice, C60/C61 Configuration,
  C62/C63 Personalization, C64/C65 Mini & Pets, C51-top, C66, C67 Keyboard shortcuts, C68–C73
  Usage & billing, C70/C71 the bottom of the Settings navigation, C74, C75, C82–C84 Plugins, C76
  Passwords, C77/C78 Computer use, C79/C80 Browser, C81 Cloud computer, C85 Hooks, C86, C86-ssh
  Connections, C87/C87b and C88/C88b the vendor's two cloud pages, C89/C89b Code Review, C90/C90b
  Git, C91/C91b Worktrees, C92, C92b, C92c Archived chats.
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
   the bottom), and no back / forward arrows or sidebar toggle in the title row.
5. Composer differences: no project / location row above the box, a paperclip instead of "+",
   "Workspace" instead of "Ask for approval", a model chip that hides the effort.
6. "thread" everywhere (Codex: "chat").
7. Settings is a modal (Codex: a full page with its own navigation and search).
8. First run is a modal over the app (Codex: a window of its own with steps before the app, then a
   "Getting started" card in the sidebar).

---

## 3. Difference table

One table per area of the window. Columns: **#** · **element** · **theirs** (capture or
documentation source, then what it shows) · **ours** (scenario `O:…` or code) · **kind** (missing /
different: place, name, order, shape, behaviour / extra) · **how sure** · **what users trip over** ·
**goes to** (the requirement that closes the row, §6 for a deliberate difference, "no counterpart"
for a vendor-only place, §9 for what is still open, a question Q#) · **size** (S < 1 day, M 1–3
days, L > 3 days). Row numbers D1–D34 are those of the first draft; rows from D35 on were added from
the full capture set. A row with "ours not shot" was compared with the code only.

### 3.1 Title bar and menu bar

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D35 | title row | Back and forward arrows and a sidebar toggle at the left of the title row, then the menu bar; window buttons at the right (C02). Back turns active after leaving Home (C30). On the Settings page and in the code-review space the sidebar toggle is not shown (C36, C50) | No back / forward arrows and no sidebar toggle in the title row; the sidebar is hidden by a key (`O:sidebar-hidden`) | missing | established | Looks for back / forward at the top left after leaving a page | R25 | S |
| D17 | menu bar | Visible: File, Edit, View, Help (C02, C18–C21, C130–C133) | Hidden, Alt shows it (`work.ts:59–60` `autoHideMenuBar`) | different (behaviour) | established | Cannot find menu commands | R15 | S |
| D18 | File menu | New Window (no key); New Chat Ctrl+N; New Temporary Chat Ctrl+Shift+N; Open Folder… Ctrl+O; Close Ctrl+W; Settings… Ctrl+,; Log Out; Quit Ctrl+Q (C18, C130). S2 marks the temporary chat as belonging to the vendor's general product | New Window **Ctrl+Shift+N**; New Thread Ctrl+N; Open Folder… Ctrl+O; Ask Alt+1; Work Alt+2; Settings…; Quit (`shell.ts:31–69`) | different (name, order, key) | established | Ctrl+Shift+N opens a window instead of what they expect | R16, Q9 | S |
| D19 | View menu | Toggle Sidebar Ctrl+Shift+S; Toggle Bottom Panel Ctrl+J; Toggle Pinned Summary; Open Terminal Ctrl+\`; Toggle navigation panel Ctrl+Shift+E; Switch between Chat and tabs Alt+Ctrl+B; Browser ›; Find Ctrl+F; Previous/Next Chat Ctrl+Shift+[ / ]; Back Ctrl+[; Forward (no key shown in the menu, although Keyboard shortcuts binds Ctrl+] and the mouse's Forward button to it, C67); Zoom In Ctrl+Shift+=, Zoom Out Ctrl+-, Actual Size Ctrl+0; Toggle Full Screen F11 (C20, C132) | Full screen only (and developer tools in development) (`shell.ts`), although `keymap.json` already has almost all of these keys | missing (menu entries) | established | The keys work but nobody finds them | R16 | S |
| D20 | Edit and Help menus | Edit: Undo, Redo Ctrl+Shift+Z, Cut, Copy, Paste, Delete, Select All (C19, C131). Help: Documentation, Keyboard Shortcuts Ctrl+/, What's New, Troubleshooting, System Status, Send Feedback, Task Manager, Start Performance Trace, About (C21, C133) | Edit: Electron's standard roles (same set). Help: only Show Logs, and only when that action exists (`shell.ts:67`) | different (contents of Help) | established | Looks in Help for the shortcuts list and the docs | R16 | S |
| D16 | top of the main area | Almost empty: a side-panel icon at the top right (C02, C40) | Chips "N working", node, signed-in name and Sign out, "airgapped …", context; fork, pop-out, "local · main", Hand off, folder, Review. Wraps to 2 rows at 1440 in a chat (`O:work-thread`) | extra (ours) | established | Visual noise; the chat starts lower than in Codex | R9, §6 | M |

### 3.2 First run and home

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D27 | first run | **Corrected** (the draft said "no modal"): before the main window, a full window of its own asks one question about the user's work, with a list of radio choices plus a free-text choice, a checkbox, a **Continue** button that stays disabled until a choice is made, and a three-step progress mark (C01). It is not a dialog over the app | A welcome modal over Ask with four choices (open a folder, start with no folder, bring over another agent's setup, ask a question) and **Not now** (`O:work-first-run`, `O:work-first-run-not-now`) | different (shape) | established | A modal over the app instead of a screen of its own before it | R20 | M |
| D36 | Getting started card | A card at the bottom of the sidebar titled "Getting started" with a count, "0 of 4" in C02 and "0 of 5" with an Import step in C10, C11; on hover the count gives way to a "…" button and a collapse chevron (C40, C138, C139) | None; first-run hints live in the welcome modal (`O:work-first-run`) | missing | established | Nothing guides the first steps once the modal is closed | R20 | S–M |
| D1 | composer when nothing is selected | A centred heading with the composer under it, always present (C02, C13–C15). A chat can start outside any project: Settings › General has a folder where such chats keep their data, with **Change** (C50, C86g), and a switch to start new chats outside any project (C51-bottom) | No composer; a one-line hint to pick a project instead (`App.tsx:3058` `canCompose`, text at `:3434`; `O:work-empty`) | missing (behaviour) | established | Opens the app and cannot type; must find "New thread" or a project first | R1, R29 | M |
| D2 | project without a folder | A project does not need a folder (S1, "use local projects"); the composer stays; a folder is added through **Edit project › Add folder** (S1, "organize") | No composer and a line that reads as if the app were broken (owner's finding; `O:work-project-no-folder`). The **0.9.9.1** branch (`fix/app-folderless-project`, under review again, not on `main`) adds a notice that the project has no folder, an **Add folder** button and a "no folder" mark in the sidebar, but still no composer | missing (behaviour); partly addressed on the 0.9.9.1 branch | established | Creates a project, clicks it, sees no way to start | R2, Q1 | M |
| D3 | how a project is created | Four ways: composer chip **Choose project › + New project** (C13); **+ › Work in a project** (C14); **File › Open Folder… Ctrl+O** (C18, S2); **Add new project** beside the chats header, Ctrl+O (S3). The palette's Quick actions has **Open folder** Ctrl+O (C12). Picker Ctrl+Alt+Shift+O (S2). **Edit project** has Add folder / Make primary (S1). What "+ New project" opens next is not established | **New project** button opening a modal, plus a "/path/to/project" text field in the sidebar (`App.tsx:3177`, aria-label "Project folder"; `O:work-new-project-dialog`); File › Open Folder… Ctrl+O (`shell.ts:31–69`) | different (place, shape) | established (entry points); not established (the New project dialog) | Looks for the project chip in the composer; finds a raw path field instead | R3, R4; §9 | M |
| D4 | row above the composer | Two tabs: "Choose project" and "This computer" (location) (C02, C13). In an open chat the row is not there (C120) | None; the location is a "local · main" chip in the top bar (`O:work-thread`) | different (place) | established | Cannot see which project / where a new chat will run | R3 | M |
| D33 | Ask | No equivalent in Codex mode; the product switch moves to the vendor's general chat app (C10) | Ask: a second space with its own threads (`O:ask-*`) | extra (ours) | established | Tabs at the top of the sidebar look foreign | §6, Q3 | M |

### 3.3 Composer

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D5 | "+" / attach | "+" opens a menu: **Add**: Files and folders, Work in a project, Goal, Plan mode, Sketch, each with a hint at the right; **Plugins**: a scrolling list of plugins (C14 shows Browser, Code Review, Visualize, Pages; C106, scrolled, shows Documents, PDF, Spreadsheets, Presentations) | Paperclip (files only); Plan is a separate chip | different (shape) | established | Looks for Plan mode and attachments under "+" | R7 | M |
| D6 | approval picker | "Ask for approval" (default), "Approve for me", "Full access" (warning colour), each with a one-line description, under a question heading with "Learn more" (C15, C107, C108) | Select "Read only / Workspace / Full Access" (`store.ts:479–481`) | different (name, shape) | established | Does not recognise the choices; "Workspace" means nothing to a Codex user | R5, Q6 | S (names) / M (Approve for me, see DESKTOP_PARITY §9.5) |
| D7 | model and effort | **Upgraded**: one chip shows the model **and the chosen effort** as a word ("model · Medium ▾"); clicking either part opens the same "Select model" popover with the models and a check (C16, C17, C109, C113, C114). With one model installed the popover held no effort list (C110), so where effort is chosen stays open | One chip shows the model only; its popover holds the models and the reasoning effort (low / medium / high) (`O:work-thread-model-picker`) | different (shape) | established for the chip; not established for where effort is chosen | Cannot see the effort without opening the popover | R6; §9 | S |
| D8 | placeholder, buttons | A short placeholder; at the right the mic, then a round send / voice button last (C02) | Our placeholder naming @, $ and /; the mic sits left of the model chip | different (order) | established | Minor | R8 | S |
| D37 | composer in a narrow column | With the side panel open the chat column is narrow, the composer's chips are clipped and it shows icons only (C38, C100) | Ours not shot with terminal tabs open beside the chat (D22); the composer has no narrow form | missing (follows D22) | established (theirs) | — | R21 (layout; no check of its own) | S |

### 3.4 Left rail and spaces

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D10 | icon rail | A narrow rail left of the sidebar: Home, (vendor-only space), Scheduled, Customize, More "…", separator, code review; avatar at the bottom (C02, C30–C35, C36). **Corrected source**: More's menu is C35 (the draft said C34): the spaces not on the rail, Projects first, each with a pin that puts it on the rail; Code review shows as pinned. A later click on More opened no menu (C97, C97m; why is open, §9) | No rail; Scheduled / Activity / Skills and tools / Settings are rows at the bottom of the sidebar | missing (shape, place) | established | Looks at the far left for Scheduled and Customize | R11 | L |
| D38 | code-review space | The rail's code-review entry first loads a blank page (C36), then a set-up page that offers **Set up GitHub** and **Set up GitLab** (beta) for a hosted repository (C99l); its Settings page (C89, C89b) is about the vendor's hosted review (repositories, automatic review, trigger, credits). What the space shows once a repository is connected is not established | No such space; review is a pane inside a chat (`O:work-review`) | missing | established (set-up page); not established (connected state) | Clicks the rail's code-review icon and finds nothing | R11, Q11; §9 | — |
| D39 | the vendor-only space | A full-window splash for a vendor-only space (C30–C32, C94) | None | — | established | — | no counterpart (§6) | — |
| D29 | avatar menu | Avatar at the bottom of the rail; menu: account line, Usage, Show Mini, Invite a friend, Settings Ctrl+,, Help ›, Log out (C22, C39, C134, C136). Help › holds What's new, the full changelog, set-up entries for the vendor's phone app and browser extension, Keyboard shortcuts (no key shown there), User guide, Privacy center (C137) | "Signed in as … Sign out" chip in the top bar; Settings at the bottom of the sidebar | different (place) | established | Looks bottom-left for the account and Settings | R9, R26 | S |

### 3.5 Sidebar

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D9 | top of the sidebar | Product switch "Codex ▾" (a menu of the vendor's products, two entries, the current one checked), then bell and search icons (C02, C10) | Ask / Work segmented tabs (`O:work-empty`, `O:ask-empty`), Alt+1 / Alt+2 (`shell.ts`) | different (shape, place) | established | Sees tabs that Codex does not have; no bell, no search icon in the header | Q3, §6 | M |
| D11 | body | **New chat** (a "+" shows on its row on hover, C99r, C140); **Projects** section (an empty-state line with no project, C99r); **Recents** (chat titles; the header shows a collapse chevron on hover, C120); the Getting started card at the bottom (D36) (C02) | New thread; New project; path field; Search threads + Chronological filter; Recent; one group per folder | different (order, name, shape) | established | Projects and Recents are not where expected; "New thread" | R12 | M |
| D40 | a chat's row on hover | Hovering a Recents row shows two icons at its right, **Pin** and **Archive**, and clips the title; a selected row shows none (C120, C121, C122) | The row shows a "…" button that opens the thread's menu (`O:thread-more-menu`); no pin or archive on the row | different (shape) | established | Looks for the one-click archive on the row | R27 | S |
| D12 | Activity | A bell icon in the sidebar header toggles the sidebar itself into an activity view (the main area stays); its tooltip reads "View activity" when off and "Turn off activity view" when on, both with Ctrl+Alt+U (C11, C104); the first section is a priority list with an empty-state line and a "…" menu holding **Show** (Priority section, Pinned, Scheduled, each with a check), **Mark all as read** and **Archive chats** (C11, C102, S5). No timeline was seen | An "Activity" row at the bottom of the sidebar opens a page in the main area with the attention list first and the timeline second (`ActivityView.tsx`; DESKTOP_PARITY §9.5 item 3) | different (place, shape) | established | Clicks the bell that is not there; Activity takes over the main area instead of the sidebar | R13 | M |
| D13 | Activity filter names | Options Work, **Chat**, Pinned, Scheduled; Mark all as read (S5) | Work, **Ask**, Pinned, Scheduled (`ActivityView.tsx:46`) | different (name) | established | Minor (Ask is ours, see §6) | R13, Q3 | S |
| D14 | search | A search icon in the sidebar header opens a centred palette: a **Search chats** field; the chats, each with its project's name at the right and Alt+1…Alt+9 beside the first nine; **Quick actions** (New chat Ctrl+N, Open folder Ctrl+O); **Settings**; the list scrolls (C12). Search chats has no default key (S2) | A "Search threads" field in the sidebar body | different (place, shape, name) | established | Looks for the search icon and the palette; finds a field in the list | R14 | M |
| D15 | the word for a conversation | "chat": New chat, Search chats, Archived chats, Previous/Next chat (C02, C18, C20, C92, S2) | "thread": New thread, Search threads, Archived threads, Previous/Next thread or tab (`keymap.json`, `SettingsDialog.tsx:54`) | different (name) | established | Every label reads as a different product | R10, Q2 | M (many strings, tests) |

### 3.6 Scheduled

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D26 | page | The rail's **Scheduled** turns the sidebar into Scheduled (search, **+ New task**, **Upcoming** with a filter, an empty-state line); the main area shows a heading that invites a new task, a line under it and seven suggestion cards (C33, C95, S6) | Our Scheduled page (Night Shift tasks and runs) in the main area (`O:scheduled`) | different (shape) | established | Different layout for the same idea; Night Shift wording | R19 | M (the scheduler itself: DESKTOP_PARITY §9.5 item 7) |

### 3.7 Customize

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D25 | where plugins, skills, MCP servers, hooks and import live | The rail's **Customize** turns the sidebar into Customize (search; Plugins; Skills; Installed); the main area shows the selected page (C34, C96). **Settings › Plugins** has tabs **Apps / MCPs / Skills** with counts, a search field, a toggle per row, Browse directory and **Add ▾** (C74, C75, C82); the MCPs tab lists Servers (each with settings and a toggle), From plugins and MCP Apps (C83); the Skills tab lists skills with their scope and a toggle (C84). **Hooks** is a Settings page in Coding (C85); **Import** a Settings page in Personal (C54) | A "Skills and tools" page with tabs Skills / Plugins / MCP servers / Apps / Hooks / Import (`O:skills-and-tools`, `O:skills-tab-*`) | different (place, shape, name) | established | Looks for Customize, or for MCP servers under Plugins; finds Hooks and Import in an unexpected place | R18 | M |
| D41 | Customize › Plugins page | A header that stays at the top while scrolling (title, search, refresh, settings, **Add ▾**); tabs **Public** / **Personal**; a banner for the vendor's browser extension; sections of plugins, each row with a "+" to install (C34, C96, C98); the Personal tab has an empty state (C99e). A plugin opens a page of its own: a breadcrumb, Copy link, **Install plugin**, example prompts (C99) | Skills and tools › Plugins: marketplaces from git repositories and folders, **Add marketplace**, an Installed list with Turn off, and per marketplace its plugins with Install or Remove (`O:skills-tab-plugins`) | different (shape) | established | Finds a list of marketplaces instead of a catalogue | R28 | M |
| D42 | Customize › Skills page | The same sticky header with **Add** (no menu); tabs Personal / System; an Installed grid of skills, each with a check, and a "See … and N more" link (C99b, C99c, C99j, C99k). A skill opens a dialog: a toggle, a "…" menu, close, the skill's text rendered, **Uninstall** and **Try now** (C99h) | Skills and tools › Skills: a line on how to use a skill and the list, or an empty-state line (`O:skills-and-tools`) | different (shape) | established | Cannot try or uninstall a skill from where it is listed | R28 | M |

### 3.8 Settings

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D23 | container | A full page that replaces the sidebar with its own navigation; **Search** at the top; four groups (C50, C70, C71, C86–C92): **Personal** (General, Notifications, Import, Profile ↗, Appearance, Parental controls, Trusted contact, Voice, Configuration, Personalization, Mini & Pets, Keyboard shortcuts, Usage & billing, Account ↗), **Integrations** (Plugins, Passwords, Computer use, Browser, Cloud computer), **Coding** (Hooks, Connections, two cloud pages of the vendor, Code Review, Git, Worktrees), **Archived** (Archived chats). Opened from the avatar menu and Ctrl+, (C22, C18) | A modal dialog over the app with 18 flat entries in our own order: General, Your documents, Profile, Keyboard shortcuts, Notifications, Appearance, Personalization, Memories, Archived threads, Git, Project and terminal, Worktrees, Browser, Pets, Voice, Suggested prompts, Agents, Node (`SettingsDialog.tsx:45–64`; `O:settings`) | different (shape, order, name) | established | Looks for a group or a search; finds a modal | R17 | M |
| D43 | General | Top (C50, C86g): **Permissions** (Default permissions and Full access as switches, with Learn more); then Projectless task folder with **Change**, Default file open destination, Language, Confirm before closing a window, Full view by default. Bottom (C51-bottom): Popout Window hotkey, Default to standalone chat; a **Notifications** block (Turn completion notifications with a choice such as "Only when unfocused", switches for permission requests, questions and an unread dot, Notification sound); a last block of playful extras | Enter-key behaviour, Steer / Queue, keep awake, open created documents in a tab, long paste as attachment, Quick Entry and its shortcut, keep in tray, Text size (`O:settings-general`). Where files open and the terminal location are on our "Project and terminal" page (`O:settings-project-and-terminal`); notifications on a page of their own (D44) | different (place, order) | established | Looks in General for notifications, the file-open target and the folder for chats without a project | R29 | M |
| D44 | Notifications page | Per-feature delivery to the vendor account by push and e-mail (C52, C53) | Our Notifications page: when a turn ends (when the window is not in front / always / never), approval and question notifications, a test notification (`O:settings-notifications`) | different (place) | established | Finds desktop notifications on the page Codex uses for account delivery | R29, Q12 | S |
| D24 | Appearance | **Upgraded, compared row by row**: Mode as three thumbnails without labels (system, light, dark); Theme with import, copy and a drop-down of themes; Accent; Background (hex); Foreground (hex); Font; Advanced › (C55, C56) | Theme as three text buttons System / Light / Dark; colours of the dark theme: Accent, Background, Text; Fonts: interface font and code font; save the theme to a file, use a theme file (`O:settings-appearance`) | different (shape, name, order) | established | "Text" where Codex says Foreground; fonts and theme files sit in other places | R30 | S–M |
| D45 | Voice | Microphone, Language; Voice and a voice-chat hotkey; Dictation; Recent recordings (C59) | Dictation on this machine and a word list for spellings (`O:settings-voice`) | different (shape); Codex's voice chat has no counterpart | established | Cannot pick the microphone or the language | R31; §6 (voice chat) | S |
| D46 | Configuration | A profile drop-down and **Open config.toml**; Approval policy, Sandbox settings (with Read only), Web search, Output detail, Reasoning summary; a Workspace Dependencies block with Diagnose and a red Reinstall; the app's version line at the bottom (C60, C61) | No such page; the approval mode is chosen in the composer only (`store.ts:479–481`); config.toml is named on Worktrees (`O:settings-worktrees`) | missing | established | Cannot set the default approval or sandbox in Settings; no place for Read only once the picker matches Codex | R32, Q6 | M |
| D47 | Personalization and memory | Personalization holds memory: a drop-down of where memory lives, Enable, a tool-assisted switch, a red Delete; then **Custom instructions** › the instructions file (C62, C63); C62 is a loading state | Two pages: Personalization (instructions read before a project's AGENTS.md, Save) and Memories (on, read by new threads, written by threads, the remembered items, delete) (`O:settings-personalization`, `O:settings-memories`) | different (place) | established | Looks for memory under Personalization | R33 | S |
| D48 | Mini & Pets | Show mini; a preview; Create pet; a gallery; a hotkey (C64, C65) | "Pets": show the pet, size, look, a picture of your own (`O:settings-pets`) | different (name, shape) | established | Minor | R17 (name) | S |
| D49 | Keyboard shortcuts page | A search field that stays at the top and has a record-keys button; the Number shortcuts drop-down; each row shows its keys as chips, each with edit and delete, and can hold several keys, mouse buttons included; one key can be bound to two actions with no warning (C51-top, C66, C67) | A list by keystroke with a Change button per row; no search, no several keys per row, no mouse buttons (`O:settings-keyboard-shortcuts`) | different (shape) | established | Cannot search the list or record a key to find what it does | R34 | M |
| D21 | keymap | The Number shortcuts setting whose value on the captured box was "Ctrl+1–9 for Tabs": Ctrl+1…9 focus the tabs of the task tab strip, Alt+1…9 switch chats (C66, C67). S2 documents the other mode: Ctrl+1…9 go to chat 1–9 and Alt+1/2/3 switch between the vendor's products in the order shown. Which mode is the default is not established. Named rows: New chat Ctrl+N and Ctrl+Shift+O, New Temporary Chat Ctrl+Shift+N, Quick chat Ctrl+Alt+N, Archive chat Ctrl+Shift+A, New standalone chat Ctrl+Alt+O, Open side chat Ctrl+Alt+S, Copy last code block Ctrl+Shift+; (C51-top, C66); Focus tab 6–9, Go to line Ctrl+L, Back Ctrl+[ and the mouse's Back button, Forward Ctrl+] and the mouse's Forward button, Next tab Ctrl+Tab (C67); Rename Ctrl+Alt+R, Pin Ctrl+Alt+P (C124); the full list in S2 | `keymap.json` follows S2's mode: **Ctrl+1…9 go to threads, Alt+1 / Alt+2 switch Ask / Work** (`goToChat1…9`, `viewAsk`, `viewWork`), and has Rename and Pin with the same keys. Differences: no Number shortcuts setting (we have no tab strip yet); no Copy last code block; no mouse buttons; `newWindow` takes Ctrl+Shift+N; labels say "thread" (`O:settings-keyboard-shortcuts`) | different (key, name) | established | A user of the mode in C66 presses Alt+2 for the second chat and lands in Work; Ctrl+Shift+N opens a window | R16, Q3 | S |
| D50 | Import | Automatic sync and import from three other coding agents (C54) | Skills and tools › Import (`O:skills-tab-import`) | different (place) | established | Looks for Import in Settings | R18 | S |
| D51 | Git and Worktrees | Git (C90, C90b): Branch prefix; merge method Merge / Squash; Always force push; Create draft pull requests; review delivery Inline / Detached; Watch and fix pull requests with auto-merge; Commit instructions; Pull request instructions; saved as typed. Worktrees (C91, C91b): tabs General / Environments; worktree root; Always fetch upstream; Automatically delete; Auto-delete limit; the list of worktrees; Environments asks for a project | Git: branch-name prefix, push with force-with-lease, the commit-message instruction, /review delivery Inline / Detached, a pull-request tab through the GitHub CLI, the pull-request instruction (`O:settings-git`). Worktrees: root, delete the oldest automatically, keep the most recent, count across repositories (`O:settings-worktrees`) | different (name, order); merge method, draft pull requests, watch and fix, fetch upstream, the worktree list and Environments missing | established | Same settings under other names and in another order | R35 | S (names) |
| D52 | Archived chats | A list of archived chats or an empty-state line, after a loading state (C92, C92b, C92c) | "Archived threads": the list with Unarchive (`O:settings-archived-threads`) | different (name) | established | Minor | R10, R17 | S |
| D53 | Browser | Agent control of the browser; where links open; Show full URL; Clear browsing data; History; annotation screenshots; site settings; site tools; a table of agent permissions; developer mode (C79, C80) | Preview-tab settings: sites on the internet and Block, developer mode, clear cookies and cache (`O:settings-browser`) | missing (most entries) | established | — | DESKTOP_PARITY §9.3 (the browser) | L |
| D54 | Connections | Tabs for controlling this computer from elsewhere and for SSH hosts, each with Add and an empty state (C86, C86-ssh) | None; our Node page lists model nodes (`O:settings-node`) | missing | established | — | no counterpart (§6), Q13 | — |
| D55 | vendor-account pages | Usage & billing (C68–C73), Passwords (C76), Computer use (C77, C78), Cloud computer (C81), the two cloud pages (C87, C87b, C88, C88b), Code Review (C89, C89b), Parental controls (C57), Trusted contact (C58), Profile ↗ and Account ↗ | None | — | established | — | no counterpart (§6) | — |

### 3.9 Side panel

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D22 | right panel | The top-right icon splits the window (C37 while opening; C38, C93, C99m, C100 open): a narrow chat column with a "Chat" header, and a right panel with tabs ("New tab" with a close button, **+**, expand, close the panel); a browser-like tab (back, forward, reload, address field, a comment icon, "…"); **Tools**: Terminal Ctrl+\`, New page. C105 shows it closed again. The default terminal location is the bottom panel or the right panel, set in General (S7, S8) | **Corrected**: the terminal opens in the bottom panel by default, and a setting opens terminals as tabs beside the thread (`O:settings-project-and-terminal`); a preview tab opens with Ctrl+T (`O:settings-browser`); Review opens a right pane (`O:work-review`). No panel toggle at the top right, no New tab menu | different (shape) | established | Opens the right panel for the terminal and finds none | R21 | M (see DESKTOP_PARITY §9.3 for the browser itself) |
| D56 | panel's "…" menu | Find in page; Print; a zoom stepper; device toolbar; take a screenshot; passwords and autofill ›; Downloads; History; Clear browsing data; Browser settings (C101) | None | missing | established | — | DESKTOP_PARITY §9.3 (the browser) | M |

### 3.10 Chat

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D34 | chat header | A folder icon and the title on the left; on the right a "…" menu, a changes-list icon and the side-panel toggle (C120–C123). The changes list is a popover with a context label, a "…" and a "Changes" line with added and removed counts (C125). The "…" menu: Rename Ctrl+Alt+R, Pin Ctrl+Alt+P, New side chat Ctrl+Alt+S, Fork ›, Add scheduled task…, Share, Copy ›, Open in new window, Open in ›, Archive Ctrl+Shift+A (C124) | Title and path, then a row of icons and chips (fork, own window, branch, Hand off, folder, notes, working count, node); no "…" in the header; the thread's menu sits on its sidebar row: Rename, Mark unread, Open in a window of its own, Copy link, Recap in a saved copy, Export…, Move to a new section…, Delete for good… (`O:work-thread`, `O:thread-more-menu`) | different (place, shape, name) | established | Looks for "…" at the top right to rename, pin or archive the open chat | R23 | M |
| D30 | message rendering | A centred date line opens the chat; the user's message is a bubble on the right; a step's commands show as **one collapsed row** with a terminal icon (its expanded state was not captured); the answer is plain text; code blocks carry a language label and two icons (wrap and copy); under each reply sit a copy icon, a branch-shaped icon (tooltip not captured; read as fork) and the reply's time; a round arrow scrolls to the bottom (C120–C123). File changes and "Worked for" lines were not in the captured chat (§9) | User bubble on the right; **every command is its own row** with "Open output" (`App.tsx:3950`); a setting can fold every command (`O:settings-project-and-terminal`); edited files as their own rows; under the reply a "Changes in this turn" row with Revert, Edit, Fork from here, Edit in a new thread (`O:work-thread`) | different (shape) | established (command row, reply actions); not established (expanded commands, file changes) | A long run fills the screen with command rows where Codex shows one line | R24; §9 | M |
| D57 | position in a long chat | A thin rail of short ticks at the left of the message column, one per user message; the tick of the part on screen is bright, and it follows the scrolling (C121, C122, C123) | None (`O:work-thread`) | missing | established | Cannot see where in a long chat they are | R36 | S |
| D31 | review pane | Commit or push from the review area; Review opens diffs (S9, S1) | GitBar Commit / Push / Update / Merge / PR / Work on main; Review pane: Split / Full / Hide, Side by side, Unstaged / Staged, Commit, Push, Pull request (`O:work-review`) | different (name, shape) | not established (no capture of their review pane) | Unknown until captured | §9 | — |

### 3.11 Errors and sign-in

| # | element | theirs | ours | kind | how sure | what users trip over | goes to | size |
|---|---|---|---|---|---|---|---|---|
| D28 | non-fatal errors | Resume and chat errors as toasts (S8, 2026-03-16, before the merge) | Server exit replaces the app with a full error page with "Start again" (`O:error-server-exit`) | different (shape) | inferred (confirm against a capture of an error) | The whole window goes away for a recoverable error | R22 (pending); §9 | M |
| D32 | node sign-in | Sign-in in the browser (S4) | Username and password in the app (node accounts dialog; `O:signin-*`) | different (behaviour) | established | Deliberate: owner decision 2026-11-19, auth exactly as Codex except that the credentials are typed in the app and the sign-in screen also offers creating an account | §6 | — |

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
│  │   website            │          (our heading)                         │
│  │ Recents              │                                                │
│  │   Fix the flaky …    │     ┌──────────────────────────────────────┐   │
│  │   Log every retry …  │     │(Choose project ▾) (This computer ▾)  │   │
│  │                      │     ├──────────────────────────────────────┤   │
│  │ ┌ Getting started ┐  │     │ (our placeholder)                    │   │
│  │ │ 0 of 5   ▢ ▢ ▢   │  │     │ [+] (✋ Ask for approval ▾)            │   │
│  │ └─────────────────┘  │     │          (model · effort ▾)   🎤 (●) │   │
│◯ │                      │     └──────────────────────────────────────┘   │
└──┴──────────────────────┴────────────────────────────────────────────────┘
```

- Title row: back and forward arrows and the sidebar toggle left of the menu bar (D35); the toggle
  is not shown on Settings.
- Left rail: Home, Scheduled, Customize, More; avatar at the bottom. The vendor-only space is left
  out (§6); code review stays off the rail (Q11, §6).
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
on the rail (C35), and a Quick action in the search palette (§6, Q5).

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
│  │   Import             │                                  │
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
│  │   Hooks              │                                  │
│  │   Git · Worktrees    │                                  │
│  │ Archived             │                                  │
│  │   Archived chats     │                                  │
│  │ Ragon                │                                  │
│  │   Node · Air-gapped  │                                  │
│  │   Night Shift        │                                  │
│  │   Messengers         │                                  │
└──┴──────────────────────┴──────────────────────────────────┘
```

Pages they have and we do not (Profile, Notifications as account delivery, Parental controls,
Trusted contact, Usage & billing, Passwords, Computer use, Cloud computer, the vendor's cloud
pages, Code Review, Connections) are left out, not faked (§6, D54, D55; Q12, Q13). Our pages without
a Codex counterpart (Your documents, Suggested prompts, Agents) go in the group whose subject they
share (Personal or Coding); Memories folds into Personalization (R33) and our Notifications page
into General (R29), and Node, air-gapped, Night Shift settings and messengers go in a last group
"Ragon", after Codex's "Archived", so every group above keeps Codex's order (§6). Our "Pets" page
is renamed "Mini & Pets"; "Project and terminal" folds into General (where Codex keeps the
terminal location, S7), and a Configuration page holds the approval policy and sandbox setting, as
in C60.

### 4.6 Menus (D17–D20)

```
File: New Window · New Chat Ctrl+N · Open Folder… Ctrl+O · Close Ctrl+W · Settings… Ctrl+, · Quit Ctrl+Q
View: Toggle Sidebar Ctrl+Shift+S · Toggle Bottom Panel Ctrl+J · Open Terminal Ctrl+` ·
      Toggle navigation panel Ctrl+Shift+E · Switch between Chat and tabs Ctrl+Alt+B · Find Ctrl+F ·
      Previous Chat Ctrl+Shift+[ · Next Chat Ctrl+Shift+] · Back Ctrl+[ · Forward (no key shown; Ctrl+]
      still works, C20, C67) · Zoom In Ctrl+Shift+= · Zoom Out Ctrl+- · Actual Size Ctrl+0 ·
      Toggle Full Screen F11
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

- **R11** (D10, D38) An icon rail left of the sidebar: Home, Scheduled, Customize, More; the avatar at
  the bottom. Each icon has a tooltip with its name. More opens a menu of the spaces not on the
  rail, each with a pin that puts it on the rail (C35); ours lists Activity. Codex's code-review
  space (a set-up page for the vendor's hosted review, C99l) has no counterpart and stays off the
  rail unless Q11 decides otherwise. *Check (e2e):* `getByRole("navigation", { name: "Spaces" })`
  contains buttons named "Home", "Scheduled", "Customize", "More" in that order, then the avatar
  button, and no "Code review"; "More" opens a `menu` holding "Activity" with a "Pin" button;
  pinning it adds an "Activity" button to the rail.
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
  Ctrl+Alt+U restores the normal sidebar. The bell's tooltip names its action and the key, and
  changes with the state (C11, C104): hovering it shows a `tooltip` holding "Ctrl+Alt+U", and the
  bell has `aria-pressed="false"` before the click and `"true"` after it.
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
- **R25** (D35) The title row holds back and forward arrows and a sidebar toggle at its left, before
  the menu bar (C02). Back is disabled at Home on start and turns active after leaving it (C30); the
  sidebar toggle is not shown on the Settings page (C50). *Check (e2e):* on start
  `getByRole("button", { name: "Back" })` is disabled; open Scheduled from the rail, Back is enabled
  and returns to Home; `getByRole("button", { name: "Toggle sidebar" })` hides and shows the
  sidebar, and is not visible after Ctrl+,.
- **R26** (D29) The avatar menu holds, in order: the account line, Settings (Ctrl+,), Help ›, Log
  out. Help › holds What's new, Keyboard shortcuts and our user guide. Usage, Show Mini, Invite a
  friend and Help's entries for the vendor's phone app, browser extension and privacy center are
  left out (§6). *Check (e2e):* the avatar button opens a `menu` whose items after the account
  line are "Settings", "Help", "Log out" in that order, "Settings" showing "Ctrl+,"; "Help" opens
  a submenu holding "What's new" and "Keyboard shortcuts".
- **R27** (D40) Hovering a chat's row in Recents shows two buttons at its right, Pin and Archive,
  and clips the title; the selected row shows none (C120–C122). The row's "…" button goes; its
  menu opens on right-click (R23). *Check (e2e):* hover a row that is not selected; inside it
  `getByRole("button", { name: "Pin" })` and `getByRole("button", { name: "Archive" })` are
  visible; the selected row shows neither; clicking Archive removes the row from Recents and lists
  the chat under Settings › Archived chats; right-clicking a row opens a `menu` holding "Rename".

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
- **R20** (D27, D36) First run opens a screen of its own that fills the window before the app,
  not a dialog over it (C01): one question per step with a list of choices, a progress mark of the
  steps, and **Continue**, disabled until a choice is made. The questions and choices are ours
  (today's welcome choices fit the first step; Q14). After it, a "Getting started" card with our
  own steps (for example: pick a model node, open a folder, start a chat, try Ask, set up Night
  Shift) sits at the bottom of the sidebar with a count; on hover the count gives way to a "…"
  button (dismiss) and a collapse chevron (C02, C10, C40, C138, C139). *Check (e2e):* first-run
  stand-in; no `role="dialog"` is open; `getByRole("button", { name: "Continue" })` is disabled,
  choosing a `radio` enables it; after the last step the main window shows
  `getByRole("region", { name: "Getting started" })` with text matching `/^0 of \d+$/`; hovering
  the card shows buttons "More" and "Collapse".
- **R28** (D41, D42) Customize's pages take Codex's shape. Plugins: a header that stays at the top
  (title, search, refresh, **Add ▾** holding our Add marketplace), tabs **Public** and **Personal** (our
  mapping, not Codex's: Public holds plugins from marketplaces, Personal plugins from folders, with
  an empty state), the plugins in
  sections, one per marketplace, each row with a "+" that installs it; a plugin opens a page of its
  own with a back path and **Install plugin** (C34, C96, C98, C99, C99e). Skills: the same header
  with **Add**, tabs **Personal** and **System** (System only if skills ship with the app; ours
  today lists one list, `O:skills-and-tools`), the installed skills as a grid each with a check;
  a skill opens a dialog with an on/off switch, its text rendered, **Uninstall** and **Try now**,
  which puts the skill into the composer (C99b, C99c, C99h, C99j, C99k). *Check (e2e):* rail
  "Customize" › Plugins shows tabs "Public" and "Personal"; a stand-in plugin's row has a button
  named "Install"; clicking the plugin's name shows a heading with its name and a button "Install
  plugin"; Customize › Skills shows a tab "Personal"; clicking a stand-in skill opens a
  `dialog` with buttons "Uninstall" and "Try now"; "Try now" closes it and the Message textbox
  holds the skill's mention.
- **R29** (D43, D44) Settings › General takes Codex's order (C50, C86g, C51-bottom): the default
  permissions stay with Configuration (R32); first the folder for chats without a project with **Change** (once Q1 gives
  such chats a folder), Default file open destination (our "Where files open"), then the Default
  terminal location (from our "Project and terminal"
  page, S7), then a **Notifications** block holding our notification settings (when a turn ends,
  approval and question notifications, the test notification), then our other General rows.
  Codex's Language and Confirm before closing a window are not added; ours has neither today
  (`O:settings-general`). Our
  Notifications page and our "Project and terminal" page go; a Notifications page comes back only
  if Q12 gives it messenger delivery. *Check (e2e):* Settings › General holds controls named
  "Default file open destination" and "Default terminal location", and a group named
  "Notifications" holding "Turn completion notifications"; the Settings navigation has no
  "Project and terminal" and no "Notifications" item.
- **R30** (D24) Settings › Appearance in Codex's order (C55, C56): Mode as three thumbnails (System,
  Light, Dark, by accessible name; no visible label needed), Theme (import, copy to a file, the
  choice of theme), Accent, Background, Foreground (our "Text"), Font (interface and code font),
  then an Advanced section for what remains. *Check (e2e):* `getByRole("radiogroup", { name: "Mode" })`
  holds radios "System", "Light", "Dark"; the page's labels "Theme", "Accent", "Background",
  "Foreground", "Font" come in that order; no control is labelled "Text".
- **R31** (D45) Settings › Voice gains a Microphone choice (the system's input devices) and a
  Language choice for dictation above our dictation settings and word list (C59), each only once
  our dictation can use it; today it has neither (`O:settings-voice`), and until then the page stays
  ours. Voice chat, its hotkey and recent recordings are left out (§6). *Check (e2e), once added:*
  Settings › Voice shows comboboxes "Microphone" and "Language" before the dictation switch.
- **R32** (D46) A Settings › Configuration page (C60, C61): **Open config.toml**, Approval policy
  (the default for the composer's picker, R5), Sandbox settings with Read only among its choices
  (Q6), Web search (the config key our engine already reads; air-gapped keeps it off); further C60 rows only where our config.toml has the key. *Check (e2e):*
  Settings › Configuration has a button "Open config.toml" (the bridge stub records the call), a
  combobox "Approval policy" whose options are those of R5, and a combobox "Sandbox settings" with
  an option "Read only"; changing Approval policy changes the picker's choice in a new chat.
- **R33** (D47) Memories fold into Personalization: a Memory block first (on/off, read by new
  chats, written by chats, the remembered items, delete), then **Custom instructions** with our
  instructions text (C63). *Check (e2e):* the Settings navigation has "Personalization" and no
  "Memories"; Personalization holds the headings "Memory" and "Custom instructions" in that order.
- **R34** (D49) Settings › Keyboard shortcuts lists by action: a search field that stays at the top
  with a record-keys button, the Number shortcuts choice only if Q3 brings the C66 mode now (R16, §6),
  and per row the keys as chips, each
  with edit and delete, several keys per row (C51-top, C66, C67). *Check (e2e):* typing "sidebar" in
  `getByRole("searchbox", { name: "Search shortcuts" })` leaves only rows whose action names the
  sidebar; "Record keys" then Ctrl+Shift+S leaves the "Toggle Sidebar" row; a key chip has buttons
  "Edit" and "Delete"; adding a second key to a row shows two chips; *(unit):* the keymap model
  stores several keys for one action and both trigger it.
- **R35** (D51) Settings › Git and Settings › Worktrees use Codex's names and order for the settings
  we have (C90, C90b, C91, C91b): Git: Branch prefix, Always force push (ours keeps
  force-with-lease and says so in its line), review delivery Inline / Detached, Commit
  instructions, Pull request instructions. Worktrees: the worktree root, Automatically delete,
  Auto-delete limit. Functions we lack (merge method, draft pull requests, watch and fix, fetch
  upstream, the worktree list, Environments) are not shown (§6). *Check (e2e):* Settings › Git
  shows the labels "Branch prefix", "Always force push", "Commit instructions", "Pull request
  instructions" in that order; Settings › Worktrees shows "Automatically delete" before
  "Auto-delete limit".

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
  in Codex: right-clicking the chat's sidebar row shows the same list (the row's "…" goes, R27). *Check (e2e):* open a thread; the header's
  `getByRole("button", { name: "More" })` opens a `menu` whose first eight items are those names in
  order; Ctrl+Alt+R starts renaming the open chat.
- **R24** (D30) A step's commands show as one collapsed row; opening it shows our per-command rows
  (each keeps "Open output"; the expanded look is ours until captured, §9). Under each finished
  reply: copy, fork and the reply's time, in that order; our Revert, Edit and Edit in a new thread
  follow them. *Check (e2e):* a stand-in turn that runs two commands shows one button with
  `aria-expanded="false"` and no command row; under the reply, buttons "Copy" and "Fork from here"
  precede a `time` element.
- **R36** (D57) A thin rail of ticks at the left of the message column, one per user message; the
  tick of the part on screen is bright and follows the scrolling (C121–C123). Clicking a tick
  scrolls to its message (ours; not captured). *Check (e2e):* a stand-in chat with twelve user
  messages shows `getByRole("navigation", { name: "Chat position" })` holding twelve buttons;
  scrolled to the end, the last has `aria-current="true"`; clicking the first brings the first
  user message into view.

**Pending** (on inferred rows; written now so the check is ready, binding once the row is
established):

- **R22** (D28) A recoverable app-server error (a turn fails, a resume fails, a reconnect) is a toast;
  the full error page stays only for "the server cannot start". *Check (e2e):* stand-in makes
  `turn/start` fail once; a `role="status"` toast appears and the chat stays on screen.

The rows and parts still open in §9 (D3's New project, the effort choice of D7, D28, the expanded
commands and file changes of D30, D31, the connected state of D38) get requirements once their
captures are taken.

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
| Vendor-only places: the vendor's space (D39), Usage & billing, Passwords, Computer use, Cloud computer, the two cloud pages, Code Review settings, Parental controls, Trusted contact, Profile ↗ and Account ↗ (D55), Connections (D54), Help's phone-app, browser-extension and privacy-center entries (D29) | We have no such service | Left out, not faked; Connections waits for Q13 |
| Code-review space on the rail (D38) | Codex's space sets up the vendor's hosted review (C99l, C89); our review is a pane inside a chat | Off the rail (R11); Q11 |
| Per-feature push and e-mail delivery (D44) | It needs the vendor's account; our notifications are desktop ones | Desktop notifications in General (R29); messenger delivery only if Q12 asks for it |
| Voice chat, its hotkey and recent recordings (D45) | We have local dictation only | Settings › Voice keeps dictation (R31) |
| Usage, Show Mini, Invite a friend in the avatar menu (D29) | No usage metering, no referral; Codex's Mini window (C64) is not captured beyond its setting, and our Quick Entry is not assumed to be it | Left out of the avatar menu (R26); "Mini & Pets" keeps Codex's page name for our pet (D48) |
| Git and Worktrees functions we lack: merge method, draft pull requests, watch and fix, fetch upstream, the worktree list, Environments (D51) | Not built | Not shown until the function exists (R35) |
| Our pages with no Codex counterpart: Your documents, Suggested prompts, Agents, Node, Air-gapped, Night Shift, Messengers | Ragon functions | Personal or Coding, and the last group "Ragon" (§4.5); Memories, Notifications and Project and terminal fold into Codex's pages (R29, R33) |
| Approve for me | DESKTOP_PARITY §9.5: runs with a local reviewer | Same name and place as Codex |

---

## 7. Stages

Ordered by what a Codex user notices first; each stage is shippable on its own.

1. **First look** (R1–R10): composer always, project and location row, composer
   chips and names, empty top bar, "chat". About 2 weeks. Closes the owner's finding (D1, D2) first.
2. **Navigation** (R11–R16, R25–R27): rail, sidebar order, bell, search palette, visible menus with
   the full View and Help menus, number shortcuts, title-row arrows, avatar menu, row hover buttons.
   About 2 weeks.
3. **Pages** (R17–R20, R28–R35): Settings page, Customize, Scheduled, first run and Getting
   started, Customize's Plugins and Skills pages, then the Settings pages one by one (General,
   Appearance, Voice, Configuration, Personalization, Keyboard shortcuts, Git and Worktrees). About
   3–4 weeks.
4. **Inside a chat** (R21, R23, R24, R36, then R22 and the rows still open once captured): side
   panel, chat header menu, chat rendering, position rail, then toasts and review. About 2 weeks plus the browser work in DESKTOP_PARITY.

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
| What a step's commands row shows when opened (D30) | Click the commands row in a chat that ran commands |
| The Fork › and Copy › submenus and Open in › of the chat's "…" menu (D34) | Hover each entry in that menu |
| A project row's "…" menu in the sidebar | Hover a project, click "…" (needs a project) |
| Whether a chat's row has a menu of its own (R27 moves ours to right-click; C120–C122 show no "…") | Right-click a Recents row |
| What the code-review space shows once a repository is connected (D38; C99l shows the set-up page only) | Connect a test repository in that space, then open it (owner's choice; Q11 may make it moot) |
| Why More opened no menu on a later click (D10; C97, C97m) | Click More from Home, then from an open chat, then twice in a row |
| The Getting started card's steps (D36; C40, C138, C139 show it closed) | Click the card |
| The first-run window's steps after the first (D27; C01 shows step 1 of 3) | Choose an answer on a fresh profile, Continue, capture each step |
| Personalization once loaded (D47; C62 is a loading state, C63 shows the instructions file) | Open Personalization and wait for the memory block |

---

## 10. Relation to other work

- **0.9.9.1** (branch `fix/app-folderless-project`, under review again, not on `main` when this
  was written): adds the folderless notice, **Add folder** and the sidebar mark. R2 keeps all of
  that, in whatever wording lands, and adds the composer; it lands after 0.9.9.1.
- **DESKTOP_PARITY §9.3** rows 13–40 are features (browser, Approve for me's reviewer, export,
  several windows); this spec only places them. **§9.5** decisions are not reopened here: item 3
  (Activity's attention list first, timeline second) and item 7 (Night Shift's scheduling model)
  keep their content; R13 and R19 change only where they sit.
