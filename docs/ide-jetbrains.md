# Ragon in JetBrains editors

Use Ragon in a tool window beside your code in IntelliJ IDEA, PyCharm and other JetBrains editors. You can send messages, see each change as a diff, answer approvals and undo a turn's file changes.

This plugin is new and is switched off by default. For everyday work, use the [terminal](terminal/overview.md), the [desktop app](apps/desktop/use.md) or [VS Code](ide.md).

## Before you start

- A JetBrains editor, version 2025.3 or later.
- [Ragon installed](get-started/installation.md) on the computer that runs the editor.
- A signed-in Ragon. The plugin has no sign-in window, so run `ragon` in a terminal once and sign in there.

## Turn it on

Add this to `~/.ragon/config.toml`. If the file already has a `[features]` section, add only the second line to it.

```toml
[features]
jetbrains_plugin = true
```

If you set `CODEX_HOME`, use the `config.toml` in that folder. A project's own settings cannot turn the plugin on. To check what the plugin will read, run:

```bash
ragon ide-bridge --features
```

It prints `{"jetbrains_plugin":true}` when the plugin is on.

## Install the plugin

In the editor, open **Settings > Plugins > Marketplace** and search for Ragon. If it is not listed, it has not been published there yet. You can then build it from the source code with JDK 21, in the `ide/jetbrains` folder:

```bash
./gradlew :plugin:buildPlugin
```

The file is in `plugin/build/distributions`. Choose **Install Plugin from Disk** in the Plugins settings, select the file, and restart the editor.

## Send a message

1. Open a project, then open the **Ragon** tool window on the right. It says **Connected to** and the path of the Ragon it found.
2. Check the line above the message box. It shows what goes with your message: the active file, selection, open tabs and problems. Clear **Editor context** to send only your text.
3. Type a message and choose **Send**. Your message, Ragon's answer, the commands it runs and the files it changes appear as plain text, not as a formatted chat.

## Review and undo changes

When Ragon asks to change files, choose **Open diff**, then **Accept** or **Decline**. Save or revert your own unsaved edits in those files first. A command request shows the command and its folder.

![A proposed change to cart.py in the IntelliJ IDEA diff view, beside the Ragon tool window with Open diff, Accept and Decline.](assets/ide/jetbrains.png){ width="1280" height="800" loading="lazy" }

**Review changes** asks Ragon to review the uncommitted changes in your project. **Undo turn's changes** takes back the file changes of the last turn that made any, and names any file it left alone, such as one you have edited since.

## If it does not work

- **The message box is missing.** The switch is off, or was turned on after the window opened. Check the setting, then choose **Restart**.
- **Ragon is not installed on this machine.** Open **Settings > Tools > Ragon** and enter the absolute path of `ragon`, then choose **Restart**.
- **Not connected.** The window gives the reason. Run `ragon doctor` in a terminal, and see [Troubleshooting](terminal/troubleshooting.md).

The plugin talks only to the Ragon on your computer, which reaches your node as usual. The [air gap](nodes/air-gap.md) applies here too.
