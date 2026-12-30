# Find code in a project

Use Ragon's code index to find definitions, callers and references before you change a project.

Ragon only builds indexes on Linux. On macOS and Windows, queries can use an existing index. If the repository has no index, use file search instead.

Open the repository and ask Ragon a question about it:

```bash
ragon "Find the program's entry point and explain which functions it calls during startup."
```

Ragon can use the index when it is available. If you have just opened the repository for the first time on Linux, give indexing time to finish. Use `ragon-code status` in the repository to check what is ready.

## Look up a symbol yourself

Replace `main` with a name from your code.

| Command | What it finds |
|---|---|
| `ragon-code def main` | Where the name is defined. |
| `ragon-code refs main` | Places where it is used. |
| `ragon-code callers main` | Definitions that refer to it. |
| `ragon-code search startup` | Definitions whose name or source matches the search terms. |

Run `ragon-code --help` for the available queries. The results can only cover files the index includes. Use a file search when a file is excluded or a language is not indexed.
