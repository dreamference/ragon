# Ragon in VS Code

Use Ragon in your editor to start chats, review changes and respond to approvals beside your code. For IntelliJ IDEA, PyCharm and similar editors, see [Ragon in JetBrains editors](ide-jetbrains.md).

## Install and open Ragon

No package of the extension comes with Ragon yet, so `ragon ide install` alone finds nothing to install. Until a release carries one, build the package from Ragon's source with Node.js and pass it to the command.

1. [Install Ragon](get-started/installation.md) on the machine running the editor. Use VS Code 1.96 or later, or a compatible build.
2. In a copy of Ragon's source, build the package:

   ```bash
   npm --prefix desktop/ui ci --ignore-scripts
   npm --prefix ide/vscode ci --ignore-scripts
   npm --prefix ide/vscode run package
   ```

3. With the editor installed, pass it the `.vsix` file this wrote:

   ```bash
   ragon ide install --vsix <file>
   ```

4. Open the **Ragon** view in the editor sidebar and sign in with your Ragon account when prompted. Open a folder and send your first message. Try “Find where this project loads its settings.”

## Work in the editor

The composer can include editor context such as the active file and selection. Check the context chip before sending. Use **Add file to thread** or **Add selection** to attach something specific.

In the **Ask for approval** mode, Ragon edits files in the open folder and asks before anything else. Choose **View changes** under an edit to see its diff in the Ragon view. An approval card shows the command and the reason for it; choose **Allow once** or **Deny**.

![VS Code with the Ragon view beside the changed file: Ragon edited cart.py and asks to run the project's tests.](assets/ide/vscode.png){ width="1280" height="800" loading="lazy" }

### Review changes in the editor's diff view

Ragon can also open a change in the editor's own diff view. This is new and switched off by default. To turn it on, add this to `~/.ragon/config.toml` and reload the editor window. If the file already has a `[features]` section, add only the second line to it.

```toml
[features]
ide_native_diffs = true
```

To be asked before every edit, choose **Read only** in the message box. When Ragon asks to apply a change, run **Ragon: Open native diff** from the Command Palette. Then use the check mark or the cross above the diff to accept or decline it. If the file has unsaved edits, save or revert them first. The check mark is there only when the diff shows everything Ragon asks for. It is not there while two diffs of several files are side by side. In these cases, answer in the Ragon panel.

![A proposed change to cart.py in the VS Code diff view, beside the Ragon view that asks whether to apply it.](assets/ide/vscode-diff.png){ width="1280" height="800" loading="lazy" }

## Install offline

Releases carry no package yet. Build the `.vsix` on a connected computer as described above and copy it to the editor machine. In the editor, run **Extensions: Install from VSIX…** and select that file. Editor-store distribution is planned.

The **Extensions** view shows the number the editor stores use, not the Ragon release, because they take three parts only. Release X.Y.Z shows as X.Y.((Z + 1) × 1000): Ragon 0.9.12 shows as 0.9.13000. A patch release X.Y.Z.P shows as X.Y.((Z + 1) × 1000 + P + 1): Ragon 0.9.12.1 shows as 0.9.13002.

## Use a remote editor window

In an SSH, WSL or container window, install Ragon in the remote environment where the files are. If the extension cannot find the agent there, open the editor's settings and set `ragon.executable` to its absolute path. Leave this setting empty to use `PATH` and the standard install locations.

The extension uses the installed Ragon client to reach your node. See [Connect from another computer](nodes/connect.md) and [Privacy and security](reference/privacy.md).
