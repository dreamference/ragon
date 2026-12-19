# Extend Ragon

Ragon's agent can do more than its built-in tools allow, in two ways, both on your machine.

| Extension | What it is | Needs the network? |
| --- | --- | --- |
| **[Skills](skills.md)** | Folders with a `SKILL.md` that the model reads when a task matches its description. Ragon finds them in its own folders and in those of other agents that use the same file (`ragon skill list` shows what the model is offered). | Only to search public catalogues |
| **[Your documents](documents.md)** | An index of your own files (Word, Excel, PowerPoint, PDF, text) that the agent searches and cites; citations open the source. | No: works with `/airgapped on` |
| **[Desk work](documents.md#creating-and-editing-office-files-desk-work)** | The agent creates and edits Word, Excel, PowerPoint and PDF files in a workspace folder. | No |

Skills from a repository are linked only once you have trusted the repository in Ragon.

To change the model the agent talks to, see [Changing models](../models/changing-models.md).
