# Keyboard shortcuts

These are the default keys of the terminal agent, the screen you get when you run `ragon` in a project folder. Inside a session, press `?` while the message box is empty to show the shortcuts, and use `/keymap` to change them.

## In a session

| Keys | What it does |
| --- | --- |
| `Enter` | Send the message |
| `Shift+Enter` or `Ctrl+J` | Start a new line in the message |
| `Tab` | Queue the message while a task is running |
| `Esc` | Interrupt the running task |
| `Ctrl+R` | Search your earlier messages; `Ctrl+S` searches the other way |
| `Ctrl+T` | Open the transcript of the session |
| `F3` | Find text in the transcript |
| `Ctrl+G` | Edit the message in your external editor |
| `Ctrl+O` | Copy the last answer |
| `Ctrl+L` | Clear the screen |
| `Alt+R` | Switch raw output on or off |
| `Alt+,` or `Shift+Down` | Lower the reasoning effort |
| `Alt+.` or `Shift+Up` | Raise the reasoning effort |
| `Alt+S` | Stop waiting for the [advisor](advisor.md), while its line is shown |

## Edit a message

| Keys | What it does |
| --- | --- |
| `Ctrl+A` or `Home` | Go to the start of the line |
| `Ctrl+E` or `End` | Go to the end of the line |
| `Alt+B` and `Alt+F` | Move back or forward one word |
| `Ctrl+W` or `Alt+Backspace` | Delete the word before the cursor |
| `Ctrl+U` | Delete to the start of the line |
| `Ctrl+K` | Delete to the end of the line |
| `Ctrl+Y` | Put back the text you deleted last |

Type `/vim` to edit the message with Vim-style keys, and `/vim` again to go back.

## Slash commands you will use often

Type `/` in the message box to see the list of commands.

| Command | What it does |
| --- | --- |
| `/new` | Start a new chat |
| `/resume` | Resume a saved chat |
| `/compact` | Summarize the conversation so that it stays within the context limit |
| `/diff` | Show the changes in the project, including new files |
| `/review` | Review your current changes |
| `/permissions` | Choose what the agent is allowed to do |
| `/status` | Show the session settings and token use |

Some terminals and desktop environments take a key combination for themselves before the program sees it. If a shortcut does nothing, check your terminal's own key settings or bind another key with `/keymap`.

See [Commands and flags](commands.md) for the commands you run from the shell.
