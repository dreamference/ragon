# Review code changes

Review changes from a Work chat before you keep them or commit them to your repository.

1. Open the [desktop app](use.md) and start a **Work** chat in a Git project.
2. Ask Ragon to make one small change. When it finishes, open **Review** in the chat toolbar.
3. Choose **Last turn** to see changes from that turn, or **Unstaged** to inspect changes in the working copy. Select a file to read its diff.
4. To ask for a correction, leave a comment on the relevant line and send the comments to the chat. Open **Review** again after Ragon responds.

![The Review pane beside a Work chat: the changed lines of one file, with a comment being written under a line.](../../assets/desktop/review.png){ width="1280" height="800" loading="lazy" }

## Undo a change

In **Unstaged**, select **Undo** on a file to put it back as it was committed, or **Revert hunk** to undo one part of it. Ragon asks before it does either. **Edit** lets you correct a part by hand.

## Commit changes

Select **Accept** on each file you want to stage. Choose **Staged** to check what is ready to commit. In the review pane, enter a commit message and select **Commit**. Use **Include unstaged** only if you intend to commit the other working-copy changes in the pane too.

If you share the working copy with an editor or another chat, **Unstaged** can include changes made outside this conversation. Use **Last turn** to start with what the agent changed.

## Review a branch

Choose **Branch** to compare your branch with its base. This helps you read the changes together before sharing them with your team.

A pull-request tab is switched off by default; turn on **A pull-request tab** in **Settings › Git** to use it through your signed-in GitHub CLI (`gh`) when the session is not air-gapped. The review pane works with the Git repository on your computer. On macOS, if Git controls are unavailable, see [Install the desktop app](install.md#on-a-mac-preview).
