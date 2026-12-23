# Ragon in VS Code

Use Ragon in your editor to start chats, review changes and respond to approvals beside your code. For IntelliJ IDEA, PyCharm and similar editors, see [Ragon in JetBrains editors](ide-jetbrains.md).

## Install and open Ragon

1. [Install Ragon](get-started/installation.md) on the machine running the editor. Use VS Code 1.96 or later, or a compatible build.
2. With the editor installed, run this in a terminal:

   ```bash
   ragon ide install
   ```

3. Open the **Ragon** view in the editor sidebar and sign in with your Ragon account when prompted. Open a folder and send your first message. Try “Find where this project loads its settings.”

## Work in the editor

The composer can include editor context such as the active file and selection. Check the context chip before sending. Use **Add file to thread** or **Add selection** to attach something specific.

Review a proposed change in the editor's diff view and choose **Accept** or **Decline**. If the file has unsaved edits, save or revert them before accepting the change. Command approvals show the command and its working folder.

## Install offline

Download the `ragon-vscode-<version>.vsix` from the [release page](https://github.com/dreamference/ragon/releases) on a connected computer and copy it to the editor machine. In the editor, run **Extensions: Install from VSIX…** and select that file. Editor-store distribution is planned.

## Use a remote editor window

In an SSH, WSL or container window, install Ragon in the remote environment where the files are. If the extension cannot find the agent there, open the editor's settings and set `ragon.executable` to its absolute path. Leave this setting empty to use `PATH` and the standard install locations.

The extension uses the installed Ragon client to reach your node. See [Connect from another computer](nodes/connect.md) and [Privacy and security](reference/privacy.md).
