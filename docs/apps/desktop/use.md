# Use the desktop app

Ask questions and work on projects in a dedicated Ragon window.

![A Work chat in the desktop app, with the project in the sidebar and the composer below](../../assets/desktop/use.png){ width="1280" height="800" loading="lazy" }

1. [Install the desktop app](install.md) and open **Ragon**.
2. Sign in with your Ragon account when prompted.
3. Choose **Ask › New question** to ask about anything, or **Work › New project** to choose a project folder. Send a message to start.

On Linux, `ragon app` opens Ask and `ragon app --work` opens Work.

## Ask

Attach a file, paste a screenshot or dictate a question. If Ragon creates a document or image, select **Open** on its file card. See [Ask a question](../ask.md) for the controls and requirements.

To use the question in an existing project, select **Continue in a project**. Ragon copies the conversation into Work and keeps the original in Ask.

## Work

- **Choose a working copy.** In a Git project, **Local** works in your checkout. **Worktree** gives the chat a separate checkout. Use **Hand off**, `/worktree` or `/local` to copy your changes and continue the chat on the other side. The copy preserves staged changes separately from the files on disk and includes untracked files, ignored files selected by `.worktreeinclude`, and `AGENTS.override.md`. Both paths and the count of ignored files left behind appear in the chat. Matching files can stay in place on a return trip or retry. A clean tracked file can receive your edit when Git can reproduce its exact bytes, including converted line endings. Hand off stops at files that use Git filters and names the file. For a deletion or rename, the chat shows where the previous file was saved. Conflicting edits stop the copy and the message names the path. After returning to Local, **Remove previous worktree** asks for confirmation if ignored files would be deleted. The local checkout always stays.
- **Set permissions.** Choose **Ask for approval**, **Full access** or **Read only** in the composer. Full access is unavailable while air-gapped. Review any approval request before allowing a command to run.
- **Check the result.** Open [Review](review.md) to inspect code changes and ask for corrections.

Ragon can’t open a terminal while the Windows sandbox is on, but it can still run commands in chat, and you can use Windows Terminal in this folder.

## Get back to your conversations

Choose another question or chat from the sidebar, or use its menu to rename or archive it. **File › New Window** opens another window. If the same chat is open twice, one window has the composer and the other follows along.

Set the theme under **Settings › Appearance**. Use **Settings › Keyboard shortcuts** to find the shortcuts for your platform.

## Other tools

- **Scheduled** opens [Night Shift](../../night-shift/overview.md) and its results, and [automations](automations.md) once you switch them on.
  Start the web server once using the instructions for [Mac](../../night-shift/scheduled-tasks.md#on-a-mac) or [Windows](../../night-shift/scheduled-tasks.md#on-windows).
- **Customize** is where you manage [extensions to the agent](../../extend/overview.md).
- **Admin** opens node controls for accounts with the administrator role. See [Admin mode](../admin.md).
- Use the Files view to [work with documents](desk.md), or [open a web page](browser.md) from Work.
