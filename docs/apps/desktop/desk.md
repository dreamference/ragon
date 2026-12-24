# Work with documents

Use the Files view in a Work chat to follow a document task and preview the result.

1. Open [Work](use.md) and start a chat in a folder you want Ragon to use.
2. Select **Show as files** in the chat header.
3. Give Ragon a document task. Try “Create a one-page meeting agenda as a Word document and save it in this folder.”
4. Open the file under **What Ragon made** to preview it. Use **Steps** to follow the task as it runs.

![The Files view: the chat, the documents in the folder, a preview of the meeting agenda, and the finished step.](../../assets/desktop/desk.png){ width="1280" height="800" loading="lazy" }

The Files view shows the folder's documents and the files created or changed by the task. Select **Show details** to inspect the work in more detail, or **Show as code** to return to the code view. Ragon remembers the view for that folder.

If a chat has checked pages of a document as pictures, they appear under **What Ragon looked at**. Compare them with the preview, and open the file in your office program before you send it to someone. **Show in folder** opens the place where it is stored.

## Undo a change

Undo in the Files view is switched off by default. To try it, add this to `~/.ragon/config.toml` and open the desktop app again. If the file already has a `[features]` section, add only the second line to it.

```toml
[features]
desk_work = true
```

**Steps** then has **Undo this change**, which puts the folder back as it was before Ragon's last change, and **Undo the whole task**, which goes back to the start of the task. **Bring it back** reverses an undo. The switch also words approval requests in the Files view more plainly.

## Choose a folder

Use a separate folder if you want to keep generated files away from a project. In Work's project picker, choose **New task in a folder…** and select the folder.

See [Documents](../../extend/documents.md) for the bundled office document skills and the local document index.
