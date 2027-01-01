# Install the desktop app

Install Ragon to get the desktop app and terminal client together.

![The first launch of the desktop app, asking how you want to start](../../assets/desktop/install.png){ width="1280" height="800" loading="lazy" }

## Install and open Ragon {#install-and-run}

On Linux or macOS, paste this into a terminal:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

On Windows, paste this into PowerShell:

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Open **Ragon** from the application menu on Linux, **Applications** on macOS or **Start** on Windows. Sign in with your Ragon account when prompted. If your model runs on another computer, [connect to your node](../../nodes/connect.md).


If the copy of Ragon Desktop you are updating is running, the installer finishes installing the
terminal commands and leaves the app in place. Close Ragon and rerun the installer to update the app.

## On Linux

The installer offers the desktop app on Debian and Ubuntu for Arm and x86-64, including DGX Spark. If it reports missing desktop libraries, install the packages it lists.

If the installer asks you to set up the Chromium sandbox on Ubuntu, run the exact command it prints. For the default install location, that command is:

```bash
~/.local/share/dreamference/ragon/app/install-sandbox-profile.sh
```

Then open **Ragon** from your application menu or run `ragon app`.

### From a zip or an unpacked folder (Linux)

On Ubuntu, if an unpacked copy needs a sandbox profile, open a terminal in the unpacked app folder and run:

```bash
./install-sandbox-profile.sh
./Ragon
```

Run the profile script again if you move the folder.

## On a Mac (preview)

The release supplies preview apps for Apple silicon and Intel Macs. If macOS asks for access to the local network or to a folder you opened in Work, allow it for the app to reach that node or folder. You can change these permissions in **System Settings › Privacy & Security**.

Remote control and Desk work are not supported on Intel Macs.

To use Git features such as review, commits and worktrees, install Apple's Command Line Tools if Git is missing:

```bash
xcode-select --install
```

The preview uses an ad-hoc signature. Developer ID signing and notarization are planned.

## On Windows (preview)

The release supplies preview apps for Windows 11 on x86-64 and Arm. The PowerShell installer selects the package for your PC and adds a Start menu entry. Windows policies that require a signed installer can block the preview. Signed Windows installers are planned.

## Other ways to install

The release page also provides a Linux package, macOS disk images and Windows installers. The scripts above select the matching app and check it against the release's signed checksum file. For a terminal-only installation, use the app opt-out in the [installation guide](../../get-started/installation.md).

Quit the desktop app before running `ragon update` so it can update the app with the terminal client. Then [open your first question or project](use.md).
