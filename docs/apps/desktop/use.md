# Desktop app

`ragon-app` is Ragon in a window of its own, with an application-menu entry, a dock icon and no
browser tabs or address bar. Its main window has the same two views as
[`ragon web`](../web.md#ragon-web-ask-and-work-in-a-browser) in a browser: **Ask**, questions with
no project, and **Work**, the coding agent on your projects, one click apart. It is built the way
the best-known desktop coding agents are built: an Electron app with its own rendering engine and
the agent, `ragon`, bundled inside, so typing stays smooth whatever graphics driver the machine has.

## Ask and Work in the app window

The app window talks to one `ragon app-server` of its own, the `ragon` bundled in the app. Its
sidebar switches between the two views:

- **Ask**: a question with no project. Each question is a chat in a scratch folder of its own
  under `~/.ragon/ask/`, answered with the `ask` prompt (web search with numbered sources, your
  files, your apps). Attach images or files with the clip button or by pasting a screenshot; they
  are copied into the question's folder. Search, rename and archive questions in the sidebar.
- **Work**: projects and their chats, as below.

A file the agent writes for a question (a report, a page, a picture) shows in the answer as a card;
**Open** shows it beside the answer, and it opens there by itself when **Settings › General › Open a
document, PDF or image the agent creates** is on (the default). The question's header has **Files**
(Ctrl+Shift+E), its folder's tree beside the answer, and a button that opens the folder in your file
manager. Work never shows a question's files, and a question shows only its own.

**Continue in a project** (on a question's menu in the sidebar, and on its header) carries a
question into Work: pick a project, and a copy of the question becomes a Work chat in that
project's primary folder, opened in Work, where the agent may read and change the project's files.
The question stays in Ask. The copy starts with the sandbox a question has (it may write in that
folder only, nothing broader); change its permissions there as for any Work chat. A project with no
folder is not offered, and a folder that is gone is refused with a note.

**Quick Entry** asks a question from any app. Turn it on in **Settings › General › Quick Entry**: its
shortcut (Ctrl+Alt+Space until you press another in the field) opens a small box above your windows;
Enter asks the question in Ask and brings the app forward with the answer, Esc closes the box. The
tray icon's **New question…** opens the same box. On a Wayland session an app cannot take a
system-wide shortcut: bind `xdg-open ragon://quick` to a key in your desktop's keyboard settings
instead. The shortcut works while the app runs; tick **Keep Ragon in the tray when its window
closes** so that closing the window leaves it running (Quit still ends it). Both are off until you
turn them on. `ragon://ask?prompt=…` opens a new question with that text in the composer.

**Links in answers.** A web address in an answer (a cited source, a page the agent mentions) is a
link. Clicking it first shows its site and its full address; **Open in your browser** opens it in
your usual browser, **Copy the address** copies it. With `/airgapped on` nothing opens: the dialog
offers the copy only. In `ragon web` the link opens in a new tab after the same question.

**Incognito questions.** **Incognito** in the header of a new question starts one that is not
saved: it is not listed, not kept as a session, not fed to the memories and not found by later
searches. A dashed frame and a note stay on it as a reminder. When you leave it (another question,
a new one, Work, or closing the app), the question, its answers and its folder with every file in
it are deleted for good. The desktop app only.

**Side chat.** **Ctrl+Alt+S** (or `/side`) opens a side chat beside the chat you are in: a free
chat that is not saved, with no folder of its own (it may read the chat's folder, and changes
nothing). Your first message in it carries a recap of the chat, its latest messages. Closing it,
or going to another chat, deletes it; **Keep as a chat** copies it into a saved chat first.
The saved recap of a chat, a copy of it asked where the work stands, is **Recap in a saved copy**
on the chat's menu.

**An AGENTS.md for a repository.** `/init` in Work asks the agent to read the repository (its
build, test and lint commands, its layout and conventions) and write a short `AGENTS.md` at its
root. When it already has one, the agent keeps it and edits only what is wrong or missing. Either
way the file is the turn's change, in the diff, under the chat's permissions: keep it or undo it
there. Words after `/init` go to the agent as your note.

**Earlier questions.** In **Settings › Memories**, **Let the agent search your earlier Ask
questions** (off until you turn it on) keeps a copy of each Ask question and its answers under
`~/.ragon/ask-history/` and gives the agent a skill to search and read them, on this machine and
read only, when you refer to something asked before. Incognito questions are never kept, archived
ones are removed, and turning it off deletes the copies.

**The composer.** A long paste (2,000 characters or 40 lines) becomes an attachment chip: in Ask a
file in the question's folder, in Work a block after your words (Settings › General turns this
off). With **Settings › Suggested prompts** on, the message you are likely to send next shows in
grey in the empty composer; Tab takes it. Every finished turn offers **Fork from here** (a new
chat with the conversation up to there) and **Edit in a new chat** (the conversation before
that message, the message in the composer to change), leaving the chat as it is. A queued
message can be edited and moved up or down.

**Summaries of finished chats.** A chat left alone for a day gets a two-line summary, what you
wanted and what came of it, written by this machine's model in a read-only chat that is not kept,
one chat at a time and only while nothing else is running. Point at the chat in the sidebar to see
it under the title; Search chats shows it too and finds a chat by it. A chat that changes is
summarized again a day later. **Settings › Suggested prompts** turns it off (it is on by default).

**Several chats at once, and deleting for good.** Ctrl-click (Cmd-click on a Mac) chats in the
sidebar to choose them, or Shift-click to choose every chat between the last one clicked and this
one; a bar over the list then offers **Archive** (Ctrl+Z brings them back), **Move** to a project
and **Delete…**; Escape clears the choice. **Delete for good…** is also on a chat's own menu. Deleting
asks first, naming each chat and how many: a deleted chat cannot be restored, and the subagents'
chats it started go with it. A worktree made for it is removed as Archive removes it; files the agent
wrote in a question's folder stay on disk. Nothing is sent anywhere, so it works at `/airgapped on`.

**Earlier versions of a message.** Editing a message, with **Edit** on the last one (or Esc Esc)
or **Edit in a new chat** on any, keeps the message as you sent it: the new words go to a copy of
the chat made before it, and the message then shows `‹ 2 / 3 ›`. Each version is the chat it was
sent in; the arrows open that chat as you left it. Nothing is deleted. An incognito question is
never copied, so its Edit still takes the message back.

The app itself decides what an Ask chat is: the window only names the `ask` prompt, and the app
composes its text, makes the folder and keeps the chat inside it, with the same rules `ragon web`
applies. So a question asked in the app and one asked in a browser live in the same place.

```bash
ragon app --work               # open the app window on Work
ragon app ~/my-project         # Work, with a new thread on that folder
ragon app --thread <id>        # Work, on an existing thread
ragon app                      # the app window on Ask
```

### Several windows

**File › New Window** (Ctrl+Shift+N) opens another window, and each window shows its own question,
chat or project. All of them talk to the app's one agent server: no window starts a second one,
and everything a window sends is checked by the same rules. The menu's **Ask** and **Work** entries
(Alt+Shift+1 and Alt+Shift+2), the tray icon's and `ragon app` bring the window you used last forward on the view
asked for, or open one if none is open; a second `ragon app` or a `ragon://` link never starts a
second copy of the app. The windows you had open when you quit come back where they were, on the
view they showed. Closing the last window quits the app, as before (unless Settings › General keeps
it in the tray).

A chat open in two windows has **one composer**: the window that showed it first, or the one it
was popped out into, sends its messages, answers its approvals and stops its turns. The other
window follows the chat read-only and says so above where the composer would be, with **Go to
that window** and **Use the composer here**, which moves the composer to it.

The terminal and the diff live in the chat's side panel; only a chat (**Open in new window**), a new window and the quick chat have windows of their own.

The app does not start or use [`ragon web`](../web.md#ragon-web-ask-and-work-in-a-browser), which
serves browsers and phones.

Shortcuts are written here as on Linux and Windows. On a Mac, Ctrl is the Command key (Cmd+P
searches files, Cmd+T opens a preview) and Alt is Option; Control+Tab still cycles chats and
Control+L still clears a terminal tab. Settings › Keyboard shortcuts shows each one with the Mac's keys.

### Light and dark

The app follows your computer's light or dark theme, and changes with it while it runs. To keep one
of them whatever the computer uses, open **Settings › Appearance** and pick **Light** or **Dark**
(**System** goes back to following the computer). The choice is kept for the next start, and every
window of the app, the pet's bubble included, changes at once. On the same page you can change the
accent, background and text colours of the theme in front; each theme keeps its own.

### Work

- **Chats grouped by project**, with replies, commands and their output, file changes and the
  turn's diff as they stream.
- **Approvals in the conversation**, Stop (or Esc), steering while a turn runs, and undo of the last
  turn.
- **Context use** with a Compress button, the served model and the `/airgapped` level.
- **A permission picker** with Read only, Workspace and Full Access, as in Codex. Full Access is
  greyed out only at `/airgapped on`; the server itself refuses that combination for every client.
- **`!` commands:** `!git status` in the composer runs the command in your own shell, in the
  chat's folder and with no sandbox, as in the Codex app, and shows its output in the chat. It
  is refused at `/airgapped on`, since nothing would keep it off the network.
- **One app:** opening `ragon app` again brings the running window forward; `ragon://thread/<id>`
  links open Work on that chat.
- **Local or Worktree** under the composer of a new chat in a git project. **Local**, the
  default as in Codex's app, edits your checkout in place, so your editor sees every change.
  **Worktree** gives the chat its own checkout from the branch you pick; the chat's header says
  where its work is, and **Hand off** brings it to your local checkout. `/worktree on` in `ragon`
  (or `ragon worktree on`) makes Worktree the default here too.
- **Night Shift inside a chat:** `/night add <task>` in a Work chat (or Queue in Scheduled
  with "With what was said in …" ticked) queues the task for tonight and shows it in that chat
  as a card: queued, running, then done with its attempts and the branch chosen. The next morning
  the card carries the task's part of the night's report as a note, for you to read; it is never
  sent to the model. **Apply** runs `ragon night apply` in the chat's folder, bringing the branch
  there as uncommitted changes, and **Open the result** opens the run in Scheduled.
- **Night results in the inbox:** each finished run in Scheduled's inbox stays unread until you open
  it, counted on Scheduled in the sidebar and in the tray's menu; **Mark all as read** clears them.
  `ragon-admin night archive` (runs older than four weeks, or `--weeks N`) moves old runs' records,
  transcripts and reports to `~/.ragon/night/archive/`, keeping their branches, and Scheduled's
  **Archive** searches them.
- **More ways to repeat a task:** Scheduled's **Repeat** offers, beside Every night and Every week,
  **On chosen days** (tick the weekdays), **Every N nights** (the first tonight) and **Every month**
  on a day you name (on the month's last day when it is shorter, so the 31st runs on 30 April).
  Repeating tasks still run in the night window. From a terminal: `ragon-admin night every --days
  mon,wed,fri -- <task>`, `--every 3` or `--monthly 15`.
- **MCP servers and plugins:** Skills and tools › MCP servers › **Add an MCP server** takes a command
  with its arguments, environment (`NAME=value` lines) and working folder, or a URL with its headers
  and the name of the environment variable that holds its bearer token: the token itself is never
  written to config.toml, and an `Authorization` header is refused. Each server shows how its start
  went (starts, running, failed to start and why, off), and one you added has **Remove**, which asks
  first. **Plugins** has a search, an **Installed** list where each plugin is turned off or on, and
  **Remove marketplace**; **Install** first shows what the plugin adds (skills, MCP servers, hooks,
  apps), and only the Install there installs it.
- **MCP bundles from a file:** Skills and tools › MCP servers › **Install from a file…** takes an
  MCP bundle (`.mcpb`). Its manifest is shown before anything is unpacked: the name, the author, the
  command it runs, the settings it asks for, and whether a signature is attached (the app does not
  check signatures). Install unpacks it into `~/.ragon/mcpb/<name>/` and adds it to your MCP
  servers; nothing is downloaded, so it works with `/airgapped on` too, except a bundle whose command
  is a package runner such as `npx`. **Remove** takes it out again. Settings you fill in, secrets
  included, are kept in `~/.ragon/config.toml` with the server.
- **First run:** a window with no chats yet shows a welcome page once, with four ways in: open a
  project folder, start a chat with no folder, bring over another agent's setup, or ask a
  question. Each choice, or **Not now**, marks it seen; an upgrade with chats never shows it.
- **The plan as a checklist:** while a turn runs, the agent's plan shows above the composer as steps
  with their status, updated in place, and stays folded in the turn afterwards.
- **Always allow from an approval:** when the server proposes a rule, a command's approval offers
  **Always allow commands starting with …** (naming the command), and a network request
  **Always allow <host>** or **Always block <host>** (the allow choice is not shown at `/airgapped on`).
- **Two chats on one checkout:** starting a turn in a folder where another chat's turn is
  running tells you which, with **Open** and **Hand off to a worktree**; nothing is blocked.
- **Several chats at once:** Ctrl/Cmd-click and Shift-click choose rows in the sidebar for
  **Archive**, **Move to a project** and **Delete**. **Delete for good…** (also on a chat's menu)
  names the chats first and cannot be undone; an Ask question's files stay.
- **Edited messages keep their versions:** editing an earlier message keeps what was sent; the
  message shows `‹ 2 / 3 ›`, and each version opens as the chat it was sent in.
- **Summaries:** a chat left alone for a day gets a two-line summary from the local model, only
  while the model server has nothing else to do. It shows on hover and in Search chats; turn it
  off in Settings › Suggested prompts.
- **Dictation:** Ctrl+Shift+V starts and stops it (in a terminal the same keys paste). Settings ›
  Voice keeps a word list of names, paths and symbols for the speech-to-text step.
- **Ask one click away**, in the same window's sidebar.

Not there yet: choosing a model from the window (the model the node serves is shown).
Night Shift holds back while a Work turn is running, and the machine stays awake until it ends.

## Admin mode, Automations, Desk work and Browser

- **Admin mode (`Ask / Work / Admin`)**: accounts with the `admin` role get the **Admin** switch in the top bar for fleet health cards and history charts, durable jobs, node and account management, model server controls, sidecars and the air-gap switch, TLS key and certificate inventory, and scrubbed support bundles. See [Admin mode](../admin.md).
- **Scheduled Automations (`ragon automations`)**: recurring prompts and repository tasks scheduled with RFC 5545 `RRULE` recurrence rules under one **Scheduled** inbox. Night Shift runs as the `night` kind inside the same scheduler; `ragon-admin night migrate` converts existing Night Shift timers and repeating templates cleanly. In this release, scheduled automations run on Linux only: on Mac and Windows the desktop app saves an automation, but it does not run. A fix is planned for 0.9.12.
- **Desk work (`ragon desk`)**: opening a non-code folder in Work switches to a plain-language document view without git or code chrome. Bundled offline skills create and edit Word (`.docx`), Excel (`.xlsx`), PowerPoint (`.pptx`) and PDF files; `ragon desk check` renders pages to inspect layout defects before finishing, and `ragon desk undo` restores prior workspace snapshots. `ragon desk undo` does not work on Windows yet, so copy important files before editing them there.
- **Controlled browser tool (`ragon browser`)**: when a task needs a real web page, `ragon` can run a headless browser MCP server (`ragon browser serve`) that asks before opening each internet site, and uses isolated ephemeral sessions (no user cookies or saved passwords). Pages on this computer and on the home or local network, and local files, open without asking; cloud metadata addresses ask first. On a network with devices you do not trust, turn `/airgapped` on or do not use browser use. At `/airgapped on` the browser is off: every browser tool is refused, for pages on this computer too, and a browser the agent has open is closed.

## Notes

- **No web server needed.** Ask and Work run on the agent bundled in the app, one agent server for
  the whole app; `ragon web` does not have to be running.
- **Nothing leaves the machine.** The app has no crash reporting, no update checks and none of the
  background services a browser engine normally talks to; `ragon-admin audit egress --app` traces a
  whole session of it and lists every connection it made.
- **Fresh pages on every launch.** `ragon app` clears the window's cached pages each time it opens
  Ask, so an upgraded app never shows a page from before the upgrade.
- **Links open in your browser.** A link that would open a new tab (an external citation, for
  example) opens in the system browser; the window stays where it is.
- **Installed size.** The engine is bundled, so the package is larger than a window on the
  system's browser engine would be: see the release page for the current size.
