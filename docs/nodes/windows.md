# Windows on AMD Ryzen AI Max

Run the model on your own Windows 11 PC with an **AMD Ryzen AI Max+ 395** (Radeon 8060S graphics, 64 GB or more), without WSL2 or Docker.

In an **elevated PowerShell** window:

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node
```

On a new PC the installer first asks **Is this the first Ragon machine here?** Press Enter for a first machine. **Add to my cluster** offers to switch SSH on, lists the [primaries](connect.md) on your network and asks the one you choose to take this PC in; its admin [approves](connect.md#pairing-by-request). If there is no primary on the network, it offers to make this the first machine instead, with or without SSH. If the install stops before that, run it again: it goes on with your answer. If the installer could not ask, the desktop app does at its first start, and shows the command to run on the primary. It asks again at each start until the primary has added this PC or you choose **First machine**.

## Supported hardware and system

| Item | Requirement |
| --- | --- |
| Processor and graphics | AMD Ryzen AI Max+ 395 with Radeon 8060S (`gfx1151`, PCI ID `1002:1586`) |
| Memory | **64 GB** (entry tier) or **128 GB** (full tier) unified memory |
| Operating system | Windows 11 (`x64`), with current AMD Radeon graphics drivers for `gfx1151` |
| Smart App Control | Off while the Windows release binary is unsigned |
| 32 GiB machines | Client-only; starting `ragon-serve.exe` on a 32 GiB host is refused in plain words naming the installed memory, the host reserve and what the model needs |

## Check the machine first

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 -OutFile fit.ps1
powershell -ExecutionPolicy Bypass -File .\fit.ps1
```

[Will it run on your machine?](../get-started/will-it-run.md) explains the answer.

## What the installer sets up

- **Model server (`ragon-serve.exe`)**: runs directly on the Radeon GPU.
- **A Windows service (`ragon-node`)**: starts the model server with Windows and restarts it if memory runs short.
- **A second Windows service (`ragon-node-jobs`)**: runs the jobs that other machines send, under an account that cannot read the node's keys. `ragon-node` starts and stops it.
- **A third Windows service (`ragon-node-night`)**: works the Night Shift tasks that other machines hand over, under another such account. `ragon-node` starts and stops it too.
- **Terminal agent, web UI and desktop app**: `ragon`, `ragon web`, `ragon-app`, `ragon server start|stop|status` and `ragon audit egress` (checks what reaches the network) are installed for your Windows account.

## Windows settings the node needs {#windows-settings}

At its end the installer says in one report what the node needs of this PC, what is there now, and asks once. It writes every old value down first and changes nothing unless you type `yes`:

- **Your network marked Private**, with a firewall rule that lets computers on that local network reach the model server. Windows marks a new network Public, and there the node cannot be found. With a cable connected, only the cable's network is changed; Wi-Fi stays as it is.
- **The same for a cable network you connect later.** A scheduled task, `Ragon network setup`, does it when Windows reports the connection. A network that you set back to Public stays Public.
- **The graphics memory and the page file for the Advisor**, see below. Only this restarts the PC.

To do it later, run in PowerShell as administrator:

```powershell
ragon server setup          # says what this PC needs, asks once and sets it; new memory restarts it
ragon server setup --plan   # only says what would change
```

An installation that nobody watches changes nothing and does not restart. To allow all of it, run the installer with `-HostSetup` in an elevated PowerShell:

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node -HostSetup
```

## Graphics memory and page file for the Advisor {#advisor-memory}

A PC that carries one half of the Advisor needs 96 GB of graphics memory and a larger page file than Windows chooses. The node works without either. At its end the installer says what is there and what is needed, and asks once. Type `yes` and Ragon writes the old values down, sets both and restarts Windows once. The restart closes open programs, so save your work first. With any other answer nothing changes.

If the graphics driver does not let Ragon set the graphics memory, nothing changes and the installer tells you what to choose under **Variable Graphics Memory** in AMD Software: Adrenalin Edition. To set both later, run `ragon server setup` as above.

It also changes nothing, and gives the reason, when the PC has less than 128 GB of memory, the system drive has too little free space or is protected by BitLocker, or a value cannot be read. `ragon server status` says after the restart whether both values hold.

The old values are in `Ragon-Node-Settings\memory.json` in the Program Files folder.

## Uninstall puts the settings back {#settings-back}

To uninstall the node, run in an elevated PowerShell:

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node -Uninstall
```

The uninstall puts back what the set-up changed: the networks' marks, the firewall rules, the scheduled task, and last the graphics memory and the page file. A value that you changed since stays as it is, and the uninstall says so. The graphics memory needs a restart, so that part has its own question, or add `-HostSetup` to the command to allow it. If you say no, the old values stay in `Ragon-Node-Settings`, together with the program that can put them back later; the uninstall prints the command.

To put everything back without uninstalling, run `ragon server setup --restore` in PowerShell as administrator. With `--plan` it only says what would go back.

## SSH for pairing

Node pairing is on by default. To turn it off, set `node_pairing_v2 = false` under `[features]` in `.config\dreamference\config.toml` in your user folder; the installer then offers no pairing, also after **Add to my cluster**. Otherwise the node installer offers to configure and start Windows OpenSSH Server, if it is already installed and has been started once. It changes nothing unless you type `yes`; `-NoSshd` skips the question.

To undo it, open an elevated PowerShell at the PC itself, not over SSH, and run:

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 -OutFile install.ps1
powershell -ExecutionPolicy Bypass -File .\install.ps1 -Role node -UndoSsh
```

If you changed the Ragon block in `sshd_config` yourself, undo leaves that block as it is and tells you.

If you allowed SSH, the installer then offers to ask an existing primary to pair with this PC. Type `yes` to ask; a new window shows the comparison code for the admin. You can also ask later: see [A Mac or Windows node](connect.md#pairing-request-mac-windows).

## What works

- **Coding agent**: the default model serves your terminal, the desktop app, VS Code and other computers on your network, on networks set to Private or Domain in Windows, not on Public ones.
- **Structured output**: JSON schema and constrained output.
- **Images**: not supported; an image request gets an HTTP 400 error.

## Troubleshooting {#troubleshooting}

### `ragon-serve.exe` refuses to start on a 32 GiB machine

32 GiB is too little for Windows and the model. `ragon-serve.exe` exits with status `3` and prints one plain sentence naming the installed memory, the host reserve and what the model needs. Install without `-Role node` to use the machine as a client connected to another node.

### Smart App Control blocks the installer or `ragon-serve.exe`

Until Windows code signing is in place, Windows 11 Smart App Control blocks unsigned executables. Turn Smart App Control off in Windows Security on a machine where you test the Windows build, or keep Windows as a browser client against `ragon web` on another node.

### An image request fails with an HTTP 400 error

The HIP backend serves text and structured JSON requests only, and answers image attachments with an HTTP 400 error (`"images are not supported on the HIP backend"`).

### Check the Windows node service

```powershell
sc.exe query ragon-node
ragon server status --name ragon-node
ragon audit egress
```

## Related pages

- [System requirements](../get-started/system-requirements.md)
- [Will it run on your machine?](../get-started/will-it-run.md)
- [Installation](../get-started/installation.md)
- [Linux on AMD Ryzen AI Max](amd-linux.md)
- [Node troubleshooting](troubleshooting.md)
