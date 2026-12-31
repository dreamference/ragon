# Ragon desktop app: matching the Codex app's UI

*Draft, 2026-12-01, not built. Research and spec only; no product code changed. Companion to
[DREAMFERENCE_RAGON_DESKTOP_PARITY.md](./DREAMFERENCE_RAGON_DESKTOP_PARITY.md): that spec lists the
missing **features** (its §9.3 rows 13–40) and records the owner's decisions (its §9.5); this spec
lists where the features Ragon already have **look, sit, are named or behave** differently from the
Codex app, and sets the target for each. Where a row here needs a feature that DESKTOP_PARITY already
lists, the row points there instead of repeating it.*

The owner, 2026-12-01: "the ui of Ragon's app does not match codex app ui". This spec answers that.

---

## 0. Sources and how sure each row is

**Theirs.** Two kinds of source, and nothing else:

- **C##: the owner's own captures** of the Codex app installed on Ragon's primary box (desktop app on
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
  quoted, and Ragon stay Ragon's own wording (§6).
- **S#: the vendor's public Codex documentation** (the desktop-app pages, the commands and
  shortcuts reference, the changelog up to the 2026-11-23 app release). Paths below are relative to
  the documentation site; the job's private notes hold the full addresses.
  S1 `/docs/projects?surface=app` · S2 `/docs/reference/commands` (keyboard shortcuts) ·
  S3 `/docs/reference/troubleshooting` · S4 `/docs/quickstart?surface=app` ·
  S5 `/docs/notifications?surface=app` · S6 `/docs/automations?surface=app` ·
  S7 `/docs/integrated-terminal?surface=app` · S8 `/docs/changelog` ·
  S9 `/docs/code-review?surface=app` · S10 `/docs/reference/settings` ·
  S11 `/docs/artifacts-viewer?surface=app`.

**Ragon.** The code on `origin/main` (d8819c61d; the rows new in §3 checked again on 10b5e8eba) under `desktop/ui/src` and `desktop/electron/src`,
cited as `file:line`, and screenshots of every screen at 1440x900 and 1024x768, dark and light,
taken with the e2e stand-in data and the UI dev server (no build). Screenshots are cited by scenario
name (`O:work-empty`); the set lives in the job's scratch folder, not in the repository.
**Y###** are screens of Ragon's installed desktop app (0.9.9) taken with the same tool on 2026-12-01:
33 screens, Ask's start screen and everything reachable from it (one question, its menu, every
Settings page, Skills and tools, Activity, Scheduled, the model menu). **Y034–Y039** are Ragon's Work
view in the same installed app, taken afterwards on a private headless compositor (nothing on the
owner's display): Work with its project rows (Y034), a thread with its header and composer (Y035),
the Review pane beside the thread with a real diff (Y036), the pane's New tab menu (Y037), a
terminal tab in the right pane (Y038) and the thread view with the pane closed (Y039). Work rows
cite these where a row named a stand-in scenario, and the code otherwise. Where a Y### screen and `origin/main` differ, the row says
so; none of the rows in §3 found such a difference.

**Study 12-01 (both apps, overnight 2026-12-01/02).** **NC:** ids are Codex states and **NO:** ids are
Ragon, taken in one run with the same tool on a private virtual display (nothing on the owner's
screen): Codex 26.930.31730 (the Linux package, in Codex mode) and Ragon 0.9.9 (the installed
package, tag `v0.9.9`, 2c239c672395, on a spare copy of the app data). Each state has pictures at
1440x900 and 1024x768 in dark and light, its DOM, accessibility tree, computed styles, visible text
and the time it took to settle. Codex was compared in its dark theme only, because its window frame
does not follow an emulated light theme. Codex's states are named C#### (the walk), CS-* (one per
Settings page), CC-*/CX-* (composer and chat), CP*/C-* (the sandbox chat and project); Ragon are
O####, OS-*, OC-*/OX-*, OP*/O-*. The same eight harmless prompts went to a throwaway sandbox
project in each app; Codex refused the configured local model, so its chat states stop at that
refusal and the earlier C120–C125 stand for a running chat. 75 pairs of states, matched by
function, were read one by one, and 20 more pairs at 1024x768 for the narrow window (§3.13.13);
every claim about Ragon was checked again against Ragon's own picture. §3.13 holds the rows this added, and §3.14 lists the earlier rows the study saw again. The
pictures and a private review page (one card per difference, with the options) stay in the job's
scratch folder.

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
2. **Ragon does not copy their artwork.** No icon files, logo, fonts, illustrations or copy text beyond
   function names. Ragon's icons, colours, logo and wording of descriptions stay Ragon.
3. **Ragon-only features stay** (air-gapped switch, Night Shift, nodes, messengers, Ask) and sit
   where they disturb the match least: inside a place Codex already has (Settings, a menu, a status
   popover), never as a new permanent element on a screen Codex keeps empty.
4. **No dead ends.** Every screen in which a Codex user would type has a composer. A missing
   prerequisite (no folder, no model, no node) is said in the composer's row with a button that
   fixes it, never by taking the composer away.
5. **Names follow Codex's current names** ("chat", "Scheduled", "Customize", "Ask for approval"),
   not the older ones Ragon copied from earlier builds ("thread", "Automations").
6. **Behaviour before pixels.** Stage order (§7) is what a Codex user notices first, not what is
   easiest.

---

## 2. What a Codex user sees first (summary)

Opening Ragon's app at 1440x900 beside Codex (C02 vs `O:work-empty`), the first differences are:

1. Work with nothing selected shows **no composer**, only a sentence (Codex: a heading and a
   composer, always). Same with a project that has no folder (the owner's finding).
2. A **row of status chips** across the top (working count, node, signed-in name, air-gapped), which
   wraps to two rows at 1440px (Codex: the top is almost empty).
3. **Ask / Work** tabs at the top of the sidebar and a "/path/to/project" text field (Codex: a
   product switch "Codex ▾" with a bell and a search icon; no path field anywhere).
4. **No icon rail** at the far left (Codex: Home, Scheduled, Customize, More, code review; avatar at
   the bottom). Ragon's back / forward arrows and sidebar toggle sit in the main area's header bar, not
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
keyboard shortcuts shown in the UI, then the screens only Codex has and the screens only Ragon has; §3.13 adds what the 12-01 study found and
§3.14 lists the earlier rows it saw again.
Columns: **#** · **was** (the row's number in the first draft, D1–D57, which §4, §5, §9 and the
questions file still cite; "—" for a row new in this version) · **element** · **Codex shows** (with
its source) · **Ragon shows** (with its source) · **change** (what to do) · **goes to** (the requirement,
section or question that holds the detail; "see U#" when another row covers it) · **size** (S < 1 day, M 1–3 days, L > 3 days; "—" when nothing is
to be built). "Keep" in the change column means a deliberate difference (§6). Where Ragon is cited
from the installed app (Y###), `origin/main` was checked for the same element; where they differ,
the row says so. Every row is established (§0) unless its change column says "inferred" or "not
established"; those rows point to §9.

### 3.1 Window frame and menu bar

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U1 | D35 | back, forward, sidebar toggle | In the title row, left of the menu names: Back, Forward, Hide sidebar (K001, C02). Back turns active after leaving Home (C30). On the Settings page the sidebar toggle is gone (K028, C50) | The same three buttons exist, but at the left of the main area's header bar, under the hidden menu bar, beside the page title (`App.tsx:3294–3297`; Y001). Still shown on Settings, which is a dialog | Move the three into the title row, left of the menu names, once the menu bar shows (U2); hide the toggle on Settings | R25 | S |
| U2 | D17 | menu bar | Always visible: File, Edit, View, Help (K001–K005) | Hidden; Alt shows it (`work.ts` `autoHideMenuBar`) | Show it always | R15 | S |
| U3 | D18 | File menu | New Window; New Chat Ctrl+N; New Temporary Chat Ctrl+Shift+N; Open Folder… Ctrl+O; Close Ctrl+W; Settings… Ctrl+,; Log Out; Quit Ctrl+Q (K002) | New Window **Ctrl+Shift+N**; New Thread Ctrl+N; Open Folder… Ctrl+O; Ask Alt+1; Work Alt+2; Settings…; Quit (`shell.ts:31–69`); no Close, no Log Out | Codex's entries, names, order and keys; Ask / Work move out of File (Q3) | R16, Q9 | S |
| U4 | D19 | View menu | Toggle Sidebar Ctrl+Shift+S; Toggle Bottom Panel Ctrl+J; Toggle Pinned Summary; Open Terminal Ctrl+\`; Toggle navigation panel Ctrl+Shift+E; Switch between Chat and tabs Alt+Ctrl+B; Browser ›; Find Ctrl+F; Previous / Next Chat Ctrl+Shift+[ / ]; Back Ctrl+[; Forward; Zoom In, Zoom Out, Actual Size; Toggle Full Screen F11 (K004) | Full screen only (`shell.ts`), although `keymap.json` has most of these keys | Codex's entries in Codex's order, wired to Ragon's existing actions; Toggle Pinned Summary waits for U30 | R16 | S |
| U5 | D20 | Help menu | Documentation, Keyboard Shortcuts Ctrl+/, What's New, Troubleshooting, System Status, Send Feedback, Task Manager, Start Performance Trace, About (K005) | Show Logs only, and only when that action exists (`shell.ts:67`) | Documentation, Keyboard Shortcuts Ctrl+/, What's New, Troubleshooting, About; Ragon's Show Logs under Troubleshooting **12-01:** About opens a small window of its own (name, version, release date, OK); Ragon has no About entry or window (NC:C0011; NO:Yask). | R16 | S |
| U6 | D16 | top of the main area | Almost empty: one icon at the top right that opens the side panel's New tab (K001, C02) | A header bar with the page title, Incognito and Sign out (Y001); in a Work chat a row of chips (working count, node, signed-in name, air-gapped, context, fork, pop-out, branch, Hand off, folder, Review) that wraps to two rows at 1440 (`O:work-thread`) | Empty the top: chips move into the places U7, U8, U42, U104 and §6 name; one side-panel icon at the top right | R9, §6 | M |
| U7 | — | Incognito | A File-menu entry New Temporary Chat Ctrl+Shift+N; no switch in the window (K002) | An Incognito switch in the header bar on Ask's start screen (Y001; `App.tsx:3302`) | Keep the function; offer it as File › New Temporary Chat with Codex's key, and take the switch out of the header | Q9 | S |
| U8 | D29 | Sign out | In the avatar menu (Log out) and File › Log Out (K027, K002) | A Sign out button in the header bar (Y001) | Move to the avatar menu and File (U3, U62) | R9, R26 | S |

### 3.2 Sidebar

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U9 | D10 | icon rail | A narrow rail left of the sidebar: Home, Space (vendor-only), Scheduled, Plugins (the Customize view), Explore "…", a separator, Code Review; the avatar at the bottom (K001). Explore opens a pin list (U65) | No rail; Scheduled, Activity, Skills and tools and Settings are rows at the bottom of the sidebar (Y001) | Add the rail with Home, Scheduled, Customize, Explore and the avatar; Ragon's extra places go in Explore | R11 | L |
| U10 | — | rows at the bottom of the sidebar | None: those places are on the rail and in the avatar menu (K001) | Scheduled, Activity, Skills and tools, Settings (Y001) | Remove once U9 and U62 exist | R11 | S |
| U11 | D9 | top of the sidebar | The mode switch "Codex ▾" (a menu of the vendor's products), then a bell (View activity) and a search icon (K001, C10) | Ask / Work tabs (Y001, Y003), Alt+1 / Alt+2 | Keep Ask (§6), shown in Codex's place: a switch "Work ▾ / Ask" where Codex has its mode switch; add the bell and the search icon beside it | Q3, §6 | M |
| U12 | D11 | sidebar body | **New chat** and **Quick chat**; **Projects** with a "…" and **Add new project** (+); **Recents** with a "…" and a new-chat icon; the Getting started card at the bottom (K001, K092) | New thread (Work) or New question (Ask); Files from answers; a search field; New project; a "Project folder" path field; Recent; one group per folder (Y001, Y003) | Codex's order and names; Projects and Recents as sections with their own "…" and "+"; the path field goes (U28) | R12 | M |
| U13 | — | Quick chat | A Quick chat button beside New chat (K001), Ctrl+Alt+N | None in the sidebar; Ragon's Quick Entry is a global shortcut set in General | A Quick chat button beside New chat that opens Quick Entry; what Codex's button opens is not established (§9) | — | S |
| U14 | — | section options menus | Projects' "…": Organize sidebar ›, Sort chats by › (K087). Recents' "…": Organize sidebar ›, Sort chats by ›, Projects (a check), New section (K088) | A "Chronological" toggle beside the search field (Y003) | Replace the toggle by the two "…" menus with Codex's entries; the entries of Organize sidebar › and Sort chats by › are not established (§9) | — | M |
| U15 | D40 | a chat's row | On hover two icons, Pin chat and Archive chat, at the row's right (K001, C120–C122) | A "…" button that opens the thread's menu (`O:thread-more-menu`); in Ask, Pin and Archive are buttons in the open question's header (Y005) | Pin and Archive on the row's hover; the "…" goes to the chat header (U63) **12-01:** in the installed 0.9.9 a hovered row shows no control at all, no "…" either (NO:OX-row-hover2); Codex's row shows Pin chat and Archive chat (NC:CX-row-hover2). | R27 | S |
| U16 | D12 | Activity | The bell turns the sidebar itself into an activity view; the main area stays; the bell's label becomes "Turn off activity view"; the view has an options "…" (K085, C11, C102) | An Activity row at the bottom of the sidebar opens a **modal dialog** over the app with two tab buttons, Needs you and What the agent did (Y008, Y009; on main too: `ActivityView.tsx:33–34`) | The bell toggles the sidebar into the view; no dialog | R13 | M |
| U17 | D13 | Activity filters | Show: Priority section, Pinned, Scheduled; Mark all as read; Archive chats (C102, S5) | Needs you / What the agent did, then Work, Ask, Pinned, Scheduled and Mark all as read (Y008) | Codex's names in the options "…" menu; the What-the-agent-did timeline stays Ragon (U99) | R13, Q3 | S |
| U18 | D26 | Scheduled | The rail's Scheduled turns the sidebar into Scheduled (search, New task, a filter menu Active / Paused / Completed); the main area shows a heading that invites a new task and suggestion cards (K019–K021) | A modal dialog with a task form (project, task, test command, repeat, node, attempts, Queue, Run now) and lists Inbox, Repeating, Queued, Archive (Y007) | Codex's layout: sidebar list with New task and the filter menu, the form opens from New task; Ragon's Night Shift fields stay inside that form | R19 | M |
| U19 | D25 | Customize (plugins, skills, MCP servers, hooks, import) | The rail's Plugins turns the sidebar into Customize (search installed plugins, Plugins, Skills) and the main area shows the page (K022–K024). MCP servers sit under Settings › Plugins (U57); Hooks and Import are Settings pages (U58, U46) | A "Skills and tools" modal dialog with tab buttons Skills, Plugins, MCP servers, Apps, Hooks, Import (Y010–Y014) | Split as Codex does: a Customize view for plugins and skills; MCP servers, Hooks and Import into Settings | R18 | M |
| U20 | D41 | Customize › Plugins | A sticky header (search, Refresh, Manage, **Add ▾**); tabs Public / Personal; sections of plugins, each with Install (K022, C34, C98, C99e); a plugin's own page (C99) | Skills and tools › Plugins: a marketplace source field, Add marketplace, a plugin search, Remove the marketplace, Install (Y011) | Codex's header and tabs; Ragon's marketplaces move under Add ▾ | R28 | M |
| U21 | D42 | Customize › Skills | Search skills; tabs Installed / System; a grid of skills, a "See … and N more" link (K023, K024); a skill opens a dialog with a toggle, Uninstall and Try now (C99h) | Skills and tools › Skills: a line on how to use a skill and the list with Turn off / Turn on (Y010) | Codex's grid, tabs and skill dialog | R28 | M |
| U22 | D36 | Getting started card | A card at the bottom of the sidebar: Getting started, a count, a progress bar, five steps, Checklist actions "…", Collapse checklist (K001, C40) | None; first-run hints live in the welcome modal (`O:work-first-run`) | Add the card with Ragon's own steps | R20 | S–M |
| U23 | D15 | the word for a conversation | "chat": New chat, Search chats, Archived chats, Pin chat, Archive chat (K001, K028) | "thread" in Work, "question" in Ask: New thread, New question, Search threads, Search questions, Archived threads (Y001, Y003, Y015) | "chat" in every label of Work; Ask's word is Q2 | R10, Q2 | M |

### 3.3 Home

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U24 | D1 | composer with nothing selected | A centred mark and heading with the composer under it, always (K001, K092) | Ask's start screen has a heading and the composer (Y001); Work with nothing selected has no composer, only a hint to pick a project (`App.tsx:3058`; `O:work-empty`) | Work's start screen gets the heading and the composer; a chat can start outside any project | R1, R29 | M |
| U25 | D2 | project with no folder | The composer stays; a folder is added through Edit project (S1) | No composer and a line that reads as broken (`O:work-project-no-folder`) | The composer stays; the missing folder is said in the composer's row with a button | R2, Q1 | M |
| U26 | D4 | row above the composer | Two tabs: Choose project and Work in (This computer, Cloud, Remote) (K001, K089, K090). Not shown in an open chat (KC3) | None; the location is a chip in the top bar (`O:work-thread`) | Add the row with Choose project and Work in; Ragon's nodes take the place of Cloud and Remote | R3 | M |
| U27 | D27 | first run | Before the main window, a window of its own with one question, radio choices, a free-text choice, a checkbox, a Continue button that stays disabled, three steps (C01) | A welcome modal over Ask with four choices and Not now (`O:work-first-run`) | A window of its own with steps, before the main window | R20 | M |
| U28 | D3 | how a project is created | Choose project › New project (K089); File › Open Folder… Ctrl+O (K002); Add new project beside Projects (K001); the palette's Open folder (K086) | A New project button opening a modal and a "Project folder" path field in the sidebar (Y003; `O:work-new-project-dialog`); File › Open Folder… | Codex's four ways; the path field goes | R3, R4; §9 | M |

### 3.4 Thread view

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U29 | D34 | chat header | The title on the left; at the right **Chat actions** "…", **Toggle summary**, the side-panel icon (KC3, C120) | Title and path, then Pin, Archive, More, Fork, Continue in a project, Pop out, Files, Open the folder (Y005); in Work the real thread (Y035) shows the title cut short, the path, then Fork, Pop out, Open and Review; branch, Hand off, notes, working count and node are in the code only (`O:work-thread`) | Title, then Chat actions "…" (U63), Toggle summary, the side-panel icon; the rest moves into Chat actions or U6's places | R23 | M |
| U30 | — | pinned summary | Toggle summary in the chat header and View › Toggle Pinned Summary (KC3, K004) | None (a saved recap copy exists as a menu entry, Y006) | Add a summary that pins at the top of the chat, toggled from the header; what Codex's summary shows is not established (§9) | — | M |
| U31 | D30 | message rendering | A date line; the user's message as a bubble on the right; a step's commands as one collapsed row; plain-text answer; code blocks with a language label (C120–C123) | User bubble on the right; every command is its own row with Open output; edited files as rows; a "Changes in this turn" row (`O:work-thread`) | One collapsed row per step; the rest as §4.7 | R24; §9 | M |
| U32 | — | per-message actions | Copy message and Fork chat from here under replies; Edit message on the user's last message; on code blocks Copy and Enable word wrap (KC3) | Fork from here, Edit in a new thread, Revert, Edit under the turn's changes row (Y005); no word-wrap button on code blocks | Codex's names (Copy message, Fork chat from here, Edit message) at Codex's places; add word wrap on code blocks; Revert stays Ragon | — | S |
| U33 | D57 | position in a long chat | A thin rail of ticks at the left of the message column, one per user message, each a "Jump to user message N" button (KC4, C121) | None (Y005) | Add the rail | R36 | S |
| U34 | D22 | side panel | The top-right icon splits the window: a narrow chat column and a right panel with tabs (New tab, +, expand, close), a browser-like tab, Tools (Terminal, New page) (C38, C100; the tool's probe picture of New tab) | The Review icon opens a right pane beside the thread with its own tabs row (a tabs icon, +, Split / Full / Hide); its "New tab" menu offers Terminal and Preview, and a terminal opened there sits in that pane (Y036–Y038); the bottom panel and the Ctrl+T preview are in the code (`O:settings-project-and-terminal`) | One right panel with tabs, opened from the top-right icon | R21 | M |
| U35 | D56 | side panel's "…" menu | Find in page; Print; zoom; device toolbar; screenshot; passwords and autofill ›; Downloads; History; Clear browsing data; Browser settings (C101) | None | Follows the browser work | DESKTOP_PARITY §9.3 | M |
| U36 | D31 | review pane | Commit or push from the review area (S9, S1); no capture of the pane | The pane (Y036) shows a branch and changes chooser, Side by side, Unstaged / Staged / Commit / Branch / Last turn tabs, a branch line, Stage all and Revert all, per file Stage, Revert and Viewed, per hunk Edit, Stage hunk and Revert hunk, a commit message box with Write a message, Include unstaged, Commit, Push, Force, Pull request and an Open files in chooser | Not established (§9) | §9 | — |

### 3.5 Composer

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U37 | D5 | "+" | **Add files and more** "+" opens a menu: Files and folders, Work in a project, Goal, Plan mode, Sketch; then plugins (K001, C14, C106) | Attach (a paperclip, files only) and a separate Plan switch (Y001) | One "+" with Codex's entries; Plan mode moves into it | R7 | M |
| U38 | D6 | approval picker | **Change permissions**: Ask for approval, `Approve for me`, Full access, each with a line, and Learn more (K091) | None in Ask (Y001); in Work a select Read only / Workspace / Full Access (`store.ts:479–481`) | Codex's three names; Read only moves to Settings › Configuration (U52) **12-01:** owner rule 6 keeps Read only as a fourth choice in this picker, after Codex's three; Ragon is a plain system select with no line per choice (NO:O-permissions-menu; NC:C0026, NC:CX-perm-chat). | R5, Q6 | S / M |
| U39 | D7 | model and effort | One chip with the model and the effort word ("model · Medium ▾"); its popover lists Select model and the models with a check (K092, C16). The chip also carries the effort levels None, Minimal, Light, Medium, High and one more whose name the capture cut off (K092). Where the level is picked is not established | A chip with the model only; its menu lists the model and a Reasoning effort group with "none (default)" (Y033) | The effort word in the chip; Codex's level names | R6; §9 | S |
| U40 | D8 | placeholder and buttons | A short placeholder; at the right Dictate, then a round Start new voice chat button (K001) | A placeholder naming @, $ and /; Attach, Dictate, the model chip, Plan, Send (Y001) | Codex's order: "+", permissions, model, Dictate, then the send button | R8 | S |
| U41 | D37 | composer in a narrow column | With the side panel open the chips show icons only (C38, C100) | No narrow form | Icons-only form below a width | R21 | S |
| U42 | — | context usage | A General switch "Show context window usage in the composer" (K028) | A context chip in the top bar (`O:work-thread`) | The usage moves into the composer, behind the same switch | — | S |

### 3.6 Settings, tab by tab

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U43 | D23 | container and navigation | A full page replacing the sidebar, 25 entries in four groups: Personal (General, Notifications, Import, Profile, Appearance, Parental controls, Trusted contact, Voice, Configuration, Personalization, Mini & Pets, Keyboard shortcuts, Usage & billing, Account), Integrations (Plugins, Passwords, Computer use, Browser, Cloud computer), Coding (Hooks, Connections, two cloud pages, Code Review, Git, Worktrees), Archived (Archived chats) (K028, C50, C70); every page is also in the search palette (K086) | A modal dialog with 18 flat entries: General, Your documents, Profile, Keyboard shortcuts, Notifications, Appearance, Personalization, Memories, Archived threads, Git, Project and terminal, Worktrees, Browser, Pets, Voice, Suggested prompts, Agents, Node (Y015) | A full page; Codex's groups and order for the pages both have; Ragon-only pages at the end of the group they fit | R17 | M |
| U44 | D43 | General | Permissions (two switches, Learn more); the projectless chat folder with Change; Default app for opening files (a menu); Language (a searchable list); close-window confirmation; Bottom panel; Prevent sleep while running; plugins in the composer; Plain text composer; context usage; Enter behaviour (Enter / Ctrl+Enter for multiline / Ctrl+Enter always); Queue / Steer; Popout Window hotkey; Default Popout Window to standalone chat; turn-completion notifications (Never / Only when unfocused / Always); permission, question and dot notifications; Notification sound (Default / Classic / None / custom) (K028, K080–K084) | Enter behaviour, Steer / Queue (radio), keep awake, open created documents in a tab, long paste as attachment, Quick Entry and its shortcut, keep in tray, Text size (Y015); notifications on a page of their own; terminal place on Project and terminal | Codex's order and names; the notification switches move here (U45); Default app and Language added | R29 | M |
| U45 | D44 | Notifications | Per feature, delivery to the vendor account: Push, Email, or both, as menus, and Manage tasks (K029, K030) | When a turn ends (radio), approval and question notifications, Send a test notification (Y019) | Ragon's desktop notification settings move to General as in Codex; this page stays only if a remote delivery exists (Q12) | R29, Q12 | S |
| U46 | D50 | Import | A Settings page: Customize ▾ and import from three other coding agents (K031) | Skills and tools › Import: Import the ticked items, Look again (Y014) | Move to Settings › Import | R18 | S |
| U47 | — | Profile | A showcase page: Edit profile, Invite a friend, Share profile, display name, username; token activity Daily / Weekly / Cumulative; insights (K032) | Profile: statistics from this machine's session files (`bridge.ts:500`; Y017) | Codex's layout for the statistics part (activity with Daily / Weekly / Cumulative, insights); the account parts have no counterpart | — | S |
| U48 | D24 | Appearance | Theme with Import and Copy; a code-theme menu; an accent menu (Default, Blue, Green, Yellow, Pink, Orange, Purple, Black, Custom); background and ink colours with a colour dialog (Color and Hue sliders); a UI-font menu listing the system's fonts; Advanced (K033–K037) | System / Light / Dark radios; Accent, Background and Text colour fields; Interface font and Code font text fields; Save the theme to a file; Back to Ragon's own (Y020) | Codex's controls: named accent list, colour dialog, font menus; "Text" becomes Codex's word | R30 | S–M |
| U49 | D45 | Voice | Microphone (System default), Language (Auto-detect and a list), a voice with a Choose a voice dialog, a voice-chat hotkey, Manage recordings (K040–K043) | Words to spell as written (Y029); dictation on this machine | Microphone and Language menus; voice chat stays without counterpart | R31; §6 | S |
| U50 | D48 | Mini & Pets | Show mini; Start new chat; Start voice chat; Hide activity; Customize; Refresh; Create pet; a gallery of pets with descriptions (K054) | "Pets": size and look radios, a picture of your own (Y028) | The name "Mini & Pets"; the gallery form | R17 | S |
| U51 | D49 | Keyboard shortcuts | Search shortcuts; Search by keystrokes; the Number shortcuts menu (Ctrl+1–9 for Tabs / for Chats); per row Change and Clear; several keys per action; a mouse-modifier menu (Unassigned, Ctrl+Click, Alt+Click, Ctrl+Shift+Click) (K055–K057) | Search shortcuts with a by-keys mode (`SettingsDialog.tsx:303`; Y018), one Change per row; no Clear, one key per action, no mouse modifiers | Clear per row, several keys per action, mouse modifiers; the Number shortcuts menu once tabs exist | R34 | M |
| U52 | D46 | Configuration | A profile menu and Open config.toml; Approval policy (On request / Never ask); Sandbox (Read only / Workspace write / Full access); Web search (Disabled / Cached / Indexed / Live); Output detail; Reasoning summary (Auto / Concise / Detailed / None); dependencies with Diagnose and Reinstall (K044–K050) | No such page; approval only in the composer; config.toml named on Worktrees | Add the page with the entries Ragon's engine supports | R32, Q6 | M |
| U53 | D47 | Personalization and memory | One page: memory switches and where memory lives, Delete; custom instructions; a base style and tone menu (Default, Professional, Friendly, Candid, Quirky, Efficient, Cynical); switches for fast answers, suggested prompts, web search and more (K051–K053) | Two pages: Personalization (Personal instructions, Save; Y021) and Memories (a switch, Delete the memories; Y022) | One page in Codex's order; Memories becomes its block | R33 | S |
| U54 | — | Suggested prompts | A switch "Enable suggested prompts" on Personalization (K051) | A Settings page of its own (Y030) | A switch on Personalization; Ragon's list behind it | — | S |
| U55 | D51 | Git | Branch prefix; Merge / Squash; Always force push; Create draft pull requests; Inline / Detached; Auto-merge when ready; Pull request watch instructions; Commit instructions; Pull request instructions (K076) | Branch prefix; Commit message instruction; review Inline / Detached; Pull request description instruction (Y024); force-with-lease push (`O:settings-git`) | Codex's names and order; the missing switches where Ragon's engine has the function | R35 | S |
| U56 | D51 | Worktrees | Tabs General / Environments; Worktree root; Always fetch upstream; Automatically delete old worktrees; Auto-delete limit; Refresh; Environments asks for a project (K077, K078) | Worktree root; Worktrees kept (Y026) | Codex's names and tabs | R35 | S |
| U57 | D25 | Plugins (in Settings) | Tabs Apps / MCPs / Skills with counts; Search apps; an Enable switch per row; Browse directory; Add ▾ with Create plugin, Add a marketplace, Add MCP server (KS08, KS09, C83, C84) | No such page; MCP servers are a tab of Skills and tools with Add an MCP server, Read the servers again, Install from a file… (Y012) | Add the page; MCP servers move here; Add ▾ with Codex's three entries | R18 | M |
| U58 | D25 | Hooks | A Settings page in Coding with Reload hooks (K070, C85) | A tab of Skills and tools (Y010) | Move to Settings › Hooks | R18 | S |
| U59 | D53 | Browser | Browser on/off; where links open; Clear browsing data; screenshots in annotations (Always include / Only on drag selection); downloads; history access (Always ask / Always allow / Disable); site permissions (Requires approval / Always allow / Block); full CDP access (K062–K066) | A site to block, Block, Clear the preview's cookies, storage and cache (Y027) | Follows the browser work | DESKTOP_PARITY §9.3 | L |
| U60 | D52 | Archived chats | "Archived chats": the list or an empty-state line (K079, C92) | "Archived threads": the list with Unarchive (Y023) | The name | R10, R17 | S |
| U61 | D54 | Connections | Tabs Control this PC / SSH, each with Add and an empty state (K071) | None; Ragon's Node page lists model nodes (Y032) | Keep (§6) | Q13 | — |

### 3.7 Menus

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U62 | D29 | avatar menu | Avatar at the bottom of the rail; menu: account line, Usage, Show Mini Alt+Super+P, Invite a friend, Settings Ctrl+,, Help ›, Log out (K027, C137) | No avatar; Sign out in the header bar, Settings at the bottom of the sidebar (Y001) | Avatar with Settings, Help › and Log out; Ragon's node account line on top | R9, R26 | S |
| U63 | D34 | chat actions menu | Rename Ctrl+Alt+R, Pin Ctrl+Alt+P, New side chat Ctrl+Alt+S, Fork ›, Add scheduled task…, Share, Copy ›, Open in new window, Open in ›, Archive Ctrl+Shift+A (KC4) | More: Rename, Mark unread, Open in a window of its own, Copy link, Recap in a saved copy, Export…, Continue in a project…, Move to project ›, Delete for good… (Y006); no keys shown | Codex's entries, names, order and keys; Copy › holds Ragon's copy entries; Ragon-only entries (Recap, Export, Delete for good) after a separator | R23 | M |
| U64 | D9 | mode switch menu | The vendor's products, the current one checked (C10) | None | Keep (§6); Ask / Work in this place (U11) | Q3 | — |
| U65 | D10 | Explore "…" | A dialog of places not on the rail (Projects, Sites, Maps, other assistants, Code Review), each with Pin to sidebar / Unpin from sidebar (K025, C35) | None | The same list for Ragon's places (Activity, Files from answers, Skills and tools) | R11 | S |
| U66 | — | sidebar row menu | None: Pin and Archive on hover, the rest in the chat header's menu (K001, KC4) | The row's "…" (`O:thread-more-menu`) | Removed with U15 and U63 | see U15 | — |

### 3.8 Dialogs

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U67 | D14 | search palette | A search icon in the sidebar header opens a centred palette: Search chats; the chats with their project at the right and Alt+1…Alt+9; Quick actions (New chat Ctrl+N, Open folder Ctrl+O); every Settings page (K086, K008) | A Search threads / Search questions field in the sidebar body (Y001, Y003); Ragon's Command menu has a key but no palette in this place | The palette, opened from the icon | R14 | M |
| U68 | — | views opened as modal dialogs | Activity, Scheduled, Customize and Settings are views of the sidebar or full pages; nothing covers the app (K019, K022, K028, K085) | Activity, Scheduled, Skills and tools, Settings and Files from answers open as modal dialogs with a Close button over the app (Y004, Y007, Y008, Y010, Y015) | Pages and sidebar views, as U16, U18, U19, U43 | see those rows | — |
| U69 | D3 | new project | Choose project opens a list with Search projects and New project (K089) | A New project modal (`O:work-new-project-dialog`) | Codex's list and its New project | R3, R4 | S |
| U70 | — | colour, language and voice dialogs | A colour dialog with Color and Hue sliders (K036); a searchable language list (K081); Choose a voice with Cancel / Done (K043) | Text fields for colours (Y020); no language list; no voice choice | With U44, U48, U49 | see those rows | — |
| U71 | D28 | non-fatal errors | Toasts (S8) | A full error page with Start again when the server exits (`O:error-server-exit`) | Inferred; R22 pending **12-01:** seen in Codex: a refused model shows as one notice line with an error mark in the chat, and a red mark on the chat's row (NC:CX-chat, NC:CP1w-01-idle); Ragon met no refusal in the eight prompts (NO:OX-chat); established for that case, owner rule 32. | R22; §9 | M |
| U72 | D32 | sign-in | Sign-in in the browser (S4) | Username and password in the app (`O:signin-*`) | Keep (owner decision 2026-11-19) | §6 | — |

### 3.9 Empty states

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U73 | — | no projects | Under Projects a grey "No projects" line (K092) | No section; the Work sidebar shows Recent and the path field (Y003) | The Projects section with its empty line | — | S |
| U74 | D26 | Scheduled with no task | A heading that invites a task, a line and suggestion cards (K019) | The task form and empty lists (Y007) | Codex's empty state; the form behind New task | see U18 | — |
| U75 | D41 | a tab with nothing in it | Customize › Plugins › Personal with no plugin: an empty-state panel (C99e); Settings › Plugins › Apps lists its apps with counts (KS08) | Skills and tools › Apps shows nothing at all, not even a line (Y013) | An empty-state line with what to do on every empty tab | — | S |
| U76 | D52 | Archived chats with none | An empty-state line after a loading state (C92b) | An empty list (Y023) | An empty-state line | — | S |
| U77 | — | activity with nothing | An empty-state line in the priority section (C11) | Needs you with nothing pending: not captured | Check when U16 is built | §9 | — |

### 3.10 Keyboard shortcuts shown in the UI

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U78 | D21 | number keys | Number shortcuts set to "Ctrl+1–9 for Tabs" on the captured box (K056): Ctrl+1…9 focus tabs, Alt+1…9 switch chats (shown in the palette, K086) | Ctrl+1…9 go to threads, Alt+1 / Alt+2 switch Ask / Work (`keymap.json`) | The Number shortcuts setting; Alt+1…9 for chats; Ask / Work elsewhere (Q3) | R16, Q3 | S |
| U79 | — | keys shown in menus | Menu entries show their keys at the right (K002, K004, K027, KC4) | The thread's More menu shows none (Y006) | Show the key beside every entry that has one | — | S |
| U80 | — | action names on the Keyboard shortcuts page | Codex's names (K055): Mark as unread, Toggle pin, Previous / Next chat, Next chat needing attention, Go to recent chat 1–6, Select effort, Open recent models, Open project picker, Approve request, Decline request, Toggle activity view, Switch between Chat and tabs, Focus browser address bar, Open browser tab, Browser back / forward, Reload / Force Reload Browser Page, Copy conversation path, Copy deeplink, Copy working directory, Undo / Redo last action, Clear all unreads, Open side chat, Show keyboard shortcuts, Open command menu | Ragon (`keymap.json`): Mark unread, Pin thread, Previous / Next thread or tab, Next thread waiting for you, Recent thread 1–6, Model and effort picker, Recent models, Project picker, Approve, Decline, Activity view, Thread or tabs, Address bar, Open a preview tab, Preview back / forward / reload, Reload the previewed page without its cache, Copy the conversation's path, Copy a link to this thread, Copy the working directory, Undo / Redo the last app action, Clear unread indicators, Side chat, Keyboard shortcuts, Command menu | Rename Ragon to Codex's names, same key | R16 | S |
| U81 | — | actions Codex lists that Ragon lacks | New Temporary Chat, Quick chat, New standalone chat, Copy last code block, Focus tab 1–9, Previous / Next tab, Previous / Next recently viewed chat, Focus main chat, Open Changes tab, Reopen closed tab, Close Tab, Close other tabs, Full view, Toggle browser panel, Toggle navigation panel, Send message in background, Focus content controls, Go to line, Search Files…, list formatting, Show Mini (K055); 99 actions on 118 key rows in all | 87 actions | Add those whose function Ragon has (temporary chat, quick chat, copy last code block, tab and panel actions once the panel exists, send in background); the page-editor and canvas actions have no counterpart | R16 | M |
| U82 | — | actions only Ragon list | — | Switch to Ask / Work, New question, Thread with no project, font size bigger / smaller / reset, Find in thread / next / previous, Cycle layout, Comment mode, Show or hide the pet, Restore the previous prompt, Stop the running turn, Edit the previous message, Toggle / Clear terminal, File tree, Review | Keep, with Codex-style names | §6 | — |
| U83 | D14 | Alt+1…9 beside chats | The palette shows Alt+1…Alt+9 beside the first nine chats (K086) | No such hint | With U67 | see U67 | — |

### 3.11 Screens Codex has that Ragon lacks

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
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

### 3.12 Screens Ragon has that Codex lacks

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U98 | D33 | Ask | No equivalent in Codex mode (C10) | Ask: its own start screen, questions and composer (Y001, Y002) | Keep; reached from the mode-switch place (U11) | §6, Q3 | — |
| U99 | — | What the agent did | — | A timeline with filters Commands, Files, Tools, Web, Subagents and a project choice (Y009) | Keep, inside the activity view | §6 | — |
| U100 | — | Files from answers | — | A sidebar row opening a dialog (Y004) | Keep; listed in Explore (U65) | §6 | S |
| U101 | — | Your documents | — | Settings page with folders, Rebuild, Remove, Choose…, Add (Y016) | Keep, in Settings › Personal | §6 | — |
| U102 | — | Project and terminal | — | Settings page: command folding, terminal shell, terminal place, editor (Y025) | Merge into General as Codex places these (U44) | R29 | S |
| U103 | — | Agents, Node | — | Settings pages (Y031, Y032) | Keep, in Settings › Coding **12-01:** owner rule 12 backs Settings › Connections with nodes, pairing and remote access, so the Node page's content moves there; Agents stays in Coding (NO:OS-node, NC:CS-connections). | §6 | — |
| U104 | D16 | node, air-gapped and working chips | — | Chips in the top bar (`O:work-thread`) | Keep the information; move it into a status popover (§6) | R9 | M |
| U105 | — | Plan switch | Plan mode is an entry of "+" (C14) | A Plan switch in the composer (Y001) | See U37 | see U37 | — |

Rows per group: `§3.1: 8 · §3.2: 15 · §3.3: 5 · §3.4: 8 · §3.5: 6 · §3.6: 19 · §3.7: 5 · §3.8: 6 · §3.9: 5 · §3.10: 6 · §3.11: 14 · §3.12: 8`; 105 rows in all. The counts include the rows that only point to another row ("see U#") and the rows marked Keep.

### 3.13 Found in the 12-01 study

Rows the overnight comparison of 2026-12-01/02 added (§0, study 12-01). Each row cites the Codex state (NC:) and Ragon (NO:)
it was read from ("no such screen": the state where that app shows its absence); the private review page has both pictures side
by side. Size is a first guess.

#### 3.13.1 Home

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U106 | — | whole screen | start screen with centred 28px heading asking what to build in the project, logo above it, composer at bottom centre (NC:Chome) | sidebar plus an empty main pane with one 14px grey line "Open a thread, or name a project folder for a new one."; no heading, no logo, no composer (heading 28px vs 14px line) (NO:OX-work-home, NO:OX-ask-home) | Build it as Codex has it, drawn by us (rule 21) | see U24; owner rule 24 | M |
| U107 | — | font/colour | system font stack, white text on rgb(24,24,24), weights 400/430/500 (NC:Chome) | stack adds Inter/Roboto/Hanken, weights 400/500, text 12/13.5/14px, sidebar rgb(249,249,249) (light), radii 8/6 (radii 12.5/10 vs 8/6) (NO:OX-work-home, NO:OX-ask-home) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 15 | S |

#### 3.13.2 Sidebar

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U108 | — | whole screen | sidebar hidden but icon rail stays; sidebar slides back as a floating rounded overlay card on hover (shows Codex, New chat, Projects, Recents, Getting started card); chat shows user bubble right, error line and right "Outputs/Sources" panel (NC:CX-sidebar-hidden) | with the sidebar hidden the content column is about 760px wide (x 340-1100), centred in the window; not ~1050px. Rail absence is right (sidebar 52px rail vs 0) (NO:OX-sidebar-hidden) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 5 | M |

#### 3.13.3 Menus

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U109 | — | descriptions | each mode has a subtitle explaining it (NC:C0017) | no subtitles or tooltips explaining Ask vs Work (NO:O0003) | Build it as Codex has it, drawn by us (rule 21) | see U64; owner rule 21 | M |

#### 3.13.4 Command

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U110 | — | backdrop | no dimming of the page (NC:C0020) | page behind dimmed strongly (NO:OX-cmdk, NO:OX-cmdp) | Match Codex's value with Ragon's own drawing (rule 15) | see U67; owner rule 21 | S |
| U111 | — | editing | read-only list (NC:C0055, NC:CX-shortcuts) | each row has a "Change" link to rebind keys (and a "by keystroke" search) (NO:OX-shortcuts) | Keep it where it does not crowd Codex's layout (rule 13) | see U51; owner rule 13, 21 | S |
| U112 | — | density | rows ~24px, 14px text, section headings 14px bold (NC:C0055, NC:CX-shortcuts) | rows 19-32px, 12px text, tiny section label "General" (14px vs 12px) (NO:OX-shortcuts) | Match Codex's value with Ragon's own drawing (rule 15) | see U51; owner rule 24 | S |

#### 3.13.5 Composer

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U113 | — | slash popover | "/" opens a floating card (~490x205, radius ~12px) above the composer with 2-column rows: icon, name, grey hint; entries Feedback, Goal, MCP (submenu chevron), Model (chevron), Pet, Plan mode, Reasoning "Medium" (chevron), Sketch, Status, Usage & billing, Work in a project; first row highlighted (NC:CC-slash) | popover is 742x280, radius 12px (x 479-1221), rows about 32px apart, text 14px names and 12.5px hints, not ~495x185 or 19-22px rows; names are bold sans-serif, not monospace (row ~19px vs ~22px) (NO:OC-slash) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 15 | M |
| U114 | — | at popover | "@" opens the same card with sections "Add" (Files and folders, Work in a project, Goal, Plan mode, Sketch) and "Plugins" (Documents, PDF, Spreadsheets, Presentations) with coloured icons and hints (NC:CC-at) | nothing appears after typing "@"; composer shows only the character (no popover) (popover ~490x205) (NO:OC-at) | Build it as Codex has it, drawn by us (rule 21) | owner rule 15 | M |
| U115 | — | dollar popover | "$" opens a long scrollable skills list (~490x210): each row has a small icon, a name, a grey description and a right-aligned source label (Built-in, From Work Pets, From Template Creator, Sites); last row highlighted (NC:CC-dollar) | nothing appears after typing "$"; the composer shows only the character (popover ~490x210, rows 19px) (NO:OC-dollar) | Build it as Codex has it, drawn by us (rule 21) | owner rule 15 | M |
| U116 | — | slash typed /rev | popover filters to 4 skill rows (Review Agent, Caveman Review, Business Review, Operating Review) with matching letters highlighted brighter and right tags System / Personal (NC:CC-slash-typed) | no popover shown for "/rev" (only the text in the composer); no match list or "no match" message (popover ~490x80) (NO:OC-slash-typed) | Build it as Codex has it, drawn by us (rule 21) | owner rule 21 | M |
| U117 | — | send button | white circle, dark arrow (NC:CP1-00-composed) | teal circle (rgb(10,186,181)), white arrow (NO:OP1-00-composed) | Match Codex's value with Ragon's own drawing (rule 15) | see U40; owner rule 21 | S |
| U118 | — | wording | three levels, explained inline (NC:C0026, NC:CX-perm-chat) | control labelled "Workspace" with no explanation visible; levels unknown from the shot (NO:O-permissions-menu) | Use Codex's wording / order / key (rules 2, 14, 21) | see U38; owner rule 21 | S |
| U119 | — | danger styling | Full access in warning orange with an alert icon (NC:C0026, NC:CX-perm-chat) | not shown (NO:O-permissions-menu) | Match Codex's value with Ragon's own drawing (rule 15) | see U38; owner rule 15 | S |
| U120 | — | user bubble | user bubble in neutral grey rounded pill (seen in other shots) (NC:C0026, NC:CX-perm-chat) | user bubble in teal tint with teal border (NO:O-permissions-menu) | Match Codex's value with Ragon's own drawing (rule 15) | see U31; owner rule 4 | S |
| U121 | — | features | Goal, Plan mode, Sketch, plugin shortcuts in the menu (NC:CX-addfiles-menu, NC:C0025) | "Plan" is a separate toggle in the composer bar; no Goal, Sketch or plugin shortcuts (NO:OX-chat, no such screen) | Build it as Codex has it, drawn by us (rule 21) | see U105; owner rule 14 | M |
| U122 | — | icons | every command has a small line icon (NC:CC-slash) | none (NO:OC-slash) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 15 | S |
| U123 | — | submenus | MCP, Model and Reasoning open sub-pages (chevron at right edge) (NC:CC-slash) | no chevrons; commands run or insert text (e.g. "/plan [what to plan]" shows an argument hint) (NO:OC-slash) | Behave as Codex does (rule 21) | owner rule 21 | M |
| U124 | — | command set | feedback, goal, MCP, model, pet, plan, reasoning, sketch, status, usage, work in project (NC:CC-slash) | new, model, plan, status, skills, mcp, apps, resume, night (shorter, thread/tool oriented) (NO:OC-slash) | Use Codex's wording / order / key (rules 2, 14, 21) | owner rule 25 | S |
| U125 | — | file mention | "@" mixes actions and plugins (Files and folders row first) (NC:CC-at) | the Ask-mode placeholder is "Ask anything... ($ for a skill, / for commands)" with no "@ for a file"; that wording is only in the Work-mode composer (NO:OC-at) | Behave as Codex does (rule 21) | owner rule 21 | M |
| U126 | — | skills source labels | right-aligned origin tag per skill (NC:CC-dollar) | no popover, so no origin tags (they appear only in the Skills modal as "yours" / "built in") (NO:OC-dollar) | Build it as Codex has it, drawn by us (rule 21) | owner rule 21 | M |
| U127 | — | hint | placeholder replaced by the typed char, send button turns white arrow (NC:CC-dollar) | placeholder promised "$ for a skill" but nothing opens in Ask mode (NO:OC-dollar) | Behave as Codex does (rule 21) | see U40; owner rule 21 | M |

#### 3.13.6 Chat

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U128 | — | rename/pin/archive | Rename, Pin, Archive for a chat available in menu (NC:CX-chat-actions) | none visible in the header (NO:OX-chat) | Build it as Codex has it, drawn by us (rule 21) | see U63; owner rule 21 | M |
| U129 | — | window layout | 52px icon rail + 288px sidebar (340 total) with a title bar menu (File Edit View Help) (NC:CX-chat-summary) | single 260px sidebar, no menu bar in the shot, Ask/Work segmented switch on top (sidebar 340px vs 260px) (NO:O-review-pane) | Build it as Codex has it, drawn by us (rule 21) | see U9; owner rule 29 | M |
| U130 | — | text size | 14px/13px, weight 430 (NC:CX-chat-summary) | chat reply prose is 15px (facts: 15px x4, 13.5px, 14px); 12.5px (x45) and 12px (x43) are diff pane and controls, weights 400/500 correct (14px vs 12.5px body) (NO:O-review-pane) | Match Codex's value with Ragon's own drawing (rule 15) | see U31; owner rule 15 | S |
| U131 | — | radii | pills 9999px, cards 12.5px/25px (NC:CX-chat-summary) | 6-8px (radius 12.5px vs 8px) (NO:O-review-pane) | Match Codex's value with Ragon's own drawing (rule 15) | see U31; owner rule 4 | S |
| U132 | — | hover reveal | actions appear only on hover (NC:CX-msg-hover) | actions permanently visible under the turn (NO:OX-chat) | Behave as Codex does (rule 21) | see U32; owner rule 21 | M |
| U133 | — | timestamp | time shown next to the message actions (NC:CX-msg-hover) | none shown; only a grey note "Earlier turns were compacted." (NO:OX-chat) | Build it as Codex has it, drawn by us (rule 21) | see U32; owner rule 21 | M |
| U134 | — | content width | narrow centred column 736px wide (NC:CX-msg-hover) | reply text runs from x465 to x1220, about 755px wide in a 1180px content area, not 640px; headings, numbered list, inline code chips are right (NO:OX-chat) | Match Codex's value with Ragon's own drawing (rule 15) | see U31; owner rule 21 | M |
| U135 | — | edit entry point | edit is entered from the message itself (copy/pencil on hover) (NC:CX-edit-message) | action row "Revert / Edit / Fork from here / Edit in a new thread" (12px, icon plus text) under the last reply, Edit shown with a pill highlight, small copy icon above the row (NO:OX-edit-message) | Behave as Codex does (rule 21) | see U32; owner rule 21 | M |

#### 3.13.7 Panels

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U136 | — | tools launcher | "Tools" section with two cards: "Terminal" (shortcut Ctrl+` and (wording not quoted) button) and "New page" (NC:C-side-split-newtab) | only a text menu with Terminal and Preview; no launcher cards (NO:O0047) | Build it as Codex has it, drawn by us (rule 21) | see U34; owner rule 14 | M |
| U137 | — | shortcut | Ctrl+` hint on the Terminal card (NC:C-side-split-newtab) | none shown (NO:O0047) | Use Codex's wording / order / key (rules 2, 14, 21) | see U34; owner rule 14 | S |

#### 3.13.8 Projects

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U138 | — | dialog size | small centred dialog 400x301, radius 20px, bg 40,40,40 (NC:C-trust-dialog) | large form dialog 560x600, radius 16px (400x301 vs 560x600; radius 20px vs 16px) (NO:O0005, NO:O-newproject-filled) | Match Codex's value with Ragon's own drawing (rule 15) | see U28; owner rule 15 | M |
| U139 | — | content | folder path, short warning that the assistant can read, edit and run files in it (NC:C-trust-dialog) | fields Name (focused teal ring), Folders with help text, "No folders.", "Add folder..." button and path input, Instructions textarea, Knowledge files note (NO:O0005, NO:O-newproject-filled) | Keep it where it does not crowd Codex's layout (rule 13) | see U28; owner rule 13, 21 | S |
| U140 | — | title | centred bold title (wording not quoted) with x top right (NC:C-trust-dialog) | left-aligned title "New project" (17px, weight 600) with x at right (NO:O0005, NO:O-newproject-filled) | Use Codex's wording / order / key (rules 2, 14, 21) | see U28; owner rule 21 | S |

#### 3.13.9 Pages

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U141 | — | templates | six ready-made task templates with illustrations (NC:C0012) | none (NO:O0006) | Build it as Codex has it, drawn by us (rule 21) | see U74; owner rule 21 | M |
| U142 | — | empty state | friendly centred illustration + invitation (NC:C0012) | stacked grey one-line empties per section (NO:O0006) | Use Codex's wording / order / key (rules 2, 14, 21) | see U74; owner rule 21 | S |
| U143 | — | form | no form on page; creating task needs a dialog (NC:C0012) | inline form with 6 controls in two rows (heights 32-37px, radius 8px), technical wording (worktree, node, test command) (NO:O0006) | Keep it where it does not crowd Codex's layout (rule 13) | see U18; owner rule 13, 21 | S |
| U144 | — | warning | none (NC:C0012) | red/coral text warning about a CLI command ("ragon-admin night enable") (NO:O0006) | Keep it where it does not crowd Codex's layout (rule 13) | see U18; owner rule 13, 21 | S |
| U145 | — | repeat/time | Repeat and Time pickers in a rounded group card (NC:C0057) | "Tonight" select only; repeat options mentioned in text ("choose how often in Repeat above") but no Repeat control visible (NO:O0006) | Build it as Codex has it, drawn by us (rule 21) | see U18; owner rule 21 | M |
| U146 | — | skill identity | friendly title-cased names with small coloured icon (NC:C0062) | monospace $names, no icon (NO:O0032) | Match Codex's value with Ragon's own drawing (rule 15) | see U21; owner rule 15 | S |
| U147 | — | tooltip/shortcut | tooltip with Ctrl+Alt+U (NC:C0052) | no shortcut shown (NO:O0007) | Use Codex's wording / order / key (rules 2, 14, 21) | see U16; owner rule 14 | S |
| U148 | — | behaviour | activity is a persistent sidebar mode you toggle (NC:C0052) | transient modal, the page behind is dimmed (NO:O0007) | Behave as Codex does (rule 21) | see U68; owner rule 21 | M |

#### 3.13.10 Settings

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U149 | — | title | "Settings" bold in nav column, big 28px page heading "General" in content (NC:Csettings) | "Settings" 17px weight 600 in dialog, small 12px grey section label "General" above content (28px vs 12px heading) (NO:Ysettings) | Match Codex's value with Ragon's own drawing (rule 15) | see U43; owner rule 7 | S |
| U150 | — | nav grouping | grouped with headings Personal, Integrations, Coding, Codex Cloud, Code Review, Archived; about 27 items (NC:Csettings) | one flat list of 18 items, no group headings (27 vs 18 items) (NO:Ysettings) | Build it as Codex has it, drawn by us (rule 21) | see U43; owner rule 11 | M |
| U151 | — | nav icons | line icon before each item, external-link arrow on Profile and Account (NC:Csettings) | text only, no icons (NO:Ysettings) | Match Codex's value with Ragon's own drawing (rule 15) | see U43; owner rule 15 | S |
| U152 | — | content design | settings grouped in rounded cards ("Permissions", "General") with rows: title, grey description, control right-aligned, hairline dividers (NC:CS-general) | groups are drawn as thin-bordered rounded boxes with the heading sitting on the border (fieldset look), so partly card-like; still no per-row descriptions, dividers or right-aligned controls (NO:OS-general) | Build it as Codex has it, drawn by us (rule 21) | see U43; owner rule 6 | M |
| U153 | — | heading | 28px heading "Notifications", section label "ChatGPT" (NC:CS-notifications) | "Notifications" is a 12px grey label (right) but group titles ("When a turn ends", "When the agent waits for you") are 14px weight 500, not 13px bold (facts 14px x35, 13px x6) (28px vs 12px) (NO:OS-notifications) | Match Codex's value with Ragon's own drawing (rule 15) | see U45; owner rule 24 | S |
| U154 | — | stats | five-tile stats strip (loading) in a rounded outline (NC:CS-profile) | five label/value text rows: Sessions, Tokens all time, The busiest day, Streak, The longest session (local numbers) (NO:OS-profile) | Match Codex's value with Ragon's own drawing (rule 15) | see U47; owner rule 21 | M |
| U155 | — | hero preview | large preview card (about 485x140) with a coloured animated mascot, small toolbar (edit, waveform, chevron) and a "Customize" button (NC:CS-mini-pets) | no preview of the pet at all (card h about 140) (NO:OS-pets) | Build it as Codex has it, drawn by us (rule 21) | see U50; owner rule 15 | M |
| U156 | — | pet gallery | `My pets` grid of 3-column tiles (224px high, radius 20px) with illustrated pets (None, Codex, Dewey, more), name and one-line description, selected tile has a ring; "Create pet" button and refresh icon (NC:CS-mini-pets) | no gallery; options are radios: Size (Mini/Medium/Large) and Look (Ragon's ragon / own picture PNG, GIF, WebP, SVG, JPEG 2 MB) (tile 224px) (NO:OS-pets) | Build it as Codex has it, drawn by us (rule 21) | see U50; owner rule 15 | M |
| U157 | — | visuals | rich illustrations (NC:CS-mini-pets) | text only (NO:OS-pets) | Match Codex's value with Ragon's own drawing (rule 15) | see U50; owner rule 21 | S |
| U158 | — | density | about 8 rows visible, 40px per row (NC:CS-keyboard-shortcuts) | about 19 rows visible at about 30.5px per row (not 22 rows at 20px); text 13px names and 11.5px chips is right (40 vs 20px) (NO:OS-keyboard-shortcuts) | Match Codex's value with Ragon's own drawing (rule 15) | see U51; owner rule 21 | S |
| U159 | — | error text | none (NC:CS-connections) | raw multi-line error strings (handshake failed, HTTP 404) clipped at the dialog edge with a horizontal scroll (NO:O0037, NO:O0038) | Use Codex's wording / order / key (rules 2, 14, 21) | see U103; owner rule 21 | S |
| U160 | — | toggles | (wording not quoted) toggle, "Automatically delete old worktrees" toggle (NC:CS-worktrees) | checkbox "Delete the oldest worktrees automatically (never a pinned, running or permanent one; a snapshot is kept)", "Keep the most recent" number field, checkbox "Count them across all repositories, not per repository" (NO:OS-worktrees) | Match Codex's value with Ragon's own drawing (rule 15) | see U56; owner rule 21 | S |
| U161 | — | nav item style | 30px rows, radius 12.5px, active row filled grey (NC:Csettings) | 32px rows, radius 8px, active row light grey fill (row 30px vs 32px; radius 12.5px vs 8px) (NO:Ysettings) | Match Codex's value with Ragon's own drawing (rule 15) | see U43; owner rule 15 | S |
| U162 | — | nav width | 288px next to a 52px icon rail (NC:Csettings) | 180px nav inside dialog (288 vs 180) (NO:Ysettings) | Match Codex's value with Ragon's own drawing (rule 15) | see U43; owner rule 5 | M |
| U163 | — | backdrop | main app not visible (page replaced) (NC:Csettings) | app dimmed behind, in "Ask" mode with composer (NO:Ysettings) | Behave as Codex does (rule 21) | see U43; owner rule 21 | M |
| U164 | — | missing | Language, default permissions/full access, file open destination, bottom panel toggle (NC:CS-general) | none of these in General (NO:OS-general) | Build it as Codex has it, drawn by us (rule 21) | see U44; owner rule 6 | M |
| U165 | — | text size | row title 13px, description 12px grey small (NC:CS-general) | option text is 14px weight 500 (facts: 14px x42, 12px x7, 13px x7), not 12.5-13px (NO:OS-general) | Match Codex's value with Ragon's own drawing (rule 15) | see U44; owner rule 21 | S |
| U166 | — | extra | none (NC:CS-notifications) | "Send a test notification" button and explanation that notifications are silent and a click opens the thread (NO:OS-notifications) | Keep it where it does not crowd Codex's layout (rule 13) | see U45; owner rule 13, 21 | S |
| U167 | — | automatic sync | "Automatic sync" card with toggle "Keep imports in sync" and a disabled "Customize" button (NC:CS-import) | none (NO:O0040) | Build it as Codex has it, drawn by us (rule 21) | see U46; owner rule 21 | M |
| U168 | — | scope | imports from other AI apps (setup, projects, chats) (NC:CS-import) | imports another coding agent's instructions, skills, MCP servers, hooks, commands and past sessions found locally (NO:O0040) | Use Codex's wording / order / key (rules 2, 14, 21) | see U46; owner rule 8 | S |
| U169 | — | theme presets | theme dropdown with named presets and import/export icon buttons (NC:CS-appearance) | no preset list; save/use theme file as text buttons (NO:OS-appearance) | Build it as Codex has it, drawn by us (rule 21) | see U48; owner rule 8 | M |
| U170 | — | fonts | single "Font" dropdown "System" (NC:CS-appearance) | two free-text font fields (interface, code) plus reading-font checkbox (NO:OS-appearance) | Use Codex's wording / order / key (rules 2, 14, 21) | see U48; owner rule 15 | S |
| U171 | — | dictionary | "Voice dictionary" row with "Manage" button (NC:CS-voice) | the textarea is about 165px high (y272-y437 at 1440x900), not 100px; resizable, placeholder shows three example lines (textarea about 100px high) (NO:OS-voice) | Match Codex's value with Ragon's own drawing (rule 15) | see U49; owner rule 21 | M |
| U172 | — | shortcut | hotkey shown as "Off" with an edit icon (NC:CS-voice) | Ctrl+Shift+V in text (NO:OS-voice) | Use Codex's wording / order / key (rules 2, 14, 21) | see U49; owner rule 14 | S |
| U173 | — | commands display | none (NC:CS-configuration) | radio group "Commands the agent runs, in the thread": show output while running / fold every command / hide commands (NO:OS-project-and-terminal) | Keep it where it does not crowd Codex's layout (rule 13) | see U102; owner rule 13, 21 | S |
| U174 | — | scope selector | "Codex" dropdown at top and "Open config.toml" link (NC:CS-configuration) | none (NO:OS-project-and-terminal) | Build it as Codex has it, drawn by us (rule 21) | see U52; owner rule 21 | M |
| U175 | — | select style | custom pill dropdowns, h 28px (NC:CS-configuration) | a native select spanning the full width, square-ish, radius 8px (28px vs 32px) (NO:OS-project-and-terminal) | Match Codex's value with Ragon's own drawing (rule 15) | see U52; owner rule 4 | S |
| U176 | — | instructions | custom instructions opened through chevron rows (ChatGPT, Codex instructions) (NC:CS-personalization) | the monospace textarea is about 267px high (y245-y512), not 180px; placeholder is one line (NO:OS-personalization) | Match Codex's value with Ragon's own drawing (rule 15) | see U53; owner rule 21 | M |
| U177 | — | Codex content | custom-instruction rows with chevrons, "Writing" toggle `Reference my writing style`, "Reference photos" with Add > rows, "ChatGPT characteristics" dropdown rows (Base style and tone, Warmth, Enthusiasm, Headers and lists, each "Default") (NC:CS-personalization-middle) | none of these (NO:OS-memories) | Build it as Codex has it, drawn by us (rule 21) | see U53; owner rule 21 | M |
| U178 | — | control type | toggle switches and dropdown pills (NC:CS-personalization-middle) | checkboxes (the first looks unchecked while the others look greyed/checked) (NO:OS-memories) | Match Codex's value with Ragon's own drawing (rule 15) | see U53; owner rule 4 | S |
| U179 | — | text density | short 12px descriptions per row (NC:CS-personalization-middle) | long grey paragraphs 12px with file paths (NO:OS-memories) | Use Codex's wording / order / key (rules 2, 14, 21) | see U53; owner rule 21 | S |
| U180 | — | enable | "Show mini" button top right, subtitle saying how to show it with Alt+Super+P (NC:CS-mini-pets) | checkbox "Show the pet" under "The pet", paragraph describing the companion and "Super+Alt+P" (NO:OS-pets) | Behave as Codex does (rule 21) | see U50; owner rule 14 | M |
| U181 | — | key chip | small rounded text chip, plain UI font (NC:CS-keyboard-shortcuts) | monospace chip with border (11.5px) (NO:OS-keyboard-shortcuts) | Match Codex's value with Ragon's own drawing (rule 15) | see U51; owner rule 15 | S |
| U182 | — | edit | pencil icon per binding (NC:CS-keyboard-shortcuts) | text "Change" in accent teal (NO:OS-keyboard-shortcuts) | Match Codex's value with Ragon's own drawing (rule 15) | see U51; owner rule 15 | S |
| U183 | — | scroll content | Environment action 3-9, Commit or push, Create branch, Create draft PR, Create PR, Merge PR (git-flow actions) (NC:CS-keyboard-shortcuts-middle) | Find previous, Previous/Next thread or tab, Next thread waiting for you, Recent thread 1-6 (Ctrl+Alt+n), Go to thread 1-9 (Ctrl+n), group heading "Input", Model and effort picker (NO:OS-keyboard-shortcuts-middle) | Use Codex's wording / order / key (rules 2, 14, 21) | see U51; owner rule 21 | S |
| U184 | — | sub-tabs | tabs Apps 8 / MCPs 2 / Skills 7 with counts, and a pill "Search apps" field (NC:CS-plugins) | top-level tabs without counts, a plain "Search plugins" field (NO:O0036) | Use Codex's wording / order / key (rules 2, 14, 21) | see U57; owner rule 4 | S |
| U185 | — | add marketplace | "Add" dropdown (NC:CS-plugins) | text input "owner/repo, a git URL or a folder" plus "Add marketplace" and a "Remove marketplace" teal link per marketplace section (NO:O0036) | Keep it where it does not crowd Codex's layout (rule 13) | see U57; owner rule 13, 21 | S |
| U186 | — | missing in codex | no node/machine switching (NC:CS-cloud-computer) | node switcher (multi-machine) (NO:OS-node) | Keep it where it does not crowd Codex's layout (rule 13) | see U103; owner rule 13, 21 | S |
| U187 | — | empty / content | empty-state card (wording not quoted) (NC:CS-hooks) | one hook row: event name in monospace (sessionStart, compact), command path in monospace, config file path, status "on · trusted", "Turn off" button (NO:O0039) | Keep it where it does not crowd Codex's layout (rule 13) | see U58; owner rule 13, 21 | S |
| U188 | — | merge method | Merge / Squash choice (NC:CS-git) | none (NO:OS-git) | Build it as Codex has it, drawn by us (rule 21) | see U95; owner rule 21 | M |
| U189 | — | auto-merge | (wording not quoted): Auto-merge when ready toggle with instruction box (NC:CS-git) | none (NO:OS-git) | Build it as Codex has it, drawn by us (rule 21) | see U95; owner rule 21 | M |
| U190 | — | descriptions | one grey 12px description under every row title (NC:CS-git) | no per-option descriptions, but long notes in places (airgapped behaviour, CLI sign-in) (NO:OS-git) | Use Codex's wording / order / key (rules 2, 14, 21) | see U55; owner rule 21 | S |
| U191 | — | tabs | tabs General / Environments at top (NC:CS-worktrees) | none (NO:OS-worktrees) | Build it as Codex has it, drawn by us (rule 21) | see U56; owner rule 21 | M |
| U192 | — | worktree root | row with label, two-line description and text field (path) (NC:CS-worktrees) | label "Worktree root" with a field (placeholder path) full width below (NO:OS-worktrees) | Match Codex's value with Ragon's own drawing (rule 15) | see U56; owner rule 21 | M |
| U193 | — | error state | none (NC:CS-general, no such screen) | shows a "not installed" message with a build command inside settings (NO:OS-agents, NO:OS-suggested-prompts, NO:OS-your-documents) | Use Codex's wording / order / key (rules 2, 14, 21) | see U59; owner rule 21 | S |
| U194 | — | style | card rows with toggles (NC:CS-general, no such screen) | single checkbox and long grey paragraphs at 12px, no cards (NO:OS-agents, NO:OS-suggested-prompts, NO:OS-your-documents) | Build it as Codex has it, drawn by us (rule 21) | see U103; owner rule 21 | M |

#### 3.13.11 Keyboard shortcuts

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U195 | — | Ctrl+Shift+B: Codex toggles the browser panel, Ragon cycles the layout | Ctrl+Shift+B shows or hides the browser panel. (NC:C0055, NC:CS-keyboard-shortcuts) | Ctrl+Shift+B cycles the pane layout. (NO:OS-keyboard-shortcuts, NO:OX-shortcuts) | Take Codex's key for Codex's action; move Ragon to a free key (rule 14) | see U80; owner rule 14, 18 | S |

#### 3.13.12 Behaviour seen in the sandbox prompts

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U196 | — | asking before a risky step | An approval popover above the composer for a command that needs more than the chosen level (C15, C107, C108; the picker NC:C0026) | None of the eight prompts produced a request: in Workspace the network command was blocked without a word, in Read only the file write failed and only the answer said so (NO:OP7-03-idle, NO:OP8-04-idle) | Ask inline above the composer with Codex's buttons and order; a desktop notice when the window is behind | see U38; owner rule 27 | M |

#### 3.13.13 Narrow window (1024x768)

| # | was | element | Codex shows | Ragon shows | change | goes to | size |
|---|---|---|---|---|---|---|---|
| U197 | — | right panel | summary popover (Outputs, Sources) overlays chat top right and covers part of the user bubble; chat column is not resized, 270px wide popover (NC:CX-chat-summary) | review pane opens as a third column about 395px wide docked right, squeezing the chat column to about 340px (pane 395px vs popover 270px) (NO:O-review-pane) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 21 | M |
| U198 | — | chat column squeezed | no squeeze, overlay only (NC:CX-chat-summary) | chat column about 360px; header chips stack in three rows; tool-call buttons wrap their labels, commands cut with an ellipsis, the placeholder wraps to two lines and the model name is truncated (chat column about 360px) (NO:O-review-pane) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 21 | M |
| U199 | — | review pane contents | none (NC:CX-chat-summary) | diff view in two panes at about 120px each, code lines wrap every few words (e.g. "# bug: should average the two middle values" over 5 lines), line numbers 16/16 gutters, Stage hunk and Revert hunk buttons wrap their labels (code wrap) (NO:O-review-pane) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 28 | M |
| U200 | — | review pane clipping | nothing clipped (NC:CX-chat-summary) | right edge of pane is cut off by the window: the "One column" button row loses its icon, the Commit message box and the Commit and Pull request buttons run to or past x=1024; vertical scroll also cuts the diff at the bottom; Hide/Full/Split tab bar touches the edge (overflow at right) (NO:O-review-pane) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 28 | M |
| U201 | — | terminal | bottom terminal below the composer, hero shifts up, terminal tab row and a command line that wraps at the right edge (path split mid-word) (NC:C-terminal-bottom) | terminal opens as a third column (right pane) about 395px wide beside the chat; terminal text wraps at width (path cut off at right edge with caret), the chat column about 340px (395px column) (NO:O-terminal-tab) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 18 | M |
| U202 | — | chat column | chat stays full width and the main pane keeps normal composer (NC:C-terminal-bottom) | header chips stack in three rows; the placeholder wraps to two lines, the model name is truncated and the Open output button wraps (340px) (NO:O-terminal-tab) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 21 | M |
| U203 | — | sidebar width | icon rail 50px plus 280px list panel, about 330px total, main pane shrinks to about 335px-1000 wide; panel keeps its collapsed Projects and Recents rows and the Getting started card (NC:Chome) | one sidebar about 260px wide; main area about 765px, composer about 731px (sidebar 330px vs 260px) (NO:OX-ask-home) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 5 | M |
| U204 | — | chat header | header shows title and three icon buttons (more, summary, new pane) all visible (NC:CX-chat) | title is truncated ("sente...") and the path line, branch chip, Hand off chip and airgapped chip occupy two header rows; the 1440 shot has them on fewer rows (2 header rows) (NO:OX-chat) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 15 | M |
| U205 | — | sidebar rows | sidebar text left-aligned, no wrapping of chat titles (NC:CX-chat) | auto-named chat folder names wrap onto two lines in the 260px sidebar, at 1024 as at 1440 (the sidebar keeps its width) (wraps in 260px) (NO:OX-chat) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 21 | M |
| U206 | — | settings container | full-page settings, 280px nav left (Personal list with about 12 items visible, scroll) and content column about 620px wide, section cards at about 615px; content slides left compared with the centred 1440 layout, cards shorter, descriptions wrap to 2 to 3 lines (NC:CS-general) | modal dialog about 840px wide (of 1024) with 175px nav and the content column about 600px; dialog covers the sidebar and part of the header; behind-modal chrome shows through (modal 840px) (NO:OS-general) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 21 | M |
| U207 | — | shortcuts list | 280px nav plus 620px content; each row has description, a key chip, edit pencil and delete icon; entries wrap description to 2 lines (e.g. (wording not quoted)) (NC:CS-keyboard-shortcuts) | compact table rows (30px), key chips and "Change" link on one line, labels not wrapped; shows 15 rows in modal (row 30px vs 75px) (NO:OS-keyboard-shortcuts) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 14 | M |
| U208 | — | shortcuts dialog | standalone "Keyboard shortcuts" dialog about 590px wide with search and chat section, fits with scroll (NC:C0055) | opens the full Settings modal (about 840px) on the Keyboard shortcuts tab; Settings modal covers more of the window; shows rows at Change links (590px vs 840px) (NO:OX-shortcuts) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 14 | M |
| U209 | — | scheduled | full page: left list (Upcoming, No scheduled tasks), centre cards in a 2-column grid about 300px each; at 1024 the grid stays 2 columns but cards crowd (NC:C0012) | modal about 625px wide; form with select, two inputs, Queue; row wraps to 3 lines (Run now on its own line); archive list cut at bottom (NO:O0006) | Match Codex's value with Ragon's own drawing (rule 15) | owner rule 30 | M |
| U210 | — | sidebar hidden | sidebar becomes a floating overlay panel over the chat (about 280px, inset with a gap), covers the start of the chat title, bubble and composer left side (NC:CX-sidebar-hidden) | sidebar fully removed, main column spans the full 1024 window with a centred composer; reply text lines are longer and fine (overlay vs removed) (NO:OX-sidebar-hidden) | Behave as Codex does (rule 21) | owner rule 21 | M |
| U211 | — | sidebar overlay | overlay hides content under it so the chat title shows only (wording not quoted) (NC:CX-sidebar-hidden) | no such clipping (NO:OX-sidebar-hidden) | Build it as Codex has it, drawn by us (rule 21) | owner rule 21 | M |

### 3.14 Rows re-checked in the 12-01 study

Earlier rows the study saw again, with the states that show them and the review cards that discuss them. Where the study
found the row out of date, the row itself carries a **12-01** note. "no such screen" cites the state where that app shows its
absence (its home, composer or settings list).

| row | Codex states | Ragon's states | review cards |
|---|---|---|---|
| U1 | NC:C0004, NC:C0006, NC:C0007, NC:CX-sidebar-hidden | NO:OX-sidebar-hidden, NO:OX-tip-hide-sidebar | F020, F021, F025, F026, F027, F028 |
| U2 | NC:C0008 | NO:OX-ask-home, no such screen | F036, F039, F046 |
| U3 | NC:C0009 | NO:OX-ask-home, no such screen | F037, F047 |
| U4 | NC:C0008 | NO:OX-ask-home, no such screen | F036, F039, F046 |
| U5 | NC:C0010, NC:C0011 | NO:Yask | F040, F041, F313 |
| U6 | NC:Chome | NO:OX-ask-home, NO:OX-work-home | F002, F003, F007, F008, F009, F010 |
| U8 | NC:C0016 | NO:OX-ask-home, NO:Yask | F038, F042, F043, F048, F333 |
| U9 | NC:Chome | NO:OX-ask-home, NO:OX-work-home | F002, F003, F007, F008, F009, F010 |
| U11 | NC:Chome | NO:OX-ask-home, NO:OX-work-home | F002, F003, F007, F008, F009, F010 |
| U12 | NC:Chome | NO:OX-ask-home, NO:OX-work-home | F002, F003, F007, F008, F009, F010 |
| U15 | NC:CX-row-hover2 | NO:OX-row-hover2 | F022, F034, F131 |
| U16 | NC:C0052 | NO:O0007 | F169, F182, F188, F330 |
| U17 | NC:C0073 | NO:O0035 | F170, F189 |
| U18 | NC:C0012, NC:C0057 | NO:O0006 | F161, F163, F172, F173, F174, F175 |
| U19 | NC:C0013 | NO:O0036 | F164, F165, F176, F185 |
| U20 | NC:C0013 | NO:O0036 | F164, F165, F176, F185 |
| U21 | NC:C0062 | NO:O0032 | F166, F167, F177, F178, F186 |
| U22 | NC:Chome | NO:OX-ask-home, NO:OX-work-home | F002, F003, F007, F008, F009, F010 |
| U24 | NC:C-project-added, NC:CP1-00-composed, NC:Chome | NO:OP1-00-composed, NO:OX-ask-home, NO:OX-work-home | F001, F002, F003, F006, F007, F008 |
| U25 | NC:C-project-added | NO:O-project-added | F004, F005, F013, F014, F015, F016 |
| U26 | NC:C0023, NC:C0024, NC:C0074 | NO:OX-chat, no such screen | F064, F078, F090, F091 |
| U28 | NC:C-project-added, NC:C-trust-dialog | NO:O-newproject-filled, NO:O-project-added, NO:O0005 | F004, F005, F013, F014, F015, F016 |
| U29 | NC:CP1w-01-idle, NC:CX-chat, NC:CX-tip-chat-actions, NC:CX-tip-summary | NO:OP1-03-idle, NO:OX-chat | F097, F103, F104, F105, F106, F121 |
| U30 | NC:CX-chat-summary | NO:O-review-pane | F099, F100, F110, F111, F112, F113 |
| U31 | NC:CP1w-01-idle, NC:CX-chat | NO:OP1-03-idle, NO:OX-chat | F076, F097, F103, F104, F105, F106 |
| U32 | NC:CX-edit-message, NC:CX-msg-hover | NO:OX-chat, NO:OX-edit-message | F101, F102, F116, F117, F119, F120 |
| U34 | NC:C-side-split-newtab, NC:C-terminal-bottom, NC:C0082 | NO:O-terminal-tab, NO:O0047 | F133, F134, F135, F136, F137, F138 |
| U35 | NC:C-terminal-newtab-menu | NO:O-side-newtab-menu | F141, F142, F143, F148 |
| U36 | NC:CX-chat-summary | NO:O-review-pane | F099, F100, F110, F111, F112, F113 |
| U37 | NC:C0025, NC:CX-addfiles-menu | NO:OX-chat, no such screen | F063 |
| U38 | NC:C0026, NC:CP1-01-approval, NC:CX-perm-chat | NO:O-permissions-menu, NO:OP7-03-idle, NO:OP8-04-idle | F060, F073, F074, F075, F128, F129 |
| U39 | NC:C-chat-model-menu, NC:C0084 | NO:O0009, NO:OX-model-menu-chat | F061, F062, F089 |
| U40 | NC:C0027, NC:C0028, NC:CP1-00-composed | NO:OP1-00-composed | F069, F070, F071, F072, F084, F086 |
| U41 | NC:C0084, NC:CC-slash, NC:CX-perm-chat | NO:O-permissions-menu, NO:OC-slash, NO:OX-model-menu-chat | F326, F327, F342, F343 |
| U43 | NC:Csettings | NO:Ysettings | F190, F191, F192, F193, F194, F195 |
| U44 | NC:CS-general | NO:OS-general | F197, F198, F199, F226, F227, F282 |
| U45 | NC:CS-notifications | NO:OS-notifications | F200, F201, F228, F283 |
| U46 | NC:CS-import | NO:O0040 | F202, F203, F229, F230, F284 |
| U47 | NC:CS-profile | NO:OS-profile | F204, F205, F206, F207, F231, F285 |
| U48 | NC:CS-appearance | NO:OS-appearance | F200, F208, F232, F233, F234, F286 |
| U49 | NC:CS-voice | NO:OS-voice | F200, F209, F235, F236, F237, F288 |
| U50 | NC:CS-mini-pets | NO:OS-pets | F211, F212, F213, F249, F293, F314 |
| U51 | NC:C0055, NC:CS-keyboard-shortcuts, NC:CS-keyboard-shortcuts-middle, NC:CX-shortcuts | NO:OS-keyboard-shortcuts, NO:OS-keyboard-shortcuts-middle, NO:OX-shortcuts | F051, F055, F056, F059, F214, F215 |
| U52 | NC:C0130, NC:C0131, NC:CS-configuration | NO:OS-project-and-terminal | F210, F239, F240, F241, F242, F289 |
| U53 | NC:CS-personalization, NC:CS-personalization-middle | NO:OS-memories, NO:OS-personalization | F200, F243, F244, F245, F246, F247 |
| U54 | NC:CS-general, no such screen | NO:OS-agents, NO:OS-suggested-prompts | F275, F276, F277, F278 |
| U55 | NC:CS-git | NO:OS-git | F198, F221, F270, F302 |
| U56 | NC:CS-worktrees | NO:OS-worktrees | F222, F271, F272, F273, F303 |
| U57 | NC:CS-plugins | NO:O0036 | F202, F217, F257, F258, F297 |
| U58 | NC:CS-hooks | NO:O0039 | F202, F263, F300 |
| U59 | NC:CS-browser | NO:OS-browser | F200, F259, F260, F279, F298 |
| U60 | NC:CS-archived-chats | NO:OS-archived-threads | F274, F304 |
| U61 | NC:CS-connections | NO:O0037, NO:O0038 | F219, F264, F265, F266, F301 |
| U62 | NC:C0016 | NO:OX-ask-home, NO:Yask | F038, F042, F043, F048 |
| U63 | NC:CX-chat-actions | NO:OX-chat | F098, F107, F108, F124, F334 |
| U64 | NC:C0017 | NO:O0003 | F044, F045, F049 |
| U65 | NC:C0014 | NO:OX-work-home, no such screen | F179, F180 |
| U67 | NC:C0020 | NO:OX-cmdk, NO:OX-cmdk-typed, NO:OX-cmdp, NO:OX-search-typed | F023, F024, F029, F030, F035, F050 |
| U68 | NC:Chome, no such screen | NO:OX-work-home, no such screen | F183 |
| U69 | NC:C-trust-dialog | NO:O-edit-project, NO:O-newproject-filled, NO:O-project-settings, NO:O0005 | F153, F154, F156, F157, F158, F159 |
| U71 | NC:CP1w-01-idle, NC:CX-chat | NO:OX-chat | F130 |
| U74 | NC:Chome, no such screen | NO:OX-work-home, no such screen | F162, F171 |
| U78 | NC:C0055, NC:CS-keyboard-shortcuts | NO:OS-keyboard-shortcuts, NO:OX-shortcuts | F306 |
| U80 | NC:C0055, NC:CS-keyboard-shortcuts | NO:OS-keyboard-shortcuts, NO:OX-shortcuts | F308, F310, F311 |
| U81 | NC:C0055, NC:CS-keyboard-shortcuts | NO:OS-keyboard-shortcuts, NO:OX-shortcuts | F307, F309 |
| U82 | NC:C0055, NC:CS-keyboard-shortcuts | NO:OS-keyboard-shortcuts, NO:OX-shortcuts | F312 |
| U83 | NC:C0055, NC:CS-keyboard-shortcuts | NO:OS-keyboard-shortcuts, NO:OX-shortcuts | F305 |
| U85 | NC:C0015 | NO:O0046 | F168, F181, F187 |
| U86 | NC:CS-account, NC:CS-usage-billing | NO:OS-general, no such screen | F256, F296 |
| U87 | NC:CS-account, NC:CS-usage-billing | NO:OS-general, no such screen | F256, F296 |
| U88 | NC:CS-parental-controls, NC:CS-trusted-contact | NO:OS-general, no such screen | F287 |
| U89 | NC:CS-parental-controls, NC:CS-trusted-contact | NO:OS-general, no such screen | F287 |
| U92 | NC:CS-cloud-computer | NO:OS-node | F218, F261, F299 |
| U95 | NC:CS-code-review | NO:OS-general, no such screen | F267, F268, F269 |
| U97 | NC:CS-mini-pets | NO:OS-pets | F314 |
| U98 | NC:C-project-added, NC:C0017 | NO:O0003, NO:OX-work-home | F003, F006, F011, F017, F044, F049 |
| U99 | NC:C0073 | NO:O0035 | F170, F189 |
| U101 | NC:CS-general, no such screen | NO:OS-agents, NO:OS-suggested-prompts | F275, F276, F277, F278 |
| U102 | NC:CS-configuration | NO:OS-project-and-terminal | F210, F238, F239, F289 |
| U103 | NC:CS-cloud-computer | NO:OS-agents, NO:OS-node, NO:OS-suggested-prompts | F218, F220, F261, F262, F275, F276 |
| U104 | NC:C0016 | NO:OX-ask-home, NO:Yask | F038, F042, F043, F048 |
| U105 | NC:CC-slash | NO:OX-plan-on | F077, F085, F095 |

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
│  │   website            │          (Ragon's heading)                         │
│  │ Recents              │                                                │
│  │   Fix the flaky …    │     ┌──────────────────────────────────────┐   │
│  │   Log every retry …  │     │(Choose project ▾) (This computer ▾)  │   │
│  │                      │     ├──────────────────────────────────────┤   │
│  │ ┌ Getting started ┐  │     │ (Ragon's placeholder)                    │   │
│  │ │ 0 of 5   ▢ ▢ ▢   │  │     │ [+] (✋ Ask for approval ▾)            │   │
│  │ └─────────────────┘  │     │          (model · effort ▾)   🎤 (●) │   │
│◯ │                      │     └──────────────────────────────────────┘   │
└──┴──────────────────────┴────────────────────────────────────────────────┘
```

- Title row: back and forward arrows and the sidebar toggle left of the menu bar (D35); the toggle
  is not shown on Settings.
- Left rail: Home, Scheduled, Customize, More; avatar at the bottom. The vendor-only space is left
  out (§6); code review stays off the rail (Q11, §6).
- Sidebar header: Ragon's product switch "Ragon ▾" (§6, Q3) with bell and search icons.
- Home shows the composer always. With a folderless project selected the composer stays and the
  row above it says "no folder" with **Add folder** (D2).
- The top of the main area is empty apart from the side-panel toggle. Ragon's status chips move into
  one status button (§6).
- Menu bar visible.

### 4.2 Composer (D4–D8)

```
(Choose project ▾)  (This computer ▾)                ← row above the box
┌────────────────────────────────────────────────────────────┐
│ (Ragon's placeholder)                                          │
│ [+]  (✋ Ask for approval ▾)       (model · effort ▾)   🎤 (●) │
└────────────────────────────────────────────────────────────┘
[+] ▾  Add: Files and folders · Work in a project · Goal · Plan mode · Sketch
       Plugins: (Ragon, from the plugin list)
(✋ … ▾)  (Ragon's question heading)                     Learn more
          Ask for approval   – one line
          `Approve for me`     – one line
          Full access        – one line, warning colour
```

- "Choose project ▾" opens: Search projects, the project list (or an empty-state line of Ragon),
  **+ New project** (C13).
- The location chip lists "This computer" and, Ragon only, the paired nodes (§6).
- Ragon's "Read only" profile is not in the picker (Q6).

### 4.3 Sidebar views: Activity, Scheduled, Customize (D12–D14, D25, D26)

```
Activity (bell on)        Scheduled (rail)          Customize (rail)
┌──────────────────┐      ┌──────────────────┐      ┌──────────────────┐
│ Ragon ▾   🔔 🔍   │      │ Scheduled     🔍 │      │ Customize     🔍 │
│ [✎ New chat]     │      │ [+ New task]     │      │ Plugins          │
│ (first section) …│      │ Upcoming     ⚲   │      │ Skills           │
│  (Ragon's empty      │      │  (Ragon's empty      │      │ Installed        │
│   line)          │      │   line)          │      │  (Ragon's empty line)│
└──────────────────┘      └──────────────────┘      └──────────────────┘
main: unchanged           main: (Ragon's heading)        main: Plugins page
                          + suggestion cards         (Search, Add ▾, tabs)
```

Night Shift stays Ragon's scheduler, with the scheduling model DESKTOP_PARITY §9.5 item 7 decided; only
its page changes to this Scheduled layout, its tasks listed under Upcoming (§6). The activity view
mirrors C102: the attention list is its first section, and its "…" menu holds Show (Priority
section, Pinned, Scheduled), Mark all as read and Archive chats. Codex shows no timeline there. The
timeline keeps its content and stays the second tab of Ragon's Activity view, today a dialog (Y008; §9.5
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

Pages they have and Ragon does not (Profile, Notifications as account delivery, Parental controls,
Trusted contact, Usage & billing, Passwords, Computer use, Cloud computer, the vendor's cloud
pages, Code Review, Connections) are left out, not faked (§6, D54, D55; Q12, Q13). Ragon's pages without
a Codex counterpart (Your documents, Suggested prompts, Agents) go in the group whose subject they
share (Personal or Coding); Memories folds into Personalization (R33) and Ragon's Notifications page
into General (R29), and Node, air-gapped, Night Shift settings and messengers go in a last group
"Ragon", after Codex's "Archived", so every group above keeps Codex's order (§6). Ragon's "Pets" page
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
Help: Documentation · Keyboard Shortcuts Ctrl+/ · What's New · Troubleshooting · Show Logs (Ragon) · About
```

Help's System Status, Send Feedback, Task Manager and Start Performance Trace are left out until Ragon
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
│ ⧉ ⑂ (time)   then Ragon: Revert · Edit · Edit in a new thread   │
│                               ↓                                │
│ (composer)                                                     │
└────────────────────────────────────────────────────────────────┘
… → Rename Ctrl+Alt+R · Pin Ctrl+Alt+P · New side chat Ctrl+Alt+S · Fork › ·
    Add scheduled task… · Copy › · Open in new window · Archive Ctrl+Shift+A ·
    ── Ragon: Mark unread · Recap in a saved copy · Export… · Move to a new section… · Delete for good…
```

- The header keeps only the title at the left and "…", the changes list and the side-panel toggle at
  the right; Ragon's chips move to the status button (R9).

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
  heading's words are Ragon and are not checked.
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
- **R5** (D6) The approval picker shows "Ask for approval", "`Approve for me`", "Full access", each
  with a one-line description of Ragon's own, in that order, under a heading and a "Learn more" link to
  Ragon's docs. Full access uses the warning colour. Air-gapped keeps Full access disabled with its
  reason (today's rule, `store.ts:485`). *Check (unit):* `permissionChoices(...)` labels equal that
  list in order; *(e2e):* the picker's options have those names.
- **R6** (D7) The model chip shows the model and the chosen effort ("model · Medium"); its
  popover keeps Ragon's effort choices until where Codex chooses effort is settled (§9). *Check (unit):*
  the chip's label for a session with effort "high" ends with the effort's name; *(e2e):* choosing
  another effort in the popover changes the chip's accessible name.
- **R7** (D5) "+" replaces the paperclip and opens a menu with an "Add" group (Files and folders,
  Work in a project, Plan mode, plus Goal and Sketch once those exist) and a "Plugins" group listing
  installed plugins. The separate Plan chip goes. *Check (e2e):* `getByRole("button", { name: "Add" })`
  opens a menu containing menuitems "Files and folders", "Work in a project", "Plan mode".
- **R8** (D8) In the composer's bottom row the mic comes right after the model chip and the send
  button is last. The placeholder stays Ragon (§6). *Check (e2e):* in the composer's toolbar, the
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
  rail, each with a pin that puts it on the rail (C35); Ragon lists Activity. Codex's code-review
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
  section, Pinned, Scheduled, each a check), Mark all as read and Archive chats, as in C102. Ragon's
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
  chats** field, the chats, a **Quick actions** group (New chat, Open folder, then Ragon: Activity) and **Settings**; the
  in-sidebar search field goes. The first nine chats show the key that opens them (Ctrl+1…9 in
  Ragon's mode, Alt+1…9 if Q3 adds the C66 mode). *Check (e2e):* `getByRole("button", { name: "Search" })` in the sidebar header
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
  out. Help › holds What's new, Keyboard shortcuts and Ragon's user guide. Usage, Show Mini, Invite a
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
  steps, and **Continue**, disabled until a choice is made. The questions and choices are Ragon
  (today's welcome choices fit the first step; Q14). After it, a "Getting started" card with Ragon's
  own steps (for example: pick a model node, open a folder, start a chat, try Ask, set up Night
  Shift) sits at the bottom of the sidebar with a count; on hover the count gives way to a "…"
  button (dismiss) and a collapse chevron (C02, C10, C40, C138, C139). *Check (e2e):* first-run
  stand-in; no `role="dialog"` is open; `getByRole("button", { name: "Continue" })` is disabled,
  choosing a `radio` enables it; after the last step the main window shows
  `getByRole("region", { name: "Getting started" })` with text matching `/^0 of \d+$/`; hovering
  the card shows buttons "More" and "Collapse".
- **R28** (D41, D42) Customize's pages take Codex's shape. Plugins: a header that stays at the top
  (title, search, refresh, **Add ▾** holding Ragon's Add marketplace), tabs **Public** and **Personal** (Ragon's
  mapping, not Codex's: Public holds plugins from marketplaces, Personal plugins from folders, with
  an empty state), the plugins in
  sections, one per marketplace, each row with a "+" that installs it; a plugin opens a page of its
  own with a back path and **Install plugin** (C34, C96, C98, C99, C99e). Skills: the same header
  with **Add**, tabs **Personal** and **System** (System only if skills ship with the app; Ragon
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
  such chats a folder), Default file open destination (Ragon's "Where files open"), then the Default
  terminal location (from Ragon's "Project and terminal"
  page, S7), then a **Notifications** block holding Ragon's notification settings (when a turn ends,
  approval and question notifications, the test notification), then Ragon's other General rows.
  Codex's Language and Confirm before closing a window are not added; Ragon has neither today
  (`O:settings-general`). Ragon's
  Notifications page and Ragon's "Project and terminal" page go; a Notifications page comes back only
  if Q12 gives it messenger delivery. *Check (e2e):* Settings › General holds controls named
  "Default file open destination" and "Default terminal location", and a group named
  "Notifications" holding "Turn completion notifications"; the Settings navigation has no
  "Project and terminal" and no "Notifications" item.
- **R30** (D24) Settings › Appearance in Codex's order (C55, C56): Mode as three thumbnails (System,
  Light, Dark, by accessible name; each a small window in that theme's colours), Theme (import, copy
  to a file, the choice of theme) with Accent, Background, Foreground (Ragon's "Text") and the
  interface and code font as rows of its card, then what remains behind a closed "Advanced". *Check (e2e):* `getByRole("radiogroup", { name: "Mode" })`
  holds radios "System", "Light", "Dark"; the page's labels "Theme", "Accent", "Background",
  "Foreground", "Interface font", "Code font" come in that order; no control is labelled "Text".
- **R31** (D45) Settings › Voice gains a Microphone choice (the system's input devices) and a
  Language choice for dictation above Ragon's dictation settings and word list (C59), each only once
  Ragon's dictation can use it; today it has neither (`O:settings-voice`), and until then the page stays
  Ragon. Voice chat, its hotkey and recent recordings are left out (§6). *Check (e2e), once added:*
  Settings › Voice shows comboboxes "Microphone" and "Language" before the dictation switch.
- **R32** (D46) A Settings › Configuration page (C60, C61): **Open config.toml**, Approval policy
  (the default for the composer's picker, R5), Sandbox settings with Read only among its choices
  (Q6), Web search (the config key Ragon's engine already reads; air-gapped keeps it off); further C60 rows only where Ragon's config.toml has the key. *Check (e2e):*
  Settings › Configuration has a button "Open config.toml" (the bridge stub records the call), a
  combobox "Approval policy" whose options are those of R5, and a combobox "Sandbox settings" with
  an option "Read only"; changing Approval policy changes the picker's choice in a new chat.
- **R33** (D47) Memories fold into Personalization: a Memory block first (on/off, read by new
  chats, written by chats, the remembered items, delete), then **Custom instructions** with Ragon's
  instructions text (C63). *Check (e2e):* the Settings navigation has "Personalization" and no
  "Memories"; Personalization holds the headings "Memory" and "Custom instructions" in that order.
  A save of the personal instructions or of a memory file is refused when the file is no longer the
  one that was shown; the app compares it right before the new text takes its place. Named limit:
  what another program writes in the instant between that comparison and the replacement is lost,
  because the app has no way to compare and replace in one step (#6543, #6356).
- **R34** (D49) Settings › Keyboard shortcuts lists by action: a search field that stays at the top
  with a record-keys button, the Number shortcuts choice only if Q3 brings the C66 mode now (R16, §6),
  a card to every group, and per row the action, a sentence on what it does and the keys as chips, one to a line, each
  with edit and delete as 28px icon buttons, several keys per row (C51-top, C66, C67). *Check (e2e):* typing "sidebar" in
  `getByRole("searchbox", { name: "Search shortcuts" })` leaves only rows whose action names the
  sidebar; "Record keys" then Ctrl+Shift+S leaves the "Toggle Sidebar" row; a key chip has buttons
  "Edit" and "Delete"; adding a second key to a row shows two chips; *(unit):* the keymap model
  stores several keys for one action and both trigger it.
- **R35** (D51) Settings › Git and Settings › Worktrees use Codex's names and order for the settings
  Ragon has (C90, C90b, C91, C91b): Git: Branch prefix, Always force push (Ragon keeps
  force-with-lease and says so in its line), review delivery Inline / Detached, Commit
  instructions, Pull request instructions. Worktrees: the worktree root, Automatically delete,
  Auto-delete limit. Functions Ragon lacks (merge method, draft pull requests, watch and fix, fetch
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
  Add scheduled task…, Copy ›, Open in new window, Archive Ctrl+Shift+A, in that order; Ragon's extra
  entries (Mark unread, Recap in a saved copy, Export…, Move to a new section…, Delete for good…)
  follow after a separator. Share and Open in › are left out until Ragon has them. Ragon, not captured
  in Codex: right-clicking the chat's sidebar row shows the same list (the row's "…" goes, R27). *Check (e2e):* open a thread; the header's
  `getByRole("button", { name: "More" })` opens a `menu` whose first eight items are those names in
  order; Ctrl+Alt+R starts renaming the open chat.
- **R24** (D30) A step's commands show as one collapsed row; opening it shows Ragon's per-command rows
  (each keeps "Open output"; the expanded look is Ragon until captured, §9). Under each finished
  reply: copy, fork and the reply's time, in that order; Ragon's Revert, Edit and Edit in a new thread
  follow them. *Check (e2e):* a stand-in turn that runs two commands shows one button with
  `aria-expanded="false"` and no command row; under the reply, buttons "Copy" and "Fork from here"
  precede a `time` element.
- **R36** (D57) A thin rail of ticks at the left of the message column, one per user message; the
  tick of the part on screen is bright and follows the scrolling (C121–C123). Clicking a tick
  scrolls to its message (Ragon; not captured). *Check (e2e):* a stand-in chat with twelve user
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
| Ragon's name, logo, colours, icons, fonts, illustrations | Brand; Ragon never copies artwork | Everywhere; the layout matches, the art does not |
| Headings, placeholders, descriptions, empty-state lines, tooltips | Copy text is Ragon; only names of functions and shortcuts match (§0) | Everywhere; the checks of §5 test that the element exists, not its words |
| Number keys follow S2's mode (Ctrl+1…9 chats, Alt+1 / Alt+2 Ask / Work) | Codex offers two modes; S2 documents this one, C66 shows the other. Ragon has no tab strip for the other mode yet (D21) | Q3 |
| The product switch says "Ragon ▾" and lists Ask and Work in that order, so Alt+1 / Alt+2 follow the order shown as in S2 (Q3) | Ragon has no second vendor product; Ask is Ragon | Sidebar header, where Codex has its switch |
| Air-gapped switch | Ragon-only; owner feature | One entry in the status button's popover and Settings › Ragon; disabled Full access keeps its reason in the approval picker |
| Node health, working count | Ragon-only (local nodes) | One status button at the top right (R9) |
| Activity timeline | Ragon-only (DESKTOP_PARITY §9.5 item 3); Codex's activity view has none (C11, C102) | A main-area page, listed in the rail's More menu and the palette's Quick actions (R11, R13, R14, Q5) |
| Location chip lists paired nodes | Ragon-only (nodes) | The "This computer" chip's menu, under "This computer" |
| Night Shift | Ragon-only | Inside Scheduled (R19), not its own page |
| Messengers | Ragon-only | Settings › Ragon |
| Sign-in with username and password | Owner decision 2026-11-19: auth exactly as Codex except that the credentials are typed in the app and the sign-in screen also offers creating an account | Unchanged |
| Read only permission | Ragon has it; Codex's picker does not | Q6 |
| Vendor-only places: the vendor's space (D39), Usage & billing, Passwords, Computer use, Cloud computer, the two cloud pages, Code Review settings, Parental controls, Trusted contact, Profile ↗ and Account ↗ (D55), Connections (D54), Help's phone-app, browser-extension and privacy-center entries (D29) | Ragon has no such service | Left out, not faked; Connections waits for Q13 |
| Code-review space on the rail (D38) | Codex's space sets up the vendor's hosted review (C99l, C89); Ragon's review is a pane inside a chat | Off the rail (R11); Q11 |
| Per-feature push and e-mail delivery (D44) | It needs the vendor's account; Ragon's notifications are desktop ones | Desktop notifications in General (R29); messenger delivery only if Q12 asks for it |
| Voice chat, its hotkey and recent recordings (D45) | Ragon has local dictation only | Settings › Voice keeps dictation (R31) |
| Usage, Show Mini, Invite a friend in the avatar menu (D29) | No usage metering, no referral; Codex's Mini window (C64) is not captured beyond its setting, and Ragon's Quick Entry is not assumed to be it | Left out of the avatar menu (R26); "Mini & Pets" keeps Codex's page name for Ragon's pet (D48) |
| Git and Worktrees functions Ragon lacks: merge method, draft pull requests, watch and fix, fetch upstream, the worktree list, Environments (D51) | Not built | Not shown until the function exists (R35) |
| Ragon's pages with no Codex counterpart: Your documents, Suggested prompts, Agents, Node, Air-gapped, Night Shift, Messengers | Ragon functions | Personal or Coding, and the last group "Ragon" (§4.5); Memories, Notifications and Project and terminal fold into Codex's pages (R29, R33) |
| `Approve for me` | DESKTOP_PARITY §9.5: runs with a local reviewer | Same name and place as Codex |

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
2. Put each of Ragon beside the owner's capture of the same screen (private; on the owner's box only).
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
| Whether a chat's row has a menu of its own (R27 moves Ragon to right-click; C120–C122 show no "…") | Right-click a Recents row |
| What the code-review space shows once a repository is connected (D38; C99l shows the set-up page only) | Connect a test repository in that space, then open it (owner's choice; Q11 may make it moot) |
| Why More opened no menu on a later click (D10; C97, C97m) | Click More from Home, then from an open chat, then twice in a row |
| The Getting started card's steps (D36; C40, C138, C139 show it closed) | Click the card |
| The first-run window's steps after the first (D27; C01 shows step 1 of 3) | Choose an answer on a fresh profile, Continue, capture each step |
| Personalization once loaded (D47; C62 is a loading state, C63 shows the instructions file) | Open Personalization and wait for the memory block |

### 9.1 Owner rulings of 2026-12-02

The owner approved this spec and ruled on the four open points of the 12-01 study. They settle
every row above that was marked open on them:

- **Q1, Q2 (captures).** Further captures of the Codex app are allowed, and a capture job is
  running; the capture rows of this section are taken by it, navigation only, as before.
- **Q3 (scheduled tasks).** Ragon ship Ragon's own three to six Night Shift templates on the Scheduled
  page now (rows U74 and U141), drawn by us in Codex's card layout (rule 21); they start Night
  Shift tasks, not the vendor's.
- **Q4 (Git and Worktrees).** Ragon's extras in Settings › Git and Settings › Worktrees (U56, U160,
  R35) are kept, in Codex's row style: its names, order and layout, with Ragon's rows added in the
  same form.

---

## 10. Relation to other work

- **0.9.9.1** (branch `fix/app-folderless-project`, under review again, not on `main` when this
  was written): adds the folderless notice, **Add folder** and the sidebar mark. R2 keeps all of
  that, in whatever wording lands, and adds the composer; it lands after 0.9.9.1.
- **DESKTOP_PARITY §9.3** rows 13–40 are features (browser, `Approve for me`'s reviewer, export,
  several windows); this spec only places them. **§9.5** decisions are not reopened here: item 3
  (Activity's attention list first, timeline second) and item 7 (Night Shift's scheduling model)
  keep their content; R13 and R19 change only where they sit.

---

## 11. Five desktop look decisions (#2217)

Owner ruling of 2026-12-26 on the eight open rows of the reference-app look study (#79): **apply five reference-study decisions using Ragon’s visual design** (`V102`, `L010`, `V076`, `V074`, `V009`) in 0.9.13, and **keep Ragon's design in three** (`V034`, `V153`, `V115`) because the reference control would perform nothing in Ragon.

### 11.1 What exists today

On `next/0.9.13` (`512121fc4c`; an unmerged draft sits on branch `r13/desktop-2217-1` at `608f5f064d` / `98b26ca90d`):

- **`V102` (account menu grey values):** `desktop/ui/src/SidebarParts.tsx:130–149` (`AvatarMenu`) draws a right-aligned muted `.menu-key` value only on Settings (`props.settingsKey`); Help (`SidebarParts.tsx:138`) shows only a right chevron without `props.shortcutsKey`, and Log out (`SidebarParts.tsx:147`) omits `props.line`.
- **`L010` (More menu row endings and group lines):** `desktop/ui/src/SidebarParts.tsx:72–82` (`SpaceRail`) and `desktop/ui/src/App.tsx:4476–4483` render all spaces as one ungrouped list without `<hr>` dividers and keep `.pin-space` permanently visible (`desktop/ui/src/styles/p18-rail-header.css:35–36`) with no trailing chevron/check `.row-end` on the menu item button.
- **`V076` (subagent marks):** `desktop/ui/src/SubagentsPanel.tsx:23–25` renders two indicators side by side — a grey `.subagent-state` dot/checkmark (`desktop/ui/src/styles/p05-composer.css:52–54`) beside `<AgentMark id={agent.id} />` (`desktop/ui/src/agentmarks.tsx:26–32`).
- **`V074` (subagent card placement):** `desktop/ui/src/App.tsx:4982–4988` mounts `<SubagentsPanel>` inside the bottom composer dock outside the scrollable chat stream, leaving blank space above it in a short conversation instead of placing it in the stream after `<NightCards>` (`desktop/ui/src/App.tsx:4937–4940`).
- **`V009` (rail separator line and Code review entry):** `desktop/ui/src/SidebarParts.tsx:86` renders `.rail-line` only when `onRail.length > 0` (`prefs.pinnedSpaces` non-empty) and puts no **Code review** button on the rail (`desktop/ui/src/App.tsx:4538–4549`), contrary to owner answer 11.
- **Three keep rows already on the line:** `V034` (`desktop/ui/src/ComposerView.tsx:88,552`: Ask has no permission chip because Ask edits nothing), `V153` (`desktop/ui/src/SettingsDialog.tsx:794–821`: Personalization's instructions card has no scope dropdown because Ragon keeps one instructions set), and `V115` (`desktop/ui/src/SettingsDialog.tsx:150–162`: Settings navigation rows carry no external arrow because none opens an outside web page).

### 11.2 What is built and what a user sees

| Row | Ruling | Built behaviour and user-visible result |
|---|---|---|
| **`V102`** | Adopt | `AvatarMenu` (`SidebarParts.tsx`) displays muted right-aligned `.menu-key` text on three rows: the Settings shortcut (`Ctrl+,` / `Cmd+,`), the Keyboard shortcuts chord on the Help submenu row (`Ctrl+/` / `Cmd+/` immediately left of the chevron), and the sign-in summary (`props.line`) on the Log out row when non-empty. |
| **`L010`** | Adopt | `Space` (`SidebarParts.tsx`) carries an optional `group` (`"code"` for Repositories and Forge/Code in `App.tsx`); `SpaceRail`'s More menu inserts `<hr className="chat-menu-sep" />` whenever adjacent spaces differ in `group`, ends each item button with a muted `.row-end` icon (`check` when pinned, `chevronRight` when unpinned), and hides `.pin-space` (`opacity: 0; width: 0`) until the row is hovered or receives keyboard focus (`.menu-row:hover`, `.menu-row:focus-within`). |
| **`V076`** | Adopt | `SubagentsPanel.tsx` removes `.subagent-state` and renders one `<AgentMark id={agent.id} working={props.working(agent.id)} />` per subagent; `AgentMark` (`agentmarks.tsx`) pulses gently via `.agent-mark.working` (`1.4s` opacity keyframe, suppressed under `prefers-reduced-motion: reduce`) and exposes `aria-label` (`"working"` or `"idle"`, or explicit `label`). |
| **`V074`** | Adopt | `<SubagentsPanel>` moves out of the composer dock into the scrollable chat stream column (`App.tsx`, immediately after `<NightCards>` and before `<PauseLine>`), sitting directly below the conversation turns. |
| **`V009`** | Adopt | `SpaceRail` unconditionally draws `<span className="rail-line" role="separator" />` below More (even with zero pinned spaces) and, in full Electron windows (`!POPOUT && HOST === "electron"`), draws a **Code review** (`fileDiff`) rail button below the separator that closes Settings if open and toggles `reviewOpen` (switching `prefs.layout` from `"chat"` to `"split"` if needed so the review pane is visible). |
| **`V034`, `V153`, `V115`** | Keep ours | Code unchanged; `scripts/qa/desktop_look.tsv` records each in column 6 (`value; reason`) as an owner-approved deliberate difference (§6) so `scripts/qa/desktop_look.py` passes without false misses. |

### 11.3 Defaults, limits and failure modes

- **Defaults and limits:** The **Code review** rail button is shown by default in full desktop windows (`HOST === "electron"` and `!POPOUT`), omitted in pop-outs, detached panes, IDE panels (`IN_EDITOR`) and `ragon web`; `SpaceRail` displays at most the user's pinned spaces below **Code review**; sidebar thread rows still cap inline working subagent marks at three (`App.tsx:4403`).
- **Failures:**
  - When `props.line` is empty or `onLogOut` is absent (for example, local single-user mode without sign-out), `AvatarMenu` omits the third `.menu-key` cleanly rather than rendering an empty box.
  - When no `"code"`-group space is active (desktop without Forge or web Repositories), `L010` renders no trailing or leading `<hr>` divider.
  - When a user clicks **Stop** on a subagent in `SubagentsPanel` whose `activeTurnId` this window has not seen (`App.tsx:4985–4987`), the window keeps the subagent row intact and shows the actionable toast `"Open the subagent to stop it: this window has not seen its turn start."`.
  - Under OS reduced-motion settings (`prefers-reduced-motion: reduce`), `.agent-mark.working` disables animation without losing its accessible `"working"` state label.

### 11.4 Numbered tests to write first

1. `desktop/ui/src/sidebarlook.test.tsx::shows_a_grey_value_on_three_rows_of_the_account_menu` (`V102`) — opens `AvatarMenu` with `settingsKey`, `shortcutsKey` and `line` and asserts `.avatar-menu .menu-key` has three non-empty values (`Ctrl+,`, `Ctrl+/`, and `line`); fails on `next/0.9.13` where only one row carries `.menu-key`.
2. `desktop/ui/src/sidebarlook.test.tsx::ends_more_menu_rows_with_chevron_or_check_and_divides_groups` (`L010`) — renders `SpaceRail` with ungrouped and `group: "code"` spaces (one pinned, one unpinned), opens More, and asserts `.row-end` renders `check` for pinned and `chevronRight` for unpinned, `<hr className="chat-menu-sep" />` separates the groups, and `.pin-space` remains keyboard-reachable on focus.
3. `desktop/ui/src/SubagentsPanel.test.tsx::renders_one_pulsing_or_idle_agent_mark_without_separate_state_cell` (`V076`) — renders working and finished subagents and asserts zero `.subagent-state` nodes exist, `.agent-mark.working` carries `aria-label="working"`, and finished rows carry `.agent-mark` without `.working` and `aria-label="idle"`.
4. `desktop/ui/src/AppSend.test.tsx::places_the_subagent_card_in_the_chat_stream_above_the_composer` (`V074`) — opens a thread with a subagent and asserts `.subagents` is a descendant of the scrollable stream container and precedes the composer footer in DOM order.
5. `desktop/ui/src/sidebarlook.test.tsx::always_draws_the_rail_line_and_toggles_code_review_from_the_rail` (`V009`) — renders `SpaceRail` with `pinned={[]}` and `onReview`, asserting `.rail-line` and the `Code review` button exist and clicking `Code review` toggles `reviewOpen` (and switches `"chat"` layout to `"split"`).
6. `tests/test_desktop_look.py::test_settled_keep_rows_and_five_look_rows_match_table` (`V034`, `V153`, `V115` + `V102`, `L010`, `V076`, `V074`, `V009`) — validates that `scripts/qa/desktop_look.tsv` carries explicit `value; reason` entries for `V034`, `V153` and `V115` and updated target assertions for the five matched rows.

---

## 12. Missing reference screens and the release study (#4986)

Owner rulings of 2026-12-24 (`13:25Z` and `13:27Z`, follow-ups to the #79 reference-app study of 2026-12-20): every missing screen of the reference app is either built in Ragon's local-first architecture (functional coverage with Ragon’s own visual design and wording. Keep reference captures private and outside the repository) or closed with a written product ruling, and both reference studies (look and behaviour) run before every release. Package `#4986` groups items `#2086`, `#2087`, `#2088`, `#2089`, `#2090`, `#2092`, `#2093` and `#2094`.

### 12.1 What exists today

| Item | What exists on `next/0.9.13` (`512121fc4c`, `file:line`) | Gap |
|---|---|---|
| **#2086** Documents & pages (25 screens) | §3.11 `U84` and §6 marked Space (`D39`) vendor-only (`None`). Ask renders artifacts (`desktop/ui/src/ArtifactView.tsx`) and **Files from answers** (`desktop/ui/src/AskFiles.tsx`, [RAGON_DESKTOP](./DREAMFERENCE_RAGON_DESKTOP.md) §16 B30); `ragon-docs` indexes read-only folders (`desktop/ui/src/SettingsDialog.tsx:283,296`). | No local Pages/Spaces workspace next to chats (pages, sites, images, spaces, favourites, trash, page/icon/insert/file menus, per-page effort & permissions). |
| **#2087** Explore page (3 screens) | Customize (`desktop/ui/src/ExtensionsView.tsx:45,107,465–482`) has `Skills` and `Plugins` (`Plugins`, `MCP servers`, `Apps`); Scheduled (`desktop/ui/src/ScheduledView.tsx`) has Night Shift templates (§9.1 Q3); §3.12 `U100` names Explore (`U65`), unbuilt. | No 3-screen local **Explore** surface browsing starter tasks plus installed skills, MCP tools and files. |
| **#2088** Computer use (2 settings screens + control) | §3.11 `U91` and §6 list `Settings › Computer use` as `None`; `desktop/ui/src/SettingsDialog.tsx:918` carries only a `"computer"` label token (`paneComputer`). No screen-capture/input controller or per-app OS consent exists in `desktop/` or `ragon-rs/`. | Missing safety design, `Settings › Computer use` (2 screens: master switch/OS permissions + per-app consent list) and the cross-platform controller. |
| **#2089** Getting-started checklist (4 screens) | `desktop/ui/src/WelcomeDialog.tsx:37` (`App.tsx:5323`, [DESKTOP_PARITY_CLAUDE](./DREAMFERENCE_RAGON_DESKTOP_PARITY_CLAUDE.md) §2.12, [RAGON_DESKTOP](./DREAMFERENCE_RAGON_DESKTOP.md) §16 B6) shows a first-run modal; `desktop/ui/src/SidebarParts.tsx:233–246` (`FirstSteps`, mounted at `desktop/ui/src/App.tsx:4701–4707` via `prefs.firstStepsHidden` at `desktop/ui/src/prefs.ts:62`) shows a 3-step sidebar card with a linear `.meter` and `x` close button. | `FirstSteps` lacks the node-connection step ("find the node"), collapse/expand state, the `…` actions menu and the collapsed progress marker across the 4 reference screens. |
| **#2090** Code-review settings (1 screen) | `desktop/ui/src/SettingsDialog.tsx:108,167,768–792` defines `CommandReview` (`pageCommandReview` under `Coding`: `Reviewer` and `When to ask`, applied at `desktop/ui/src/App.tsx:1731–1738`, tested in `desktop/ui/src/AppCommandReview.test.tsx:343–373`), gated behind `[features] desktop_review_settings === true` (`App.tsx:204`). Local PR/diff review instructions live in `Settings › Git` (`SettingsDialog.tsx:109`, B32); §3.11 `U95` noted Codex's cloud webhook setup. | `desktop_review_settings` is still off by default, and no written ruling links `Command review` + `Settings › Git` as Ragon's local counterpart to `U95`. |
| **#2092** Full behaviour walk-through | `desktop/electron/e2e/ui-match.e2e.ts`, `look.e2e.ts` and `chat-match.e2e.ts` test selected flows against `stand-in.ts`. | No complete action-by-action behaviour matrix against the reference app. |
| **#2093** Look on Mac & Windows, 3 sizes + 125 % text | `desktop/electron/e2e/measure-look.e2e.ts:1–35` and `scripts/qa/desktop_look.py:1–35` measure light/dark surfaces on Linux at `1x` scale (plus `800×860` on selected narrow states). | Not run across macOS and Windows at all three window sizes (`1440×900`, `1024×768`, `800×860`) and `125 %` text/zoom in light and dark. |
| **#2094** Pre-release study gate | `docs/dev/release-runbook.md` and `scripts/release_check_suites.py` have no desktop reference-study step (`scripts/qa/desktop_look.py:10` notes nothing runs it as a gate). | Missing release-checklist row and unattended pre-release study runner. |

### 12.2 Dispositions, what is built and what a user sees

1. **#2086 — Local Pages and Spaces workspace (built behind `[features] desktop_pages`, registered in `ragon-rs/home_settings.rs`, default `false` until all 25 screen checks pass; see Q-UI1):**
   - *Storage and accounts:* 100 % local files under `<CODEX_HOME>/pages/<space-id>/` (UTF-8 Markdown pages with YAML/JSON metadata sidecar for custom icon, cover image, favourite flag, soft-deleted `trashedAt` timestamp, per-page model effort and permission profile, plus `images/` and static HTML `sites/` bundles). Nothing leaves the machine; multi-user visibility on `ragon web` follows Ragon's own account home isolation (`AUTH`), never a cloud workspace.
   - *25 screens in 5 groups:* (a) Rail **Pages** space & its sidebar (`New page`, `All`, `Pages`, `Sites`, `Images`, `Recents`, `Favourites`, `Spaces`, `Trash`); (b) Space views, templates picker and trash restore/empty confirmation; (c) Rich block/Markdown page editor with `Insert` menu (table, code block, diagram, local image, link to chat/file), `File` menu (export Markdown/HTML, duplicate, move to space, move to trash) and page icon/cover picker; (d) Per-page controls (effort/permission chip for `"Ask Ragon on this page"` inline turns, and activity/history dialog from local snapshots); (e) Local **Sites** preview (renders the page's static HTML inside Ragon's strict sandboxed preview pane with zero network publishing).
2. **#2087 — Local Explore page (built, 3 screens, on by default):**
   - Reached from the rail's More menu (pinnable) and Customize: (1) **Explore home** — grid of bundled local starter tasks (Ask and Work categories) alongside installed skills (`skills/list`) and local tools, with search and category pills; (2) **Item detail sheet** — shows the exact prompt or skill instructions, required tools/folder, and **Start chat** (pre-filling Ask or Work's composer without auto-sending destructive commands); (3) **Installed & generated view** — filters installed skills, configured local MCP servers (`mcpServerStatus/list`) and **Files from answers** (`AskFiles`, `U100`). Zero network fetches in any air-gap mode.
3. **#2088 — Computer use safety architecture, 2 settings screens and controller (safety design fixed here; gated behind `[features] computer_use = false` by default, registered in `ragon-rs/home_settings.rs`):**
   - *Two Settings › Computer use screens:* (1) **Overview & system permissions** — master toggle (off by default), live OS permission probe (macOS Accessibility + Screen Recording; Windows UI Automation + Desktop Duplication; Linux XDG Desktop Portal `ScreenCast` + `RemoteDesktop` session token), and the read-only **Never-touch denylist**; (2) **Per-app consent table** — every application the user has granted (*View screen only* or *View and control*, scoped to *This turn*, *This chat* or *Until withdrawn*), with per-row **Withdraw** and **Withdraw all**.
   - *Hard denylist (never captured or controlled, even if requested):* Ragon's own windows, password managers and keychains (`1Password`, `Bitwarden`, `KeePass*`, `Keychain Access`, `seahorse`, Windows `Credential Manager`), terminal emulators and shells (commands must go through Ragon's sandboxed shell tool and approval policy), OS elevation/security dialogs (`polkit`, Windows `UAC` secure desktop, macOS `SecurityAgent` / System Settings › Privacy & Security), and web browsers/mail clients whenever `/airgapped on` is active (see **Q-UI2**).
   - *User control during action:* First touch of an unconsented app pauses the turn and shows an inline per-app consent card naming the app binary/bundle ID and requested scope. While active, a persistent **Computer use active — Stop (`Esc` / `Ctrl+Shift+.` / `Cmd+Shift+.`)** indicator names the target app; physical user pointer/keyboard input outside the agent stream immediately pauses injection and requires confirmation to resume.
4. **#2089 — Getting-started checklist in the sidebar (built on `FirstSteps`, 4 screens):**
   - Extends `FirstSteps` (`desktop/ui/src/SidebarParts.tsx:233`, `App.tsx:4701`) to match all four reference states: (1) **Expanded checklist** above `SidebarFoot` with four auto-ticked steps — *Connect to a node* (`account` / node healthy), *Open a project folder* (`serverProjects.length > 0`), *Ask a question* (any Ask thread), and *Run a Work task* (`workThreads.length > 0`); (2) **`…` actions menu** on the header offering *Collapse / Expand* and *Dismiss checklist* (`firstStepsHidden = true`); (3) **Collapsed bar** (`prefs.firstStepsCollapsed: boolean`, default `false`) showing only the title, compact progress pill, and expand chevron; (4) **Progress marker** (`done/total` badge and meter; once `4/4` complete, shows a brief completion state until closed or next launch).
5. **#2090 — Code-review settings disposition (built + written ruling):**
   - Turn `[features] desktop_review_settings` (`desktop/ui/src/App.tsx:204`) **on by default** (`true` when absent, `false` when explicitly `desktop_review_settings = false` or non-boolean) so `Settings › Coding › Command review` (`desktop/ui/src/SettingsDialog.tsx:108,768`) is visible out of the box in Electron, and add a cross-link row in `Command review` to `Settings › Git`'s local `/review` and PR review instructions (`SettingsDialog.tsx:109`, B32). Written ruling recorded in §6 and `desktop_look.tsv` for `U95`: Codex's hosted cloud-repository webhook setup has no counterpart in local Ragon; `Command review` + `Settings › Git` cover local review completely (see **Q-UI3**).
6. **#2092, #2093, #2094 — Reference behaviour study, cross-platform multi-size/125 % look study and pre-release gate:**
   - *#2092:* Checked-in table `scripts/qa/desktop_behaviour.tsv` enumerating every menu bar action, context menu, shortcut, drag-and-drop target, `/` command, `@` mention and Settings control, classified as `same` (naming its automated UI/e2e test), `different:#<issue>` (filed 0.9.13 bug with failing test), or `not_applicable:<reason>` (settled deliberate difference).
   - *#2093:* `desktop/electron/e2e/measure-look.e2e.ts` and `scripts/qa/desktop_look.py` gain `--sizes 1440x900,1024x768,800x860` and `--scales 1,1.25` (100 % and 125 % text/zoom, light and dark) and run natively on macOS and Windows test machines in addition to Linux, checking layout tolerances, zero horizontal text clipping/overflow, and zero overlapping hit-boxes.
   - *#2094:* `docs/dev/release-runbook.md` ("Before the tag") adds the mandatory desktop study step, backed by `scripts/qa/run_desktop_release_study.py`: runs the `#2093` look matrix and `#2092` behaviour verifier on dedicated clean test hosts (never a user's or coordinator's machine; private captures stay outside the repo), failing with exit `1` if any settled `same` row regresses without a release-blocking or next-release tracker issue.

### 12.3 Defaults, owner questions, limits and failure modes

| # | Question for the owner | Default taken here |
|---|---|---|
| **Q-UI1** | Build all 25 screens of the local Pages/Spaces workspace (#2086) in 0.9.13, or rule out the Sites/Spaces screens as vendor-cloud features (`§6 U84`)? | **Build the local 25-screen Pages workspace in 5 sub-groups** under `<CODEX_HOME>/pages/` (local static preview for Sites, zero cloud publishing), gated behind `[features] desktop_pages = false` until all 5 sub-groups pass review, matching #2086's owner goal. |
| **Q-UI2** | Is Computer use (#2088) allowed at `/airgapped on` for non-network local desktop apps, or refused altogether at `/airgapped on`? | **Refused altogether at `/airgapped on`** (and when `ragon airgapped --json` fails closed), because GUI input injection into another desktop app cannot be confined by `bwrap`'s empty network namespace. |
| **Q-UI3** | Does turning `Settings › Coding › Command review` on by default plus `Settings › Git`'s review instructions satisfy #2090, or should local `/review` rules move onto a separate `Settings › Code review` page? | **Existing `Command review` (default on) + `Settings › Git` covers #2090**, with a cross-link between the two and the written ruling on `U95` (no hosted webhook page). |

- **Limits:** Pages files under `<CODEX_HOME>/pages/` are capped at 10 MiB per Markdown page and 50 MiB per attached local image (path-traversal and symlink checks enforced in the main process); Trash retains soft-deleted pages for 30 days or until **Empty trash**; Computer-use consent tokens expire immediately on app quit for *This turn* / *This chat* scopes and cap screenshot frames to the consented window's bounds where the OS portal/API supports window-scoped capture; `FirstSteps` hides automatically once `allThreads.length >= 5` and all steps are done, or when dismissed.
- **Failures:**
  - *Pages disk write failure or external edit conflict:* refuses overwrite when mtime/hash changed on disk since read, showing a diff/reload notice instead of losing text.
  - *Explore when `skills/list` or `mcpServerStatus/list` fails:* renders the bundled starter tasks and an inline retry banner for the failed server list rather than a blank page.
  - *Computer use when OS Accessibility / Screen Recording / XDG Portal permission is missing or revoked mid-turn:* pauses the turn immediately, withdraws active control, and points the user to the missing OS permission row in `Settings › Computer use`; any target matching the hard denylist is refused in the main process before capture or input injection.
  - *`run_desktop_release_study.py` started on a non-isolated host or missing a matrix cell:* refuses to capture unless `RAGON_STUDY_ISOLATED_HOST=1` is explicitly set on a clean test box, and exits `1` if any of the 3 sizes, `1.25` scale, themes or platforms is missing from the study directory.

### 12.4 Numbered tests to write first

1. `desktop/electron/src/pages-store.test.ts::confines_pages_to_codex_home_rejects_symlinks_and_detects_disk_conflicts` and `desktop/ui/src/PagesView.test.tsx::renders_spaces_editor_menus_trash_and_local_site_preview` (#2086) — verifies CRUD across spaces, favourites, trash restore/empty, `Insert`/`File`/icon menus, 10 MiB limit, symlink/zip-slip refusal and zero network calls.
2. `desktop/ui/src/ExploreView.test.tsx::renders_three_local_explore_screens_and_prefills_chat_with_zero_network` (#2087) — verifies Explore home, starter/skill detail sheet and installed tools/files view work at `/airgapped on` and degrade gracefully when `mcpServerStatus/list` errors.
3. `desktop/electron/src/computer-use.test.ts::enforces_per_app_consent_hard_denylist_emergency_stop_and_airgap_refusal` and `desktop/ui/src/SettingsComputerUse.test.tsx::renders_permissions_and_withdraws_app_consent` (#2088) — asserts unconsented apps, password managers, terminals, Ragon itself, OS security dialogs and `/airgapped on` sessions are refused before capture/input, **Withdraw** revokes immediately, and physical user interrupt stops an active session.
4. `desktop/ui/src/sidebarlook.test.tsx::first_steps_covers_node_step_collapse_actions_menu_and_progress_marker` (#2089) — tests all four reference states of `FirstSteps` (4-step list including node readiness, `…` menu collapse/dismiss, collapsed progress pill persisted in `prefs.firstStepsCollapsed`, and completion state; red on today's 3-step uncollapsible card).
5. `desktop/ui/src/AppCommandReview.test.tsx::command_review_settings_are_visible_by_default_and_hide_when_switched_off` (#2090) — asserts `Settings › Coding › Command review` appears when `[features] desktop_review_settings` is absent in `config.toml`, links to `Settings › Git` review instructions, and hides when `desktop_review_settings = false` (red while `reviewSettingsOn` requires `=== true`).
6. `tests/test_desktop_behaviour.py::test_every_desktop_action_has_disposition_and_test_or_issue` (#2092) — parses `scripts/qa/desktop_behaviour.tsv` against `keymap.json`, `SettingsDialog.tsx`, composer commands and menus; fails if any action is unlisted, if a `same` row lacks an existing test, if a `different` row lacks an `#issue`, or if any denylisted/private token appears.
7. `tests/test_desktop_look.py::test_look_checker_enforces_three_sizes_125_percent_text_and_zero_overflow` (#2093) — feeds synthetic and measured `1440×900`, `1024×768` and `800×860` × `1.0` / `1.25` scale light/dark JSON fixtures from macOS, Windows and Linux into `scripts/qa/desktop_look.py`; fails on clipped text, overlapping interactive boxes or missing platform/scale cells.
8. `tests/test_desktop_release_study.py::test_release_runbook_and_study_runner_fail_on_unfiled_regression_or_non_isolated_box` (#2094, paired with `runs/4986.sh`) — verifies `docs/dev/release-runbook.md` lists the pre-release study step and `scripts/qa/run_desktop_release_study.py` refuses non-isolated hosts, exits `0` on a complete clean matrix, and exits `1` on an unfiled `same`-row regression.
