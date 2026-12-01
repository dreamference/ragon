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
- **K###, KS##, KC#: screens taken with the screenshot tool** (`cdpshots.py` in the private
  app-shots repository) from the same installed Codex app on 2026-12-01, headless through the app's
  debugging port, at 1440x900, in Codex mode, light theme: K001–K092 one walk of the whole app
  (92 screens), KS01–KS10 a second walk of Settings (it reached Settings › Plugins, which the first
  walk missed), KC1–KC4 one open chat and its menu. Each screen comes with a JSON of its controls
  (role, label, place), account content replaced by placeholders. Private like the C## captures;
  cited by number only.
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

**Ours.** The code on `origin/main` (d8819c61d; the rows new in §3 checked again on 10b5e8eba) under `desktop/ui/src` and `desktop/electron/src`,
cited as `file:line`, and screenshots of every screen at 1440x900 and 1024x768, dark and light,
taken with the e2e stand-in data and the UI dev server (no build). Screenshots are cited by scenario
name (`O:work-empty`); the set lives in the job's scratch folder, not in the repository.
**Y###** are screens of our installed desktop app (0.9.9) taken with the same tool on 2026-12-01:
33 screens, Ask's start screen and everything reachable from it (one question, its menu, every
Settings page, Skills and tools, Activity, Scheduled, the model menu). **Y034–Y039** are our Work
view in the same installed app, taken afterwards on a private headless compositor (nothing on the
owner's display): Work with its project rows (Y034), a thread with its header and composer (Y035),
the Review pane beside the thread with a real diff (Y036), the pane's New tab menu (Y037), a
terminal tab in the right pane (Y038) and the thread view with the pane closed (Y039). Work rows
cite these where a row named a stand-in scenario, and the code otherwise. Where a Y### screen and `origin/main` differ, the row says
so; none of the rows in §3 found such a difference.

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
   the bottom). Our back / forward arrows and sidebar toggle sit in the main area's header bar, not
   in the title row (the menu bar is hidden).
5. Composer differences: no project / location row above the box, a paperclip instead of "+",
   "Workspace" instead of "Ask for approval", a model chip that hides the effort.
6. "thread" everywhere (Codex: "chat").
7. Settings is a modal (Codex: a full page with its own navigation and search).
8. First run is a modal over the app (Codex: a window of its own with steps before the app, then a
   "Getting started" card in the sidebar).

---

## 3. Every UI inconsistency, screen by screen

The complete list. One table per screen group, in the order a user meets them: window frame and
menu bar, sidebar, home, thread view, composer, Settings tab by tab, menus, dialogs, empty states,
keyboard shortcuts shown in the UI, then the screens only Codex has and the screens only we have.
Columns: **#** · **was** (the row's number in the first draft, D1–D57, which §4, §5, §9 and the
questions file still cite; "—" for a row new in this version) · **element** · **Codex shows** (with
its source) · **ours shows** (with its source) · **change** (what to do) · **goes to** (the requirement,
section or question that holds the detail; "see U#" when another row covers it) · **size** (S < 1 day, M 1–3 days, L > 3 days; "—" when nothing is
to be built). "Keep" in the change column means a deliberate difference (§6). Where ours is cited
from the installed app (Y###), `origin/main` was checked for the same element; where they differ,
the row says so. Every row is established (§0) unless its change column says "inferred" or "not
established"; those rows point to §9.

### 3.1 Window frame and menu bar

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U1 | D35 | back, forward, sidebar toggle | In the title row, left of the menu names: Back, Forward, Hide sidebar (K001, C02). Back turns active after leaving Home (C30). On the Settings page the sidebar toggle is gone (K028, C50) | The same three buttons exist, but at the left of the main area's header bar, under the hidden menu bar, beside the page title (`App.tsx:3294–3297`; Y001). Still shown on Settings, which is a dialog | Move the three into the title row, left of the menu names, once the menu bar shows (U2); hide the toggle on Settings | R25 | S |
| U2 | D17 | menu bar | Always visible: File, Edit, View, Help (K001–K005) | Hidden; Alt shows it (`work.ts` `autoHideMenuBar`) | Show it always | R15 | S |
| U3 | D18 | File menu | New Window; New Chat Ctrl+N; New Temporary Chat Ctrl+Shift+N; Open Folder… Ctrl+O; Close Ctrl+W; Settings… Ctrl+,; Log Out; Quit Ctrl+Q (K002) | New Window **Ctrl+Shift+N**; New Thread Ctrl+N; Open Folder… Ctrl+O; Ask Alt+1; Work Alt+2; Settings…; Quit (`shell.ts:31–69`); no Close, no Log Out | Codex's entries, names, order and keys; Ask / Work move out of File (Q3) | R16, Q9 | S |
| U4 | D19 | View menu | Toggle Sidebar Ctrl+Shift+S; Toggle Bottom Panel Ctrl+J; Toggle Pinned Summary; Open Terminal Ctrl+\`; Toggle navigation panel Ctrl+Shift+E; Switch between Chat and tabs Alt+Ctrl+B; Browser ›; Find Ctrl+F; Previous / Next Chat Ctrl+Shift+[ / ]; Back Ctrl+[; Forward; Zoom In, Zoom Out, Actual Size; Toggle Full Screen F11 (K004) | Full screen only (`shell.ts`), although `keymap.json` has most of these keys | Codex's entries in Codex's order, wired to our existing actions; Toggle Pinned Summary waits for U30 | R16 | S |
| U5 | D20 | Help menu | Documentation, Keyboard Shortcuts Ctrl+/, What's New, Troubleshooting, System Status, Send Feedback, Task Manager, Start Performance Trace, About (K005) | Show Logs only, and only when that action exists (`shell.ts:67`) | Documentation, Keyboard Shortcuts Ctrl+/, What's New, Troubleshooting, About; our Show Logs under Troubleshooting | R16 | S |
| U6 | D16 | top of the main area | Almost empty: one icon at the top right that opens the side panel's New tab (K001, C02) | A header bar with the page title, Incognito and Sign out (Y001); in a Work chat a row of chips (working count, node, signed-in name, air-gapped, context, fork, pop-out, branch, Hand off, folder, Review) that wraps to two rows at 1440 (`O:work-thread`) | Empty the top: chips move into the places U7, U8, U42, U104 and §6 name; one side-panel icon at the top right | R9, §6 | M |
| U7 | — | Incognito | A File-menu entry New Temporary Chat Ctrl+Shift+N; no switch in the window (K002) | An Incognito switch in the header bar on Ask's start screen (Y001; `App.tsx:3302`) | Keep the function; offer it as File › New Temporary Chat with Codex's key, and take the switch out of the header | Q9 | S |
| U8 | D29 | Sign out | In the avatar menu (Log out) and File › Log Out (K027, K002) | A Sign out button in the header bar (Y001) | Move to the avatar menu and File (U3, U62) | R9, R26 | S |

### 3.2 Sidebar

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U9 | D10 | icon rail | A narrow rail left of the sidebar: Home, Space (vendor-only), Scheduled, Plugins (the Customize view), Explore "…", a separator, Code Review; the avatar at the bottom (K001). Explore opens a pin list (U65) | No rail; Scheduled, Activity, Skills and tools and Settings are rows at the bottom of the sidebar (Y001) | Add the rail with Home, Scheduled, Customize, Explore and the avatar; our extra places go in Explore | R11 | L |
| U10 | — | rows at the bottom of the sidebar | None: those places are on the rail and in the avatar menu (K001) | Scheduled, Activity, Skills and tools, Settings (Y001) | Remove once U9 and U62 exist | R11 | S |
| U11 | D9 | top of the sidebar | The mode switch "Codex ▾" (a menu of the vendor's products), then a bell (View activity) and a search icon (K001, C10) | Ask / Work tabs (Y001, Y003), Alt+1 / Alt+2 | Keep Ask (§6), shown in Codex's place: a switch "Work ▾ / Ask" where Codex has its mode switch; add the bell and the search icon beside it | Q3, §6 | M |
| U12 | D11 | sidebar body | **New chat** and **Quick chat**; **Projects** with a "…" and **Add new project** (+); **Recents** with a "…" and a new-chat icon; the Getting started card at the bottom (K001, K092) | New thread (Work) or New question (Ask); Files from answers; a search field; New project; a "Project folder" path field; Recent; one group per folder (Y001, Y003) | Codex's order and names; Projects and Recents as sections with their own "…" and "+"; the path field goes (U28) | R12 | M |
| U13 | — | Quick chat | A Quick chat button beside New chat (K001), Ctrl+Alt+N | None in the sidebar; our Quick Entry is a global shortcut set in General | A Quick chat button beside New chat that opens Quick Entry; what Codex's button opens is not established (§9) | — | S |
| U14 | — | section options menus | Projects' "…": Organize sidebar ›, Sort chats by › (K087). Recents' "…": Organize sidebar ›, Sort chats by ›, Projects (a check), New section (K088) | A "Chronological" toggle beside the search field (Y003) | Replace the toggle by the two "…" menus with Codex's entries; the entries of Organize sidebar › and Sort chats by › are not established (§9) | — | M |
| U15 | D40 | a chat's row | On hover two icons, Pin chat and Archive chat, at the row's right (K001, C120–C122) | A "…" button that opens the thread's menu (`O:thread-more-menu`); in Ask, Pin and Archive are buttons in the open question's header (Y005) | Pin and Archive on the row's hover; the "…" goes to the chat header (U63) | R27 | S |
| U16 | D12 | Activity | The bell turns the sidebar itself into an activity view; the main area stays; the bell's label becomes "Turn off activity view"; the view has an options "…" (K085, C11, C102) | An Activity row at the bottom of the sidebar opens a **modal dialog** over the app with two tab buttons, Needs you and What the agent did (Y008, Y009; on main too: `ActivityView.tsx:33–34`) | The bell toggles the sidebar into the view; no dialog | R13 | M |
| U17 | D13 | Activity filters | Show: Priority section, Pinned, Scheduled; Mark all as read; Archive chats (C102, S5) | Needs you / What the agent did, then Work, Ask, Pinned, Scheduled and Mark all as read (Y008) | Codex's names in the options "…" menu; the What-the-agent-did timeline stays ours (U99) | R13, Q3 | S |
| U18 | D26 | Scheduled | The rail's Scheduled turns the sidebar into Scheduled (search, New task, a filter menu Active / Paused / Completed); the main area shows a heading that invites a new task and suggestion cards (K019–K021) | A modal dialog with a task form (project, task, test command, repeat, node, attempts, Queue, Run now) and lists Inbox, Repeating, Queued, Archive (Y007) | Codex's layout: sidebar list with New task and the filter menu, the form opens from New task; our Night Shift fields stay inside that form | R19 | M |
| U19 | D25 | Customize (plugins, skills, MCP servers, hooks, import) | The rail's Plugins turns the sidebar into Customize (search installed plugins, Plugins, Skills) and the main area shows the page (K022–K024). MCP servers sit under Settings › Plugins (U57); Hooks and Import are Settings pages (U58, U46) | A "Skills and tools" modal dialog with tab buttons Skills, Plugins, MCP servers, Apps, Hooks, Import (Y010–Y014) | Split as Codex does: a Customize view for plugins and skills; MCP servers, Hooks and Import into Settings | R18 | M |
| U20 | D41 | Customize › Plugins | A sticky header (search, Refresh, Manage, **Add ▾**); tabs Public / Personal; sections of plugins, each with Install (K022, C34, C98, C99e); a plugin's own page (C99) | Skills and tools › Plugins: a marketplace source field, Add marketplace, a plugin search, Remove the marketplace, Install (Y011) | Codex's header and tabs; our marketplaces move under Add ▾ | R28 | M |
| U21 | D42 | Customize › Skills | Search skills; tabs Installed / System; a grid of skills, a "See … and N more" link (K023, K024); a skill opens a dialog with a toggle, Uninstall and Try now (C99h) | Skills and tools › Skills: a line on how to use a skill and the list with Turn off / Turn on (Y010) | Codex's grid, tabs and skill dialog | R28 | M |
| U22 | D36 | Getting started card | A card at the bottom of the sidebar: Getting started, a count, a progress bar, five steps, Checklist actions "…", Collapse checklist (K001, C40) | None; first-run hints live in the welcome modal (`O:work-first-run`) | Add the card with our own steps | R20 | S–M |
| U23 | D15 | the word for a conversation | "chat": New chat, Search chats, Archived chats, Pin chat, Archive chat (K001, K028) | "thread" in Work, "question" in Ask: New thread, New question, Search threads, Search questions, Archived threads (Y001, Y003, Y015) | "chat" in every label of Work; Ask's word is Q2 | R10, Q2 | M |

### 3.3 Home

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U24 | D1 | composer with nothing selected | A centred mark and heading with the composer under it, always (K001, K092) | Ask's start screen has a heading and the composer (Y001); Work with nothing selected has no composer, only a hint to pick a project (`App.tsx:3058`; `O:work-empty`) | Work's start screen gets the heading and the composer; a chat can start outside any project | R1, R29 | M |
| U25 | D2 | project with no folder | The composer stays; a folder is added through Edit project (S1) | No composer and a line that reads as broken (`O:work-project-no-folder`) | The composer stays; the missing folder is said in the composer's row with a button | R2, Q1 | M |
| U26 | D4 | row above the composer | Two tabs: Choose project and Work in (This computer, Cloud, Remote) (K001, K089, K090). Not shown in an open chat (KC3) | None; the location is a chip in the top bar (`O:work-thread`) | Add the row with Choose project and Work in; our nodes take the place of Cloud and Remote | R3 | M |
| U27 | D27 | first run | Before the main window, a window of its own with one question, radio choices, a free-text choice, a checkbox, a Continue button that stays disabled, three steps (C01) | A welcome modal over Ask with four choices and Not now (`O:work-first-run`) | A window of its own with steps, before the main window | R20 | M |
| U28 | D3 | how a project is created | Choose project › New project (K089); File › Open Folder… Ctrl+O (K002); Add new project beside Projects (K001); the palette's Open folder (K086) | A New project button opening a modal and a "Project folder" path field in the sidebar (Y003; `O:work-new-project-dialog`); File › Open Folder… | Codex's four ways; the path field goes | R3, R4; §9 | M |

### 3.4 Thread view

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U29 | D34 | chat header | The title on the left; at the right **Chat actions** "…", **Toggle summary**, the side-panel icon (KC3, C120) | Title and path, then Pin, Archive, More, Fork, Continue in a project, Pop out, Files, Open the folder (Y005); in Work the real thread (Y035) shows the title cut short, the path, then Fork, Pop out, Open and Review; branch, Hand off, notes, working count and node are in the code only (`O:work-thread`) | Title, then Chat actions "…" (U63), Toggle summary, the side-panel icon; the rest moves into Chat actions or U6's places | R23 | M |
| U30 | — | pinned summary | Toggle summary in the chat header and View › Toggle Pinned Summary (KC3, K004) | None (a saved recap copy exists as a menu entry, Y006) | Add a summary that pins at the top of the chat, toggled from the header; what Codex's summary shows is not established (§9) | — | M |
| U31 | D30 | message rendering | A date line; the user's message as a bubble on the right; a step's commands as one collapsed row; plain-text answer; code blocks with a language label (C120–C123) | User bubble on the right; every command is its own row with Open output; edited files as rows; a "Changes in this turn" row (`O:work-thread`) | One collapsed row per step; the rest as §4.7 | R24; §9 | M |
| U32 | — | per-message actions | Copy message and Fork chat from here under replies; Edit message on the user's last message; on code blocks Copy and Enable word wrap (KC3) | Fork from here, Edit in a new thread, Revert, Edit under the turn's changes row (Y005); no word-wrap button on code blocks | Codex's names (Copy message, Fork chat from here, Edit message) at Codex's places; add word wrap on code blocks; Revert stays ours | — | S |
| U33 | D57 | position in a long chat | A thin rail of ticks at the left of the message column, one per user message, each a "Jump to user message N" button (KC4, C121) | None (Y005) | Add the rail | R36 | S |
| U34 | D22 | side panel | The top-right icon splits the window: a narrow chat column and a right panel with tabs (New tab, +, expand, close), a browser-like tab, Tools (Terminal, New page) (C38, C100; the tool's probe picture of New tab) | The Review icon opens a right pane beside the thread with its own tabs row (a tabs icon, +, Split / Full / Hide); its "New tab" menu offers Terminal and Preview, and a terminal opened there sits in that pane (Y036–Y038); the bottom panel and the Ctrl+T preview are in the code (`O:settings-project-and-terminal`) | One right panel with tabs, opened from the top-right icon | R21 | M |
| U35 | D56 | side panel's "…" menu | Find in page; Print; zoom; device toolbar; screenshot; passwords and autofill ›; Downloads; History; Clear browsing data; Browser settings (C101) | None | Follows the browser work | DESKTOP_PARITY §9.3 | M |
| U36 | D31 | review pane | Commit or push from the review area (S9, S1); no capture of the pane | The pane (Y036) shows a branch and changes chooser, Side by side, Unstaged / Staged / Commit / Branch / Last turn tabs, a branch line, Stage all and Revert all, per file Stage, Revert and Viewed, per hunk Edit, Stage hunk and Revert hunk, a commit message box with Write a message, Include unstaged, Commit, Push, Force, Pull request and an Open files in chooser | Not established (§9) | §9 | — |

### 3.5 Composer

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U37 | D5 | "+" | **Add files and more** "+" opens a menu: Files and folders, Work in a project, Goal, Plan mode, Sketch; then plugins (K001, C14, C106) | Attach (a paperclip, files only) and a separate Plan switch (Y001) | One "+" with Codex's entries; Plan mode moves into it | R7 | M |
| U38 | D6 | approval picker | **Change permissions**: Ask for approval, Approve for me, Full access, each with a line, and Learn more (K091) | None in Ask (Y001); in Work a select Read only / Workspace / Full Access (`store.ts:479–481`) | Codex's three names; Read only moves to Settings › Configuration (U52) | R5, Q6 | S / M |
| U39 | D7 | model and effort | One chip with the model and the effort word ("model · Medium ▾"); its popover lists Select model and the models with a check (K092, C16). The chip also carries the effort levels None, Minimal, Light, Medium, High and one more whose name the capture cut off (K092). Where the level is picked is not established | A chip with the model only; its menu lists the model and a Reasoning effort group with "none (default)" (Y033) | The effort word in the chip; Codex's level names | R6; §9 | S |
| U40 | D8 | placeholder and buttons | A short placeholder; at the right Dictate, then a round Start new voice chat button (K001) | A placeholder naming @, $ and /; Attach, Dictate, the model chip, Plan, Send (Y001) | Codex's order: "+", permissions, model, Dictate, then the send button | R8 | S |
| U41 | D37 | composer in a narrow column | With the side panel open the chips show icons only (C38, C100) | No narrow form | Icons-only form below a width | R21 | S |
| U42 | — | context usage | A General switch "Show context window usage in the composer" (K028) | A context chip in the top bar (`O:work-thread`) | The usage moves into the composer, behind the same switch | — | S |

### 3.6 Settings, tab by tab

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U43 | D23 | container and navigation | A full page replacing the sidebar, 25 entries in four groups: Personal (General, Notifications, Import, Profile, Appearance, Parental controls, Trusted contact, Voice, Configuration, Personalization, Mini & Pets, Keyboard shortcuts, Usage & billing, Account), Integrations (Plugins, Passwords, Computer use, Browser, Cloud computer), Coding (Hooks, Connections, two cloud pages, Code Review, Git, Worktrees), Archived (Archived chats) (K028, C50, C70); every page is also in the search palette (K086) | A modal dialog with 18 flat entries: General, Your documents, Profile, Keyboard shortcuts, Notifications, Appearance, Personalization, Memories, Archived threads, Git, Project and terminal, Worktrees, Browser, Pets, Voice, Suggested prompts, Agents, Node (Y015) | A full page; Codex's groups and order for the pages both have; ours-only pages at the end of the group they fit | R17 | M |
| U44 | D43 | General | Permissions (two switches, Learn more); the projectless chat folder with Change; Default app for opening files (a menu); Language (a searchable list); close-window confirmation; Bottom panel; Prevent sleep while running; plugins in the composer; Plain text composer; context usage; Enter behaviour (Enter / Ctrl+Enter for multiline / Ctrl+Enter always); Queue / Steer; Popout Window hotkey; Default Popout Window to standalone chat; turn-completion notifications (Never / Only when unfocused / Always); permission, question and dot notifications; Notification sound (Default / Classic / None / custom) (K028, K080–K084) | Enter behaviour, Steer / Queue (radio), keep awake, open created documents in a tab, long paste as attachment, Quick Entry and its shortcut, keep in tray, Text size (Y015); notifications on a page of their own; terminal place on Project and terminal | Codex's order and names; the notification switches move here (U45); Default app and Language added | R29 | M |
| U45 | D44 | Notifications | Per feature, delivery to the vendor account: Push, Email, or both, as menus, and Manage tasks (K029, K030) | When a turn ends (radio), approval and question notifications, Send a test notification (Y019) | Our desktop notification settings move to General as in Codex; this page stays only if a remote delivery exists (Q12) | R29, Q12 | S |
| U46 | D50 | Import | A Settings page: Customize ▾ and import from three other coding agents (K031) | Skills and tools › Import: Import the ticked items, Look again (Y014) | Move to Settings › Import | R18 | S |
| U47 | — | Profile | A showcase page: Edit profile, Invite a friend, Share profile, display name, username; token activity Daily / Weekly / Cumulative; insights (K032) | Profile: statistics from this machine's session files (`bridge.ts:500`; Y017) | Codex's layout for the statistics part (activity with Daily / Weekly / Cumulative, insights); the account parts have no counterpart | — | S |
| U48 | D24 | Appearance | Theme with Import and Copy; a code-theme menu; an accent menu (Default, Blue, Green, Yellow, Pink, Orange, Purple, Black, Custom); background and ink colours with a colour dialog (Color and Hue sliders); a UI-font menu listing the system's fonts; Advanced (K033–K037) | System / Light / Dark radios; Accent, Background and Text colour fields; Interface font and Code font text fields; Save the theme to a file; Back to Ragon's own (Y020) | Codex's controls: named accent list, colour dialog, font menus; "Text" becomes Codex's word | R30 | S–M |
| U49 | D45 | Voice | Microphone (System default), Language (Auto-detect and a list), a voice with a Choose a voice dialog, a voice-chat hotkey, Manage recordings (K040–K043) | Words to spell as written (Y029); dictation on this machine | Microphone and Language menus; voice chat stays without counterpart | R31; §6 | S |
| U50 | D48 | Mini & Pets | Show mini; Start new chat; Start voice chat; Hide activity; Customize; Refresh; Create pet; a gallery of pets with descriptions (K054) | "Pets": size and look radios, a picture of your own (Y028) | The name "Mini & Pets"; the gallery form | R17 | S |
| U51 | D49 | Keyboard shortcuts | Search shortcuts; Search by keystrokes; the Number shortcuts menu (Ctrl+1–9 for Tabs / for Chats); per row Change and Clear; several keys per action; a mouse-modifier menu (Unassigned, Ctrl+Click, Alt+Click, Ctrl+Shift+Click) (K055–K057) | Search shortcuts with a by-keys mode (`SettingsDialog.tsx:303`; Y018), one Change per row; no Clear, one key per action, no mouse modifiers | Clear per row, several keys per action, mouse modifiers; the Number shortcuts menu once tabs exist | R34 | M |
| U52 | D46 | Configuration | A profile menu and Open config.toml; Approval policy (On request / Never ask); Sandbox (Read only / Workspace write / Full access); Web search (Disabled / Cached / Indexed / Live); Output detail; Reasoning summary (Auto / Concise / Detailed / None); dependencies with Diagnose and Reinstall (K044–K050) | No such page; approval only in the composer; config.toml named on Worktrees | Add the page with the entries our engine supports | R32, Q6 | M |
| U53 | D47 | Personalization and memory | One page: memory switches and where memory lives, Delete; custom instructions; a base style and tone menu (Default, Professional, Friendly, Candid, Quirky, Efficient, Cynical); switches for fast answers, suggested prompts, web search and more (K051–K053) | Two pages: Personalization (Personal instructions, Save; Y021) and Memories (a switch, Delete the memories; Y022) | One page in Codex's order; Memories becomes its block | R33 | S |
| U54 | — | Suggested prompts | A switch "Enable suggested prompts" on Personalization (K051) | A Settings page of its own (Y030) | A switch on Personalization; our list behind it | — | S |
| U55 | D51 | Git | Branch prefix; Merge / Squash; Always force push; Create draft pull requests; Inline / Detached; Auto-merge when ready; Pull request watch instructions; Commit instructions; Pull request instructions (K076) | Branch prefix; Commit message instruction; review Inline / Detached; Pull request description instruction (Y024); force-with-lease push (`O:settings-git`) | Codex's names and order; the missing switches where our engine has the function | R35 | S |
| U56 | D51 | Worktrees | Tabs General / Environments; Worktree root; Always fetch upstream; Automatically delete old worktrees; Auto-delete limit; Refresh; Environments asks for a project (K077, K078) | Worktree root; Worktrees kept (Y026) | Codex's names and tabs | R35 | S |
| U57 | D25 | Plugins (in Settings) | Tabs Apps / MCPs / Skills with counts; Search apps; an Enable switch per row; Browse directory; Add ▾ with Create plugin, Add a marketplace, Add MCP server (KS08, KS09, C83, C84) | No such page; MCP servers are a tab of Skills and tools with Add an MCP server, Read the servers again, Install from a file… (Y012) | Add the page; MCP servers move here; Add ▾ with Codex's three entries | R18 | M |
| U58 | D25 | Hooks | A Settings page in Coding with Reload hooks (K070, C85) | A tab of Skills and tools (Y010) | Move to Settings › Hooks | R18 | S |
| U59 | D53 | Browser | Browser on/off; where links open; Clear browsing data; screenshots in annotations (Always include / Only on drag selection); downloads; history access (Always ask / Always allow / Disable); site permissions (Requires approval / Always allow / Block); full CDP access (K062–K066) | A site to block, Block, Clear the preview's cookies, storage and cache (Y027) | Follows the browser work | DESKTOP_PARITY §9.3 | L |
| U60 | D52 | Archived chats | "Archived chats": the list or an empty-state line (K079, C92) | "Archived threads": the list with Unarchive (Y023) | The name | R10, R17 | S |
| U61 | D54 | Connections | Tabs Control this PC / SSH, each with Add and an empty state (K071) | None; our Node page lists model nodes (Y032) | Keep (§6) | Q13 | — |

### 3.7 Menus

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U62 | D29 | avatar menu | Avatar at the bottom of the rail; menu: account line, Usage, Show Mini Alt+Super+P, Invite a friend, Settings Ctrl+,, Help ›, Log out (K027, C137) | No avatar; Sign out in the header bar, Settings at the bottom of the sidebar (Y001) | Avatar with Settings, Help › and Log out; our node account line on top | R9, R26 | S |
| U63 | D34 | chat actions menu | Rename Ctrl+Alt+R, Pin Ctrl+Alt+P, New side chat Ctrl+Alt+S, Fork ›, Add scheduled task…, Share, Copy ›, Open in new window, Open in ›, Archive Ctrl+Shift+A (KC4) | More: Rename, Mark unread, Open in a window of its own, Copy link, Recap in a saved copy, Export…, Continue in a project…, Move to project ›, Delete for good… (Y006); no keys shown | Codex's entries, names, order and keys; Copy › holds our copy entries; ours-only entries (Recap, Export, Delete for good) after a separator | R23 | M |
| U64 | D9 | mode switch menu | The vendor's products, the current one checked (C10) | None | Keep (§6); Ask / Work in this place (U11) | Q3 | — |
| U65 | D10 | Explore "…" | A dialog of places not on the rail (Projects, Sites, Maps, other assistants, Code Review), each with Pin to sidebar / Unpin from sidebar (K025, C35) | None | The same list for our places (Activity, Files from answers, Skills and tools) | R11 | S |
| U66 | — | sidebar row menu | None: Pin and Archive on hover, the rest in the chat header's menu (K001, KC4) | The row's "…" (`O:thread-more-menu`) | Removed with U15 and U63 | see U15 | — |

### 3.8 Dialogs

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U67 | D14 | search palette | A search icon in the sidebar header opens a centred palette: Search chats; the chats with their project at the right and Alt+1…Alt+9; Quick actions (New chat Ctrl+N, Open folder Ctrl+O); every Settings page (K086, K008) | A Search threads / Search questions field in the sidebar body (Y001, Y003); our Command menu has a key but no palette in this place | The palette, opened from the icon | R14 | M |
| U68 | — | views opened as modal dialogs | Activity, Scheduled, Customize and Settings are views of the sidebar or full pages; nothing covers the app (K019, K022, K028, K085) | Activity, Scheduled, Skills and tools, Settings and Files from answers open as modal dialogs with a Close button over the app (Y004, Y007, Y008, Y010, Y015) | Pages and sidebar views, as U16, U18, U19, U43 | see those rows | — |
| U69 | D3 | new project | Choose project opens a list with Search projects and New project (K089) | A New project modal (`O:work-new-project-dialog`) | Codex's list and its New project | R3, R4 | S |
| U70 | — | colour, language and voice dialogs | A colour dialog with Color and Hue sliders (K036); a searchable language list (K081); Choose a voice with Cancel / Done (K043) | Text fields for colours (Y020); no language list; no voice choice | With U44, U48, U49 | see those rows | — |
| U71 | D28 | non-fatal errors | Toasts (S8) | A full error page with Start again when the server exits (`O:error-server-exit`) | Inferred; R22 pending | R22; §9 | M |
| U72 | D32 | sign-in | Sign-in in the browser (S4) | Username and password in the app (`O:signin-*`) | Keep (owner decision 2026-11-19) | §6 | — |

### 3.9 Empty states

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U73 | — | no projects | Under Projects a grey "No projects" line (K092) | No section; the Work sidebar shows Recent and the path field (Y003) | The Projects section with its empty line | — | S |
| U74 | D26 | Scheduled with no task | A heading that invites a task, a line and suggestion cards (K019) | The task form and empty lists (Y007) | Codex's empty state; the form behind New task | see U18 | — |
| U75 | D41 | a tab with nothing in it | Customize › Plugins › Personal with no plugin: an empty-state panel (C99e); Settings › Plugins › Apps lists its apps with counts (KS08) | Skills and tools › Apps shows nothing at all, not even a line (Y013) | An empty-state line with what to do on every empty tab | — | S |
| U76 | D52 | Archived chats with none | An empty-state line after a loading state (C92b) | An empty list (Y023) | An empty-state line | — | S |
| U77 | — | activity with nothing | An empty-state line in the priority section (C11) | Needs you with nothing pending: not captured | Check when U16 is built | §9 | — |

### 3.10 Keyboard shortcuts shown in the UI

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U78 | D21 | number keys | Number shortcuts set to "Ctrl+1–9 for Tabs" on the captured box (K056): Ctrl+1…9 focus tabs, Alt+1…9 switch chats (shown in the palette, K086) | Ctrl+1…9 go to threads, Alt+1 / Alt+2 switch Ask / Work (`keymap.json`) | The Number shortcuts setting; Alt+1…9 for chats; Ask / Work elsewhere (Q3) | R16, Q3 | S |
| U79 | — | keys shown in menus | Menu entries show their keys at the right (K002, K004, K027, KC4) | The thread's More menu shows none (Y006) | Show the key beside every entry that has one | — | S |
| U80 | — | action names on the Keyboard shortcuts page | Codex's names (K055): Mark as unread, Toggle pin, Previous / Next chat, Next chat needing attention, Go to recent chat 1–6, Select effort, Open recent models, Open project picker, Approve request, Decline request, Toggle activity view, Switch between Chat and tabs, Focus browser address bar, Open browser tab, Browser back / forward, Reload / Force Reload Browser Page, Copy conversation path, Copy deeplink, Copy working directory, Undo / Redo last action, Clear all unreads, Open side chat, Show keyboard shortcuts, Open command menu | Ours (`keymap.json`): Mark unread, Pin thread, Previous / Next thread or tab, Next thread waiting for you, Recent thread 1–6, Model and effort picker, Recent models, Project picker, Approve, Decline, Activity view, Thread or tabs, Address bar, Open a preview tab, Preview back / forward / reload, Reload the previewed page without its cache, Copy the conversation's path, Copy a link to this thread, Copy the working directory, Undo / Redo the last app action, Clear unread indicators, Side chat, Keyboard shortcuts, Command menu | Rename ours to Codex's names, same key | R16 | S |
| U81 | — | actions Codex lists that we lack | New Temporary Chat, Quick chat, New standalone chat, Copy last code block, Focus tab 1–9, Previous / Next tab, Previous / Next recently viewed chat, Focus main chat, Open Changes tab, Reopen closed tab, Close Tab, Close other tabs, Full view, Toggle browser panel, Toggle navigation panel, Send message in background, Focus content controls, Go to line, Search Files…, list formatting, Show Mini (K055); 99 actions on 118 key rows in all | 87 actions | Add those whose function we have (temporary chat, quick chat, copy last code block, tab and panel actions once the panel exists, send in background); the page-editor and canvas actions have no counterpart | R16 | M |
| U82 | — | actions only we list | — | Switch to Ask / Work, New question, Thread with no project, font size bigger / smaller / reset, Find in thread / next / previous, Cycle layout, Comment mode, Show or hide the pet, Restore the previous prompt, Stop the running turn, Edit the previous message, Toggle / Clear terminal, File tree, Review | Keep, with Codex-style names | §6 | — |
| U83 | D14 | Alt+1…9 beside chats | The palette shows Alt+1…Alt+9 beside the first nine chats (K086) | No such hint | With U67 | see U67 | — |

### 3.11 Screens Codex has that we lack

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U84 | D39 | Space | A rail place with its own sidebar (New page, All, Pages, Sites, Images, Recents, Spaces, Trash), templates, a page editor with Insert, File and icon menus, an activity dialog (K006–K018) | None | Keep (§6) | §6 | — |
| U85 | D38 | Code review place | A rail entry; blank when the tool captured it (K026, KS10); a set-up page for hosted repositories (C99l) | Review is a pane inside a chat | Q11; §9 | R11, Q11 | — |
| U86 | D55 | Settings › Usage & billing | Overview / Analytics, plans, credits, auto-reload (K058, K059) | None | Keep (§6) | §6 | — |
| U87 | D55 | Settings › Account | opens outside the app; denied by the tool (K028 lists it) | None | Keep (§6) | §6 | — |
| U88 | D55 | Settings › Parental controls | Add family member, Learn more (K038) | None | Keep (§6) | §6 | — |
| U89 | D55 | Settings › Trusted contact | Add contact (K039) | None | Keep (§6) | §6 | — |
| U90 | D55 | Settings › Passwords | Search passwords, Refresh (K060) | None | Keep (§6) | §6 | — |
| U91 | D55 | Settings › Computer use | an Install button (K061) | None | Keep (§6) | §6 | — |
| U92 | D55 | Settings › Cloud computer | site cookies, Auto approve, Add website with a dialog (K068, K069) | None | Keep (§6) | §6 | — |
| U93 | D55 | Settings › Codex Cloud | tabs Environments / Personal vault, Create environment (K072, K073) | None | Keep (§6) | §6 | — |
| U94 | D55 | Settings › Legacy Codex Cloud | a notice of the new cloud, tabs Environments / Preferences, Unified / Split, branch format (K074, K075) | None | Keep (§6) | §6 | — |
| U95 | D55 | Settings › Code Review (Settings) | opens the code-review place, blank when headless (KS10); hosted review settings in C89 | None | Keep (§6) | §6 | — |
| U96 | — | Quick chat, temporary chat, voice chat | Quick chat (K001), New Temporary Chat (K002), Start new voice chat (K001) | Quick Entry (global shortcut), Incognito (Ask), Dictate | U13, U7; voice chat keeps no counterpart | §6 | — |
| U97 | — | Mini | Show mini in the avatar menu and Mini & Pets (K027, K054) | None (the pet only) | Keep (§6) | §6 | — |

### 3.12 Screens we have that Codex lacks

| # | was | element | Codex shows | ours shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U98 | D33 | Ask | No equivalent in Codex mode (C10) | Ask: its own start screen, questions and composer (Y001, Y002) | Keep; reached from the mode-switch place (U11) | §6, Q3 | — |
| U99 | — | What the agent did | — | A timeline with filters Commands, Files, Tools, Web, Subagents and a project choice (Y009) | Keep, inside the activity view | §6 | — |
| U100 | — | Files from answers | — | A sidebar row opening a dialog (Y004) | Keep; listed in Explore (U65) | §6 | S |
| U101 | — | Your documents | — | Settings page with folders, Rebuild, Remove, Choose…, Add (Y016) | Keep, in Settings › Personal | §6 | — |
| U102 | — | Project and terminal | — | Settings page: command folding, terminal shell, terminal place, editor (Y025) | Merge into General as Codex places these (U44) | R29 | S |
| U103 | — | Agents, Node | — | Settings pages (Y031, Y032) | Keep, in Settings › Coding | §6 | — |
| U104 | D16 | node, air-gapped and working chips | — | Chips in the top bar (`O:work-thread`) | Keep the information; move it into a status popover (§6) | R9 | M |
| U105 | — | Plan switch | Plan mode is an entry of "+" (C14) | A Plan switch in the composer (Y001) | See U37 | see U37 | — |

Rows per group: 3.1: 8 · 3.2: 15 · 3.3: 5 · 3.4: 8 · 3.5: 6 · 3.6: 19 · 3.7: 5 · 3.8: 6 · 3.9: 5 · 3.10: 6 · 3.11: 14 · 3.12: 8; 105 rows in all. The counts include the rows that only point to another row ("see U#") and the rows marked Keep.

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
timeline keeps its content and stays the second tab of our Activity view, today a dialog (Y008; §9.5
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
- **R6** (D7) The model chip shows the model and the chosen effort ("model · Medium"); its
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
  and returns to Home; `getByRole("button", { name: "Hide sidebar" })` hides and shows the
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
| What Codex's Quick chat button opens (U13) | Click Quick chat on the home screen |
| The entries of Organize sidebar › and Sort chats by › (U14) | Open Recents' "…", hover each submenu |
| What Codex's Toggle summary shows in a chat (U30) | Click Toggle summary in a chat with several turns |
| Where effort is picked (U39): the chip's JSON holds the six levels and a "Power" entry that the picture does not show | Click the effort word on the chip; hover "Select model" |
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
