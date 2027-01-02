<#
Installs the Ragon client on Windows from a release, with nothing compiled.

    irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex

or, to pick a release:

    & ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Version 0.9.0

It installs `ragon.exe` and its commands (ragon-search, ragon-fetch, ragon-code, and the
sandbox's helpers when the release carries them) into %LOCALAPPDATA%\Programs\Ragon\bin and puts
that folder on your PATH, with no administrator rights. Then Windows asks once for them, to set up
the sandbox the agent's commands run in (which /airgapped on needs), to let ragon find nodes on
Private networks, and to run the egress audit; -NoSandbox skips that, and declining leaves a working
client without a sandbox. The model runs on a Ragon node on your network (a DGX Spark or another
GB10): `ragon` finds it by itself.

It also installs the desktop app, from the release's Ragon-Setup-<version>-<arm64|x64>.exe
(checked against SHA256SUMS), silently and for you alone, under
%LOCALAPPDATA%\Programs\Ragon\App with a Start menu entry; -NoApp leaves it out. Downloaded
by this script rather than a browser, the installer carries no Mark of the Web, so SmartScreen
does not stop it.

It downloads the same assets, by the same names and with the same checks, as `ragon update`
(ragon-rs/src/update.rs), so a machine installed this way is updated by that command, the desktop
app included: the script records the app it installed (desktop-app, beside the bin folder), and
`ragon update` updates an app it finds recorded, under the same checks.

Before preparing an install, the script checks the release manifest's signature and runs the fit
check it lists. A node install stops if that check fails or classifies the machine as client only.
If disk space is short, free the reported space or pass -NoModel to provision the node now
and obtain the weights later. An uninstall does not need the fit check or a release download.

PREVIEW. Windows builds are not signed yet. Smart App Control, which is on in new Windows 11
installs, blocks unsigned programs outright: it must be off to run Ragon (Windows Security,
App & browser control, Smart App Control settings).

Written for Windows PowerShell 5.1, which every Windows 11 machine has, as well as PowerShell 7,
and kept to ASCII so 5.1 reads it the same whatever the code page
(specs/DREAMFERENCE_RAGON_WINDOWS_ARM.md section 16.4).

-Source <folder> installs offline from a folder that holds the release's assets under their own
names (SHA256SUMS and SHA256SUMS.sig among them), checked exactly as a download is; -Version names
the release when the folder does not (a node's engine zip carries it).

Windows node installs use native components, without WSL.

Unless the user's .config\dreamference\config.toml sets [features] node_pairing_v2 = false,
an interactive node install offers to configure and start an already installed, initialized
Windows OpenSSH Server. Run -Role node -UndoSsh from an elevated local console to undo
that choice. -NoSshd skips the offer.

At its end a node install says in one report what the node needs of this PC (its network marked Private
with a firewall rule for the model server, the same for a cable network of later, the graphics memory and
the page file for the Advisor) and asks once. A yes to the memory restarts this PC once and closes the
programs that are open. Without somebody to ask it changes nothing and says what is missing; -HostSetup
is the yes to all of it, the restart too. -Uninstall puts back what is still as Ragon set it; the old
graphics memory and page file come last, after a question of their own or with -HostSetup.

RAGON_RELEASE_REPO names another repository (a fork), RAGON_RELEASE_API another API root (a
test's stand-in server), RAGON_INSTALL_DIR another install folder. GH_TOKEN or GITHUB_TOKEN, when
set, raises GitHub's rate limit and reads a private fork.
#>
param(
    [string]$Version = "",
    [string]$Source = "",
    [switch]$NoPath,
    [switch]$NoSandbox,
    [switch]$NoApp,
    [ValidateSet("client", "node")][string]$Role = "client",
    [switch]$Uninstall,
    [switch]$RemoveData,
    [switch]$NoSshd,
    [int]$Port = 8000,
    [string[]]$EngineArgs = @(),
    [switch]$NoModel,
    [switch]$NoWeb,
    [string]$WebPrimary = "",
    [string]$WebPrimaryUrl = "",
    [switch]$WhatIf,
    [switch]$UndoSsh,
    [switch]$HostSetup
)

$ErrorActionPreference = "Stop"
# Invoke-WebRequest's progress bar slows 5.1's downloads many times over.
$ProgressPreference = "SilentlyContinue"
function Say([string]$Text) { Write-Host $Text }
function Fail([string]$Text) { Write-Host "ERROR: $Text" -ForegroundColor Red; throw $Text }

# -- the node role: functions (specs/DREAMFERENCE_WINDOWS_NODE.md section 6) ---------------------
#
# Everything below takes its folders, tools and hooks as parameters, so tests/windows/
# install-node.Tests.ps1 loads these functions alone (by syntax tree, the script is not run) and
# drives them against a temp prefix with a fake sc.exe, icacls.exe and ragon.exe and hooks that
# record instead of touching accounts, services or the firewall.
#   %ProgramFiles%\Ragon (read-only to users): current\bin, current\engine, previous, staging
#   %ProgramData%\Ragon (ACLs by the table of ragon-node-locator's state module): node, models,
#   advert, jobs, node-id

$NodeServiceName = "ragon-node"
$NodeServiceAccount = "NT SERVICE\ragon-node"
$NodeJobAccount = "RagonJob"
$NodeSandboxAccounts = @("CodexSandboxOffline", "CodexSandboxOnline")
$NodeSshdBegin = "# BEGIN ragon-node (written by install.ps1 -Role node)"
$NodeSshdEnd = "# END ragon-node"
# Owners a folder the node adopts may have: Administrators, SYSTEM, TrustedInstaller (service SIDs,
# S-1-5-80-*, are matched by prefix), plus the installing administrator, passed in.
$NodeTrustedOwners = @("S-1-5-32-544", "S-1-5-18", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464")

function Get-NodePaths([string]$ProgramFiles, [string]$ProgramData, [string]$LinkRoot = "") {
    $Root = Join-Path $ProgramFiles "Ragon"
    $State = Join-Path $ProgramData "Ragon"
    return @{
        Root = $Root; Current = (Join-Path $Root "current"); Previous = (Join-Path $Root "previous")
        SshConsent = (Join-Path $Root "node-ssh-consent")
        Staging = (Join-Path $Root "staging"); Bin = (Join-Path $Root "current\bin")
        Engine = (Join-Path $Root "current\engine"); Record = (Join-Path $Root "node-install")
        State = $State; NodeState = (Join-Path $State "node"); Models = (Join-Path $State "models")
        Advert = (Join-Path $State "advert"); Jobs = (Join-Path $State "jobs"); NodeId = (Join-Path $State "node-id")
        RetainedNodeId = (Join-Path $State "node-id.retained")
        Rescue = (Join-Path $ProgramFiles "Ragon-Generations\ragon-rescue.exe")
        UpdateRecord = (Join-Path $ProgramData "Ragon-Update\record.json")
        MemoryRecord = (Join-Path $ProgramFiles "Ragon-Node-Settings\memory.json")
        Watchdog = (Join-Path $ProgramFiles "Ragon-Primary-Watchdog\ragon-primary-watchdog.exe")
        WatchdogState = (Join-Path $ProgramData "Ragon-Primary-Watchdog")
        LinkRoot = $LinkRoot; LinkBin = $(if ($LinkRoot) { Join-Path $LinkRoot "bin" } else { "" })
    }
}

# The supervisor's `server install` makes the service's account (NT SERVICE\<service>) a member of
# Performance Monitor Users (S-1-5-32-558), so the engine's memory check can read the GPU Adapter
# Memory counter; `server uninstall` takes it out. This is the fallback's copy (ragon-rs/supervisor/
# src/counters.rs): the member by the service SID (S-1-5-80- and the SHA-1 of the upper-cased name),
# which is found also after the service is deleted; "not a member" is no error.
function Get-NodeServiceSid([string]$Service) {
    $Hash = [Security.Cryptography.SHA1]::Create().ComputeHash([Text.Encoding]::Unicode.GetBytes($Service.ToUpperInvariant()))
    return "S-1-5-80-" + ((0..4 | ForEach-Object { [BitConverter]::ToUInt32($Hash, 4 * $_) }) -join "-")
}

function Remove-NodeCounterGrant([string]$Service) {
    try {
        $Name = (New-Object Security.Principal.SecurityIdentifier "S-1-5-32-558").Translate([Security.Principal.NTAccount]).Value.Split("\")[1]
        ([ADSI]("WinNT://./$Name,group")).Remove("WinNT://" + (Get-NodeServiceSid $Service))
    } catch { }
}

# The state directory's table (ragon_node_locator::state::table): one row per (item, who, access).
# Who: SYSTEM, ADMINS, SERVICE, JOB, SANDBOX. Kept in step by the test that compares it to the
# Rust source and by the CI step that applies and checks the Rust table.
function Get-NodeAclTable {
    $Rows = @()
    foreach ($Item in @("Root", "Models", "NodeId", "Advert", "Jobs")) {
        $Rows += , @($Item, "SYSTEM", "F")
        $Rows += , @($Item, "ADMINS", "F")
        $Rows += , @($Item, "SERVICE", "M")
    }
    $Rows += , @("Root", "JOB", "RX")
    $Rows += , @("Models", "JOB", "RX")
    $Rows += , @("NodeId", "JOB", "R")
    $Rows += , @("NodeId", "SANDBOX", "R")
    $Rows += , @("Advert", "JOB", "R")
    $Rows += , @("Jobs", "JOB", "M")
    $Rows += , @("Jobs", "SANDBOX", "M")
    return $Rows
}

# The icacls argument lists (one per item) that make the state directory match the table.
function Get-NodeAclCommands($Paths, [string[]]$Sandbox, [string]$Service, [string]$Job) {
    $Where = @{ Root = $Paths.State; Models = $Paths.Models; NodeId = $Paths.NodeId; Advert = $Paths.Advert; Jobs = $Paths.Jobs }
    $Table = Get-NodeAclTable
    $Commands = @()
    foreach ($Item in @("Root", "Models", "NodeId", "Advert", "Jobs")) {
        $Cmd = @($Where[$Item], "/inheritance:r")
        $Inherit = if ($Item -eq "NodeId") { "" } else { "(OI)(CI)" }
        foreach ($Row in $Table) {
            if ($Row[0] -ne $Item) { continue }
            $Names = switch ($Row[1]) {
                "SYSTEM" { @("*S-1-5-18") }
                "ADMINS" { @("*S-1-5-32-544") }
                "SERVICE" { @($Service) }
                "JOB" { if ($Job) { $Job } }
                "SANDBOX" { $Sandbox }
            }
            foreach ($Name in $Names) { $Cmd += "/grant:r"; $Cmd += "${Name}:${Inherit}($($Row[2]))" }
        }
        $Commands += , $Cmd
    }
    return $Commands
}

# The night queue's private folders (PRIVATE in ragon-rs/src/night_node.rs): a task's CODEX_HOME,
# its logs and its report. The root's entries let the job account read the queue (it answers
# night-status from tasks\); these three inherit nothing: SYSTEM, the Administrators and the service
# that works the tasks (ragon-node-night, tracker #1441; ragon-node of a release before it), with
# full control so that the service can close one again (it does when it starts). Made and
# closed here because taking the state folder over (/reset /T) opens kept ones again.
function Get-NodeNightCommands($Paths, [string]$Service) {
    $Commands = @()
    foreach ($Name in @("homes", "logs", "reports")) {
        $Commands += , @((Join-Path (Join-Path $Paths.State "night") $Name), "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)(F)",
            "/grant:r", "*S-1-5-32-544:(OI)(CI)(F)", "/grant:r", "${Service}:(OI)(CI)(F)")
    }
    return $Commands
}

# The node's web home (%ProgramData%\Ragon\web), made for a `ragon web serve --lan` of the service
# that no release runs yet: a user starts the page with `ragon web start --lan`. It holds the node's CA and server keys, the
# owner token and the paired devices, so it is closed like the night folders: inheritance cut,
# SYSTEM, Administrators and the service alone (the job account's RX on the state root stops here).
# One icacls command (path first): the caller assigns it, `$Command = Get-NodeWebCommand ...`;
# enumerating the result with foreach would run icacls once per argument.
function Get-NodeWebCommand($Paths, [string]$Service) {
    return , @((Join-Path $Paths.State "web"), "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)(F)",
        "/grant:r", "*S-1-5-32-544:(OI)(CI)(F)", "/grant:r", "${Service}:(OI)(CI)(F)")
}

# Makes the web home and closes it with one icacls call, before anything is written in it.
function Close-NodeWebHome($Paths, $Tools, [string]$Service) {
    $Command = Get-NodeWebCommand $Paths $Service
    New-Item -ItemType Directory -Force -Path $Command[0] | Out-Null
    Invoke-NodeTool $Tools.Icacls $Command | Out-Null
}

# The web home's node-advertise.json, the file `ragon web` reads on every platform: the node shares
# its web UI unless -NoWeb, and signs browsers in through the primary -WebPrimary names, at
# -WebPrimaryUrl (ragon-rs/web/src/accounts_forward.rs).
function Get-NodeWebAdvert($Web) {
    $Advert = [ordered]@{ advertise = $true; web = (-not $Web.Off) }
    if ($Web.Primary) {
        $Advert.primary = $Web.Primary
        $Advert.primary_url = $Web.PrimaryUrl
    }
    return (New-Object PSObject -Property $Advert | ConvertTo-Json -Compress)
}

# Why the web settings cannot be used, or "" when they can.
function Test-NodeWebSettings($Web) {
    if (-not $Web.Primary -and -not $Web.PrimaryUrl) { return "" }
    if ($Web.Primary -notmatch '^[A-Za-z0-9-]+$') { return "-WebPrimary takes the primary's node id (letters, digits and hyphens)." }
    if ($Web.PrimaryUrl -notmatch '^https://[A-Za-z0-9.-]+(:[0-9]{1,5})?/?$') { return "-WebPrimaryUrl takes the primary's address as https://<name>:8000." }
    return ""
}

# Writes the advert into the closed web home and copies the installing user's pin of the primary's CA
# (`ragon login` against the primary made it) beside it: the service trusts that CA and no other.
function Set-NodeWeb($Paths, $Web) {
    $Config = Join-Path $Paths.State "web\.config\dreamference"
    New-Item -ItemType Directory -Force -Path $Config | Out-Null
    [IO.File]::WriteAllText((Join-Path $Config "node-advertise.json"), (Get-NodeWebAdvert $Web))
    if ($Web.Primary -and $Web.Pin -and (Test-Path -LiteralPath $Web.Pin)) {
        $Pins = Join-Path $Paths.State "web\.ragon\nodes\$($Web.Primary)"
        New-Item -ItemType Directory -Force -Path $Pins | Out-Null
        Copy-Item -Force -LiteralPath $Web.Pin -Destination (Join-Path $Pins "ca.pem")
        return $true
    }
    return $false
}

# A zip's entries must all land under the folder it is unpacked into.
function Test-ZipEntriesSafe([string]$Zip, [string]$Destination) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $Base = [IO.Path]::GetFullPath($Destination).TrimEnd('\') + '\'
    $Archive = [IO.Compression.ZipFile]::OpenRead($Zip)
    try {
        foreach ($Entry in $Archive.Entries) {
            $Target = [IO.Path]::GetFullPath((Join-Path $Destination $Entry.FullName))
            if (-not $Target.StartsWith($Base, [StringComparison]::OrdinalIgnoreCase)) { return $false }
        }
    } finally { $Archive.Dispose() }
    return $true
}

# Whether the zip has the engine at its top level (Expand-NodeZip puts it at engine\ragon-serve.exe).
function Test-ZipHasEngine([string]$Zip) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $Archive = [IO.Compression.ZipFile]::OpenRead($Zip)
    try { return [bool]($Archive.Entries | Where-Object { $_.FullName -eq "ragon-serve.exe" }) } finally { $Archive.Dispose() }
}

function Expand-NodeZip([string]$Zip, [string]$Destination) {
    if (-not (Test-ZipEntriesSafe $Zip $Destination)) { throw "the engine zip has an entry outside its folder; nothing was installed." }
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    [IO.Compression.ZipFile]::ExtractToDirectory($Zip, $Destination)
}

# Runs a native tool and returns its exit code. Windows PowerShell 5.1 turns a native command's
# stderr into a terminating error under $ErrorActionPreference = Stop (and 2>&1 does not help), so
# the call runs in a child scope that continues; callers read the exit code.
function Invoke-NodeNative([string]$Tool, [string[]]$Arguments) {
    $Lines = & {
        $ErrorActionPreference = "Continue"
        & $Tool @Arguments 2>&1 | ForEach-Object { "$_" }
    }
    $script:NodeNativeOutput = @($Lines)
    return $LASTEXITCODE
}

# Runs a tool and fails with its output when it exits non-zero.
function Invoke-NodeTool([string]$Tool, [string[]]$Arguments) {
    $Code = Invoke-NodeNative $Tool $Arguments
    if ($Code -ne 0) { throw "$Tool $($Arguments -join ' ') failed ($Code): $($script:NodeNativeOutput -join ' ')" }
    return $script:NodeNativeOutput
}

# What a node install does, for the dry run (Install-RagonNode, in its order).
$NodeInstallStepTexts = @(
    "check the release signature, the fit check and the node's folders",
    "place the client's programs and the engine, closed to users, and add the node's folder to the machine PATH",
    "create the job account and the ragon-node service, apply the state folder's access table",
    "add the job account's block to sshd's configuration, start the service, wait for it to be healthy",
    "say what the node needs of this PC (its network marked Private with a firewall rule, graphics memory and page file for the Advisor), ask once, and only after a yes (or with -HostSetup) set it; new memory restarts this PC once"
)

# The ssh daemon's block for the job account (the text nw-pairing hands over): its own key file,
# no forwarding of any kind (DisableForwarding also covers kinds added later; an sshd older than
# OpenSSH 8.4 does not know it and gets the explicit list alone), no tty. There is no ForceCommand: the first pairing login runs `ragon node id`
# and `ragon node authorize`, after which the key's own command= forces serve-job. It goes above
# the first existing Match block (Match blocks apply in order), or at the end when there is none.
# Idempotent; replaced between its markers, nothing else in the file is touched.
# Check the edited file beside the live one before publishing it, so a rejected edit never reaches a
# restart.
function Get-NodeSshdBlockText([string]$User, [bool]$Disable) {
    $Lines = @($NodeSshdBegin, "Match User $User", "    AuthorizedKeysFile .ssh/authorized_keys")
    if ($Disable) { $Lines += "    DisableForwarding yes" }
    $Lines += @("    AllowTcpForwarding no", "    AllowStreamLocalForwarding no", "    GatewayPorts no", "    PermitTunnel no",
        "    X11Forwarding no", "    AllowAgentForwarding no", "    PermitTTY no", $NodeSshdEnd)
    return ($Lines -join "`r`n") + "`r`n"
}

# A rollback publishes the prior bytes, even if the daemon could not reload the edit. -Remove takes
# the installer's block out: without sshd.exe, or where the live file fails sshd -t already, there is
# nothing to hold the result to, and undo and uninstall go on.
function Set-NodeSshdConfig([string]$Config, [byte[]]$Bytes, [string]$Sshd, [switch]$Restore, [switch]$Remove) {
    $CanCheck = $Sshd -and (Test-Path -LiteralPath $Sshd -PathType Leaf)
    if (-not $Restore -and -not $Remove -and -not $CanCheck) { return "sshd.exe was not found to check it" }
    $Candidate = "$Config.$([Guid]::NewGuid().ToString('N')).tmp"
    $File = if ($env:OS -eq "Windows_NT") {
        # Create with the live file's DACL from the first open.
        $LiveAcl = Get-Acl -LiteralPath $Config
        $CandidateAcl = [Security.AccessControl.FileSecurity]::new()
        $CandidateAcl.SetSecurityDescriptorBinaryForm($LiveAcl.GetSecurityDescriptorBinaryForm(), [Security.AccessControl.AccessControlSections]::Access)
        $Rights = [Security.AccessControl.FileSystemRights]::Write
        if ($PSVersionTable.PSEdition -eq "Desktop") {
            [IO.FileStream]::new($Candidate, [IO.FileMode]::CreateNew, $Rights, [IO.FileShare]::None, 4096, [IO.FileOptions]::None, $CandidateAcl)
        } else {
            [IO.FileSystemAclExtensions]::Create([IO.FileInfo]::new($Candidate), [IO.FileMode]::CreateNew, $Rights, [IO.FileShare]::None, 4096, [IO.FileOptions]::None, $CandidateAcl)
        }
    } else {
        [IO.File]::Open($Candidate, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    }
    try {
        try {
            $File.Write($Bytes, 0, $Bytes.Length)
            $File.Flush($true)
        } finally { $File.Dispose() }
        if (-not $Restore -and $CanCheck) {
            $Code = Invoke-NodeNative $Sshd @("-t", "-f", $Candidate)
            if ($Code -ne 0) {
                $Why = "sshd -t rejected it ($Code): $($script:NodeNativeOutput -join ' ')"
                if (-not $Remove -or (Invoke-NodeNative $Sshd @("-t", "-f", $Config)) -eq 0) { return $Why }
            }
        }
        [IO.File]::Replace($Candidate, $Config, [NullString]::Value)
    } finally { [IO.File]::Delete($Candidate) }
}

function Set-NodeSshdBlock([string]$Config, [string]$User, [string]$Sshd) {
    if (-not (Test-Path $Config)) { return $false }
    $Clean = Remove-NodeSshdText ([IO.File]::ReadAllText($Config))
    foreach ($Disable in @($true, $false)) {
        $Block = Get-NodeSshdBlockText $User $Disable
        # Above the first Match block, that is after every global directive (a Match block runs to
        # the next Match or to the end of the file), or at the end when there is none.
        $Text = $Clean
        $First = [regex]::Match($Text, "(?im)^\s*Match\s")
        if ($First.Success) {
            $Text = $Text.Substring(0, $First.Index) + $Block + $Text.Substring($First.Index)
        } else {
            if (-not $Text.EndsWith("`n")) { $Text += "`r`n" }
            $Text += $Block
        }
        $Why = Set-NodeSshdConfig $Config ([Text.Encoding]::UTF8.GetBytes($Text)) $Sshd
        if (-not ($Why -and $Disable -and $Why -match "(?i)disableforwarding")) { break }
    }
    if ($Why) {
        throw "the ssh daemon's configuration $Config was not changed: $Why."
    }
    return $true
}

function Remove-NodeSshdText([string]$Text) {
    return [regex]::Replace($Text, "(?s)" + [regex]::Escape($NodeSshdBegin) + ".*?" + [regex]::Escape($NodeSshdEnd) + "\r?\n?", "")
}

function Remove-NodeSshdBlock([string]$Config, [string]$Sshd) {
    if (-not (Test-Path $Config)) { return }
    $Text = [IO.File]::ReadAllText($Config)
    if ($Text.Contains($NodeSshdBegin)) {
        $Why = Set-NodeSshdConfig $Config ([Text.Encoding]::UTF8.GetBytes((Remove-NodeSshdText $Text))) $Sshd -Remove
        if ($Why) { throw "the ssh daemon's configuration $Config was not changed: $Why." }
    }
}

# The text without the block $Installed, where it still reads as the installer wrote it (line ends do
# not count). A block an administrator changed since is theirs and stays, also when the change is text
# behind a marker: a marker is a whole line. $AddedNewline: the installer also ended the file's last
# line, which goes with the block when nothing follows it.
function Remove-NodeSshdInstalledText([string]$Text, [string]$Installed, [bool]$AddedNewline) {
    $Plain = $Installed.Replace("`r`n", "`n").TrimEnd("`n")
    $Pattern = "(?ms)^" + [regex]::Escape($NodeSshdBegin) + "\r?\n.*?^" + [regex]::Escape($NodeSshdEnd) + "(?:\r?\n|\z)"
    $Found = @([regex]::Matches($Text, $Pattern))
    [Array]::Reverse($Found)
    foreach ($Block in $Found) {
        if ($Plain -cne $Block.Value.Replace("`r`n", "`n").TrimEnd("`n")) { continue }
        $Last = ($Block.Index + $Block.Length) -eq $Text.Length
        $Text = $Text.Remove($Block.Index, $Block.Length)
        if ($Last -and $AddedNewline) { $Text = [regex]::Replace($Text, "\r?\n\z", "") }
    }
    return $Text
}

# The switch for pairing by request, as this release's own ragon.exe reads it: this script has no reader
# of config.toml of its own. Any answer but a clear yes counts as off; nothing ($null) when it gave none,
# as a ragon.exe from before `ragon node features`.
function Test-NodeSshConsentEnabled([string]$Ragon) {
    try {
        if ((Invoke-NodeNative $Ragon @("node", "features")) -ne 0) { return $null }
        if ("$script:NodeNativeOutput".Contains('"node_pairing_v2": true')) { return $true }
        if ("$script:NodeNativeOutput".Contains('"node_pairing_v2": false')) { return $false }
    } catch { }
    return $null
}

# The consent record is separate from the update record, in the administrator-owned install
# directory. It records only the dimensions of SSH state that this installer may change.
function New-NodeSshConsentRecord([string]$Path, $State, [bool]$Replace = $false) {
    $Temp = "$Path.$([Guid]::NewGuid().ToString('N')).tmp"
    try {
        [IO.File]::WriteAllText($Temp, ($State | ConvertTo-Json -Compress))
        # Move on the same volume publishes a complete receipt and fails if one already exists.
        if ($Replace) { [IO.File]::Replace($Temp, $Path, [NullString]::Value) }
        else { [IO.File]::Move($Temp, $Path) }
    } finally {
        if (Test-Path -LiteralPath $Temp) { Remove-Item -LiteralPath $Temp }
    }
}

function Remove-NodeSshConsent([string]$Record, $Control, [string]$Sshd) {
    if (-not (Test-Path -LiteralPath $Record)) { return }
    & $Control.RequireConsole
    $Prior = Get-Content -LiteralPath $Record -Raw | ConvertFrom-Json
    if ($Prior.CreatedUserSid) { & $Control.DisableAccount $NodeJobAccount $Prior.CreatedUserSid }
    $Current = & $Control.Read
    if ($Current -and $Prior.Started -and $Current.Status -ne "Stopped") { & $Control.Stop }
    if ($Current -and $Prior.Startup -in @("Manual", "Disabled") -and $Current.Startup -eq "Automatic") {
        & $Control.Startup $Prior.Startup
    }
    $Kept = ""
    if ($Prior.AddedBlock -and (Test-Path -LiteralPath $Prior.Config)) {
        $Before = [IO.File]::ReadAllBytes($Prior.Config)
        $Text = [IO.File]::ReadAllText($Prior.Config)
        # Only the one block the receipt names is removed. A receipt that names none or both is from
        # an install cut short: whose text is in the file is then unclear, so it stays.
        $Installed = @($Prior.Blocks | Where-Object { $_ })
        $Left = if ($Installed.Count -eq 1) { Remove-NodeSshdInstalledText $Text $Installed[0] ([bool]$Prior.AddedNewline) } else { $Text }
        if ($Left.Contains($NodeSshdBegin) -or $Left.Contains($NodeSshdEnd)) {
            $Kept = if ($Installed.Count -eq 1) { "was changed after the installer wrote it" } else { "may have been changed: the install was cut short before it was recorded" }
        }
        if ($Left -cne $Text) {
            $Why = Set-NodeSshdConfig $Prior.Config ([Text.Encoding]::UTF8.GetBytes($Left)) $Sshd -Remove
            if ($Why) { throw "the ssh daemon's configuration $($Prior.Config) was not changed: $Why." }
        }
        if ($Left -cne $Text -and $Current -and -not $Prior.Started -and $Current.Status -eq "Running") {
            try { & $Control.Restart }
            catch {
                # Keep the marked block and receipt so a failed reload can be retried.
                Set-NodeSshdConfig $Prior.Config $Before -Restore
                throw
            }
        }
    }
    Remove-Item -LiteralPath $Record
    if ($Kept) {
        & $Control.Tell "The Ragon block in $($Prior.Config) $Kept, so it was left as it is. If you do not need it, delete the lines from '$NodeSshdBegin' to '$NodeSshdEnd' and restart sshd."
    }
}

function Get-NodeSshConsent([bool]$Enabled, [string]$Config, [string]$Sshd, $Control, [string]$Ragon) {
    if (-not $Enabled -or -not $Config -or -not (& $Control.CanAsk)) { return }
    $Prior = & $Control.Read
    if (-not $Prior -or -not (Test-Path -LiteralPath $Config -PathType Leaf) -or -not $Sshd -or -not (Test-Path -LiteralPath $Sshd -PathType Leaf)) {
        & $Control.Tell "SSH setup needs an installed, initialized Windows OpenSSH Server (sshd). You can configure OpenSSH separately before pairing."
        return
    }
    if ($Prior.Status -notin @("Stopped", "Running")) {
        & $Control.Tell "OpenSSH Server (sshd) is changing state. Retry from a local console after it settles."
        return
    }
    & $Control.Tell "This configures Windows OpenSSH Server (sshd) for the Ragon job account and starts or reloads it. If a Ragon job account is created, it will be enabled for SSH. SSH logins may reach this PC wherever the existing SSH configuration and firewall allow them (normally TCP port 22). A reload can disconnect SSH sessions."
    if ($Prior.Startup -in @("Manual", "Disabled")) {
        & $Control.Tell "The service startup type will change from $($Prior.Startup) to Automatic, so SSH starts when Windows starts."
    }
    & $Control.Tell "To undo from an elevated local console, run install.ps1 -Role node -UndoSsh."
    try { $Answer = & $Control.Ask "Allow this SSH change? Type yes to allow [default: no]" }
    catch { return }
    if ($Answer -ne "yes") { return }
    # Read again: the person may have turned it off while the question stood there.
    if (-not (& $Control.Enabled $Ragon)) { return }
    return $Prior
}

function Invoke-NodeSshConsent($Prior, [string]$Config, [string]$Sshd, [string]$Record,
                               $Control, [bool]$CreatedUser) {
    $Current = & $Control.Read
    if (-not $Current -or $Current.Status -ne $Prior.Status -or $Current.Startup -ne $Prior.Startup) {
        throw "OpenSSH Server (sshd) changed while waiting for consent. Run the installer again."
    }
    $Text = [IO.File]::ReadAllText($Config)
    $AddedBlock = -not $Text.Contains($NodeSshdBegin)
    $CreatedUserSid = if ($CreatedUser) { & $Control.AccountSid $NodeJobAccount } else { "" }
    if ($CreatedUser -and -not $CreatedUserSid) { throw "The new Ragon job account could not be identified." }
    $State = @{
        Config = $Config
        Started = ($Prior.Status -eq "Stopped")
        Startup = $Prior.Startup
        AddedBlock = $AddedBlock
        # What undo may remove: the block that gets installed (both forms until that is known), and the
        # line end the file did not have.
        Blocks = @((Get-NodeSshdBlockText $NodeJobAccount $true), (Get-NodeSshdBlockText $NodeJobAccount $false))
        AddedNewline = (-not $Text.EndsWith("`n") -and $Text -notmatch "(?im)^\s*Match\s")
        CreatedUserSid = $CreatedUserSid
    }
    New-NodeSshConsentRecord $Record $State
    if ($AddedBlock -and -not (Set-NodeSshdBlock $Config $NodeJobAccount $Sshd)) {
        throw "OpenSSH Server (sshd) configuration disappeared during install."
    }
    if ($AddedBlock) {
        $Text = [IO.File]::ReadAllText($Config)
        $State.Blocks = @($State.Blocks | Where-Object { $Text.Contains($_) })
        New-NodeSshConsentRecord $Record $State $true
    }
    if ($State.Startup -in @("Manual", "Disabled")) { & $Control.Startup "Automatic" }
    if ($State.Started) { & $Control.Start }
    elseif ($AddedBlock) { & $Control.Restart }
    if ($CreatedUser) { & $Control.EnableAccount $NodeJobAccount }
}

# The offer of `ragon node request` (ragon-rs/src/node_request.rs) at the end of an install that had
# consent for SSH. The primary logs in as the job account, so the request is made as that account:
# in a window of its own while this run knows the password, else with the command the person can run.
function Invoke-NodePairingRequest([bool]$Enabled, [string]$Record, [string]$Ragon, [string]$Secret, $Control) {
    if (-not $Enabled -or -not (Test-Path -LiteralPath $Record) -or -not (& $Control.CanAsk)) { return }
    # An update of a PC that follows a primary asks nothing: it stays paired.
    if (& $Control.Paired) { return }
    # Read again: the person may have turned it off while the install ran.
    if (-not (& $Control.Enabled $Ragon)) { return }
    $ByHand = "To ask a primary to pair with this PC: runas /user:$NodeJobAccount `"cmd /k ragon node request --switched-on`""
    if (-not $Secret) { & $Control.Tell $ByHand; return }
    try { $Answer = & $Control.Ask "Ask an existing primary to pair with this PC now? Type yes to ask [default: no]" }
    catch { $Answer = "" }
    if ($Answer -eq "yes") {
        # And again: the request runs as the job account, which has no such setting of its own.
        if (-not (& $Control.Enabled $Ragon)) {
            & $Control.Tell "No primary was asked: node pairing was switched off in $env:USERPROFILE\.config\dreamference\config.toml."
            return
        }
        try { & $Control.RunAs $NodeJobAccount $Secret $Ragon "node request --switched-on" | Out-Null; return }
        catch { & $Control.Tell "The pairing request did not start: $($_.Exception.Message)" }
    }
    & $Control.Tell $ByHand
}

# -- first machine, or one more (specs/DREAMFERENCE_FRONTDOOR.md R2, OP25) --------------------

# The words of contracts/install-question.json, which the other installers show too (a test compares them).
function Get-NodeKindWords {
    return @{
        question = 'Is this the first Ragon machine here?'
        first = 'First machine'
        alone_note = 'It works alone for now: it can be added to a cluster, but it cannot have nodes yet.'
        join = 'Add to my cluster'
        join_note = 'it works for a primary you already have'
        choose = 'Choose 1 or 2 [1]: '
    }
}

# "first" or "join", as somebody at this console answers, or "join" as answered in a run that was
# stopped ($Joining). Nothing when the node was set up before or nobody can be asked. "Add to my
# cluster" is kept in $Joining until this PC is paired, or is the first machine after all.
function Get-NodeInstallKind($Control, [string]$Joining, [bool]$SetUp) {
    $Words = Get-NodeKindWords
    # Paired since then, by the command that a stopped install names.
    if ((Test-Path -LiteralPath $Joining) -and (& $Control.Paired)) { Remove-Item -Force -LiteralPath $Joining }
    if (Test-Path -LiteralPath $Joining) {
        & $Control.Tell "Going on with `"$($Words.join)`", as answered before (to leave it a machine that works alone: Remove-Item '$Joining')."
        return "join"
    }
    if ($SetUp -or -not (& $Control.CanAsk)) { return }
    & $Control.Tell $Words.question
    & $Control.Tell "  1. $($Words.first): $($Words.alone_note)"
    & $Control.Tell "  2. $($Words.join): $($Words.join_note)"
    while ($true) {
        try { $Answer = & $Control.Ask ($Words.choose -replace ':\s*$', '') } catch { return }
        if ($null -eq $Answer) { return }
        $Answer = "$Answer".Trim()
        if ($Answer -eq "" -or $Answer -eq "1") { return "first" }
        if ($Answer -eq "2") {
            try { Save-NodeInstallKind $Joining "join" }
            catch { & $Control.Tell "Could not save the answer in ${Joining}: a stopped install asks again." }
            return "join"
        }
    }
}

# The arguments of the cmd.exe that shows a request in a window: it waits for a key, so the result can
# be read, and ends with the program's own exit code.
function Get-NodeWindowWords([string]$Program, [string]$Words) {
    return "/v:on /c `"`"$Program`" $Words & set `"code=!errorlevel!`" & pause & exit !code!`""
}

# Runs a program in this console and returns its exit code. Not captured and not piped: the question
# it may ask needs a terminal at both ends.
function Invoke-NodeLook([string]$Program, [string]$Words) {
    return (Start-Process -FilePath $Program -ArgumentList $Words -NoNewWindow -Wait -PassThru).ExitCode
}

# Shows a request in a window of its own and returns its exit code once it has ended: a request that
# waits for the admin is not paired yet, and whoever asks right after its start would hear "no".
function Invoke-NodeWindow([string]$Program, [string]$Words, $Login) {
    $Options = @{ FilePath = "$env:SystemRoot\System32\cmd.exe"; ArgumentList = (Get-NodeWindowWords $Program $Words)
                  WorkingDirectory = (Split-Path -Parent $Program) }
    if ($Login) { $Options.Credential = $Login; $Options.LoadUserProfile = $true }
    return (Start-Process @Options -Wait -PassThru).ExitCode
}

# "Add to my cluster", at the end of the install. First the look for a primary (ragon-rs/src/
# node_request.rs), as the person here: with none on the network it offers a first machine instead,
# which needs neither SSH nor the job account. Then the request itself, which lists the primaries and
# waits for the admin, as the job account the primary logs in to. With the pairing switch off nothing is
# asked. Returns what the machine is in the end; $Joining stays until it is paired or a first machine.
# $Reader is the ragon.exe that is asked for the switch: this release's, where the node's own is older.
function Invoke-NodeJoin([string]$Record, [string]$Ragon, [string]$Secret, $Control, [string]$Joining, [string]$Reader = $Ragon) {
    $Off = {
        param($Answer)
        $Again = if (Test-Path -LiteralPath $Record) { "run this install again at this PC" }
                 else { "remove the node with install.ps1 -Role node -Uninstall (weights and data are kept) and run this install again at this PC" }
        if ($null -eq $Answer) {
            & $Control.Tell "Not paired yet: $Reader did not say whether node pairing is on. To go on, run the installer of the newest release at this PC."
        } else {
            & $Control.Tell "Not paired yet: node pairing is off in $env:USERPROFILE\.config\dreamference\config.toml, or Ragon cannot read that file. To go on, set node_pairing_v2 = true under [features] there, then $Again."
        }
    }
    $On = & $Control.Enabled $Reader
    if (-not $On) { & $Off $On; return "join" }
    $Look = $null
    if (& $Control.CanAsk) {
        try { $Look = & $Control.Look $Ragon "node request --join --switched-on" }
        catch { & $Control.Tell "The search for a primary did not start: $($_.Exception.Message)" }
    }
    if ("$Look" -eq "4") {
        Remove-Item -Force -LiteralPath $Joining -ErrorAction SilentlyContinue
        return "first"
    }
    if (-not (Test-Path -LiteralPath $Record)) {
        & $Control.Tell "Not paired yet: the primary reaches this PC over SSH (Windows OpenSSH Server), which was not set up. To go on, remove the node with install.ps1 -Role node -Uninstall (weights and data are kept), then run this install again at this PC and allow the SSH change."
        return "join"
    }
    $Line = "cmd /k ragon node request --switched-on"
    $Code = $null
    if (& $Control.CanAsk) {
        try {
            # Somebody who just said no to a first machine is not offered it again.
            $Join = if ("$Look" -in @("", "0")) { "--join " } else { "" }
            if (-not $Secret) {
                & $Control.Tell "Type the password of $NodeJobAccount to ask a primary (it was shown at the end of the install; to set a new one: net user $NodeJobAccount * in an elevated shell)."
                $Secret = & $Control.AskSecret "Password of $NodeJobAccount"
            }
            # Read again after the last question here: the job account has no such setting of its own.
            $On = & $Control.Enabled $Reader
            if (-not $On) { & $Off $On; return "join" }
            # Not runas.exe, which returns as soon as the window is open.
            if ($Secret) { $Code = & $Control.RunAs $NodeJobAccount $Secret $Ragon "node request $Join--switched-on" }
        } catch { & $Control.Tell "The pairing request did not start: $($_.Exception.Message)" }
    }
    if ("$Code" -eq "4") {
        Remove-Item -Force -LiteralPath $Joining -ErrorAction SilentlyContinue
        return "first"
    }
    if (& $Control.Paired) {
        Remove-Item -Force -LiteralPath $Joining -ErrorAction SilentlyContinue
        & $Control.Tell "This PC was added to the cluster."
        if ("$Code" -notin @("", "0")) {
            & $Control.Tell "The pairing is not complete yet: the primary sends the certificate within a day, or at once with ``ragon-admin node certificates --renew`` there."
        }
        return "join"
    }
    & $Control.Tell "Until a primary's admin has approved this PC, it is not paired. To ask again: runas /user:$NodeJobAccount `"$Line`""
    & $Control.Tell "The primary must not set node_pairing_v2 = false under [features] in its config.toml."
    return "join"
}

# Whether this PC follows a primary: whether one of these homes holds the key of the primary it was
# paired with (ragon-rs/remote-node/src/primary_pin.rs). A key that may not be looked at is there all
# the same: Windows says of a missing file that it is missing, also in a closed folder.
function Test-NodePaired([string[]]$Homes) {
    foreach ($Folder in $Homes) {
        if (-not $Folder) { continue }
        try { [IO.File]::GetAttributes((Join-Path $Folder ".config\dreamference\primary-jwt.pub.pem")) | Out-Null; return $true }
        catch [UnauthorizedAccessException] { return $true }
        catch { } # Missing, or no answer: then the join goes on, and a request made twice is refused.
    }
    return $false
}

# The answer, where the desktop app looks before it asks the same question at its first start.
function Save-NodeInstallKind([string]$Path, [string]$Kind) {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Path) | Out-Null
    [IO.File]::WriteAllText($Path, "$Kind`n")
}

# The machine PATH, edited as the registry value itself, unexpanded and of the kind it was (the .NET
# environment calls expand %SystemRoot% and the like on read and would freeze them, as for the
# user PATH below), so the job account, which has no profile, finds ragon.
function Edit-NodeMachinePath([string]$Dir, [bool]$Add) {
    $Key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey("SYSTEM\CurrentControlSet\Control\Session Manager\Environment", $true)
    try {
        $Now = [string]$Key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $Kind = if ($Key.GetValueNames() -contains "Path") { $Key.GetValueKind("Path") } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
        $Entries = @($Now -split ";" | Where-Object { $_ -and $_ -ne $Dir })
        if ($Add) { $Entries += $Dir }
        $Key.SetValue("Path", ($Entries -join ";"), $Kind)
    } finally { $Key.Close() }
    # Setting and clearing a machine variable broadcasts WM_SETTINGCHANGE. Its name is nobody else's.
    $Notice = "RAGON_PATH_CHANGED_" + [Guid]::NewGuid().ToString("N")
    [Environment]::SetEnvironmentVariable($Notice, "1", "Machine")
    [Environment]::SetEnvironmentVariable($Notice, $null, "Machine")
}

# Checks the host before anything is changed; returns the list of problems.
function Test-NodeHost([int]$Build, [string]$Arch, [bool]$Elevated) {
    $Problems = @()
    if (-not $Elevated) { $Problems += "this needs an elevated PowerShell (Run as administrator); over SSH there is no UAC, so start the shell elevated." }
    if ($Build -lt 22000) { $Problems += "Windows 11 (build 22000 or later) is required; this is build $Build." }
    if ($Arch -ne "x86_64") { $Problems += "the node's engine is built for x86_64 (gfx1151); this PC is $Arch." }
    return $Problems
}

function Test-NodeOwnerTrusted([string]$Sid, [string[]]$Also) {
    return [bool]($Sid -and ((($NodeTrustedOwners + $Also) -contains $Sid) -or $Sid -like "S-1-5-80-*"))
}

# Rights bits that write: WriteData, AppendData, WriteEA, DeleteSubdirectoriesAndFiles,
# WriteAttributes, Delete, ChangePermissions, TakeOwnership.
$NodeTrustedWriteBits = 0xD0156

# The access list of a folder as plain values, so a test can stand in for it: Protected (does not
# inherit), and per entry Sid, Account (the name when it resolves), Rights and Type.
function Get-NodeAclShape([string]$Path) {
    $Acl = Get-Acl -LiteralPath $Path
    $Rules = @()
    foreach ($Rule in $Acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        $Sid = $Rule.IdentityReference.Value
        $Account = try { $Rule.IdentityReference.Translate([Security.Principal.NTAccount]).Value } catch { $Sid }
        $Rules += , @{ Sid = $Sid; Account = $Account; Rights = [int]$Rule.FileSystemRights; Type = [string]$Rule.AccessControlType }
    }
    return @{ Protected = [bool]$Acl.AreAccessRulesProtected; Rules = $Rules }
}

# The processes that run as the job account or a sandbox account (the desktop clients share the
# sandbox accounts): while one is alive it can write in the job folder and plant a link in it.
function Get-NodeBusyProcesses {
    $Names = @($NodeJobAccount, "$NodeServiceName-jobs", "$NodeServiceName-night") + $NodeSandboxAccounts
    $Found = @()
    foreach ($Process in @(Get-Process -IncludeUserName -ErrorAction SilentlyContinue)) {
        $User = [string]$Process.UserName
        if ($User -and @($Names | Where-Object { $User -like "*\$_" }).Count) { $Found += "$($Process.ProcessName) ($User)" }
    }
    return $Found
}

# Whether a registered service is the one that runs the jobs of the node whose program is $Program:
# (-Work night: the one that works its Night Shift tasks)
# the supervisor's own command line, with that program or one of its name below the same install
# folder (never the root of a drive or share), and the virtual account. Where update rollback is set
# up, its guard ($Rescue) stands before that command line (start_guard.rs). The rule of job_service.rs
# (is_ours); ragon-rs/supervisor/tests/job-service-cases.json holds the cases of both.
function Test-NodeJobService([string]$Service, [string]$Program, [string]$Line, [string]$Account, [string]$Work = "jobs", [string]$Rescue = "") {
    if ($Account -ne "NT SERVICE\$Service-$Work") { return $false }
    $Guard = "`"$Rescue`" --start=$Service-$Work -- "
    if ($Rescue -and $Line.StartsWith($Guard, [StringComparison]::OrdinalIgnoreCase)) { $Line = $Line.Substring($Guard.Length) }
    $Command = if ($Work -eq "night") { @("night", "node") } else { @("server", "job", "runner") }
    $Fixed = @($Command) + @("--service", "$Service-$Work", "--jobs-dir") | ForEach-Object { '\s+(?:"{0}"|{0})' -f [regex]::Escape($_) }
    $Words = '^\s*(?:"([^"]+)"|([^\s"]+))' + (-join $Fixed) + '\s+(?:"[^"]*"|[^\s"]+)\s*$'
    if ($Line -notmatch $Words) { return $false }
    $Exe = "$($Matches[1])$($Matches[2])"
    if (@($Exe -split '[\\/]') -contains "..") { return $false }
    if ($Exe -eq $Program) { return $true }
    if ($Program -notmatch '^((?:\\\\[^\\]+\\[^\\]+|[^\\]+)\\.+)\\current\\bin\\([^\\]+)$') { return $false }
    return $Exe.StartsWith("$($Matches[1])\", [StringComparison]::OrdinalIgnoreCase) -and ($Exe -split '\\')[-1] -eq $Matches[2]
}

# Why a folder that exists already may not be adopted, judged on its access list, because an owner
# check alone says nothing about a handle opened before the install (it keeps WRITE_DAC, DELETE).
#  Link:  the node's own closed folder, nothing else: protected, SYSTEM and Administrators full
#         control, Users read and execute.
#  State: kept data, which the previous install closed: protected, and nobody outside SYSTEM,
#         Administrators, the service, the job account and the sandbox accounts may write, change
#         the permissions of or delete it.
function Find-NodeAclProblems([string]$Path, [string]$Mode, $Hooks) {
    $Shape = & $Hooks.Acl $Path
    $Problems = @()
    if (-not $Shape.Protected) { $Problems += "$Path inherits its access list from its parent" }
    foreach ($Rule in @($Shape.Rules)) {
        $Who = if ($Rule.Account) { $Rule.Account } else { $Rule.Sid }
        if ($Mode -eq "Link") {
            $Max = switch ($Rule.Sid) { "S-1-5-18" { 0x1F01FF } "S-1-5-32-544" { 0x1F01FF } "S-1-5-32-545" { 0x1200A9 } default { 0 } }
            if ($Rule.Type -ne "Allow" -or (($Rule.Rights -band (-bnot $Max)) -ne 0)) { $Problems += "$Path gives $Who more than the node's own folder does" }
        } else {
            $Inside = ($Rule.Sid -in @("S-1-5-18", "S-1-5-32-544")) -or ($Rule.Sid -like "S-1-5-80-*") -or
                (@(@($NodeJobAccount) + $NodeSandboxAccounts | Where-Object { "$($Rule.Account)" -like "*\$_" }).Count -gt 0)
            if (-not $Inside -and $Rule.Type -eq "Allow" -and (($Rule.Rights -band $NodeTrustedWriteBits) -ne 0)) { $Problems += "$Path lets $Who write, change permissions or delete" }
        }
    }
    return $Problems
}

# What under $Path (itself included) is a link (junction or symbolic link) or is owned by someone
# not trusted: such a folder may have been made by a user to keep a say over the node's files (an
# owner can always rewrite the ACL, and a handle opened before the install keeps its rights).
# Links are not followed. $Skip (the node's own junction, replaced by New-NodeLink) is passed over.
function Find-NodeUntrusted([string]$Path, $Hooks, [string[]]$Also, [string]$Skip = "") {
    $Found = @()
    $Stack = New-Object System.Collections.Stack
    $Stack.Push((Get-Item -Force -LiteralPath $Path))
    while ($Stack.Count -gt 0) {
        $Item = $Stack.Pop()
        if ($Skip -and $Item.FullName.TrimEnd('\') -eq $Skip.TrimEnd('\')) { continue }
        if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { $Found += "$($Item.FullName) is a link"; continue }
        $Sid = & $Hooks.OwnerSid $Item.FullName
        if (-not (Test-NodeOwnerTrusted $Sid $Also)) { $Found += "$($Item.FullName) is owned by $Sid" }
        if ($Item -is [IO.DirectoryInfo]) { foreach ($Child in $Item.EnumerateFileSystemInfos()) { $Stack.Push($Child) } }
    }
    return $Found
}

# Checks, before anything is changed, that the node is not installed yet and that every folder it
# would adopt (C:\Ragon, %ProgramData%\Ragon, whatever is in them) is a plain folder owned by an
# administrator or the system. Returns the list of problems.
function Test-NodePreflight($Paths, $Hooks, [string[]]$Also) {
    $Problems = @()
    if (Test-Path $Paths.Current) { $Problems += "a node is already installed in $($Paths.Root); run install.ps1 -Role node -Uninstall first (weights and data are kept), or update it with the client's ragon update." }
    if ($Paths.LinkBin -and (Test-Path $Paths.LinkBin) -and -not ((Get-Item -Force -LiteralPath $Paths.LinkBin).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        $Problems += "$($Paths.LinkBin) is a folder, not the node's junction; remove it first."
    }
    $Found = @()
    $Acl = @()
    foreach ($Dir in @($Paths.LinkRoot, $Paths.State)) {
        if ($Dir -and (Test-Path -LiteralPath $Dir)) { $Found += @(Find-NodeUntrusted $Dir $Hooks $Also $Paths.LinkBin) }
    }
    if ($Paths.LinkRoot -and (Test-Path -LiteralPath $Paths.LinkRoot)) { $Acl += @(Find-NodeAclProblems $Paths.LinkRoot "Link" $Hooks) }
    if (Test-Path -LiteralPath $Paths.State) { $Acl += @(Find-NodeAclProblems $Paths.State "State" $Hooks) }
    if ($Found.Count -gt 0) {
        $Shown = @($Found | Select-Object -First 5) -join "; "
        $More = if ($Found.Count -gt 5) { " (and $($Found.Count - 5) more)" } else { "" }
        # Never advise a takeover: taking over a folder another account made leaves that account's open handles working.
        $Problems += "these exist already and are not plain folders and files of an administrator: $Shown$More. Remove them or move them away (do not take them over: whoever made them may still hold a handle to them), then run this again."
    }
    if ($Acl.Count -gt 0) {
        $Problems += "these exist already and are not closed to users the way the node makes them: $(@($Acl | Select-Object -First 5) -join '; '). Remove them or move them away (do not take them over), then run this again."
    }
    if (Test-Path -LiteralPath $Paths.State) {
        $Busy = @(& $Hooks.Busy)
        if ($Busy.Count -gt 0) { $Problems += "kept data in $($Paths.State) is in use by the job or sandbox accounts ($(@($Busy | Select-Object -First 5) -join ', ')): close the desktop clients' agent sessions and any ssh session of the job account, then run this again." }
    }
    return $Problems
}

# Makes $Path when it is missing with $Full (full control) and $Read (read and execute) as its
# only access entries, in the same call, so it never exists with the inherited entries of the
# drive's root (where every user may make folders). Then checks what is there now, owner and links,
# as the preflight did: a folder someone made between the preflight and this call is theirs (its
# owner can always rewrite its ACL, and a handle opened before a takeover keeps its rights), so it
# is refused. Returns the list of problems.
function New-NodeClosedDir([string]$Path, [string[]]$Full, [string[]]$Read, $Hooks, [string[]]$Also, [string]$Skip = "", [string]$Mode = "Link") {
    $Security = New-Object Security.AccessControl.DirectorySecurity
    $Security.SetAccessRuleProtection($true, $false)
    $Inherit = [Security.AccessControl.InheritanceFlags]"ContainerInherit, ObjectInherit"
    $Rights = New-Object Collections.ArrayList
    foreach ($Name in @($Full)) { if ($Name) { [void]$Rights.Add(@($Name, "FullControl")) } }
    foreach ($Name in @($Read)) { if ($Name) { [void]$Rights.Add(@($Name, "ReadAndExecute")) } }
    foreach ($Pair in $Rights) {
        $Sid = New-Object Security.Principal.SecurityIdentifier ([string]$Pair[0])
        $Security.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($Sid, $Pair[1], $Inherit, "None", "Allow")))
    }
    # .NET Framework (Windows PowerShell 5.1) has the overload on Directory, .NET (PowerShell 7) on
    # FileSystemAclExtensions; both pass the descriptor to CreateDirectory itself.
    if ([IO.Directory].GetMethod("CreateDirectory", [type[]]@([string], [Security.AccessControl.DirectorySecurity]))) {
        [IO.Directory]::CreateDirectory($Path, $Security) | Out-Null
    } else {
        [IO.FileSystemAclExtensions]::CreateDirectory($Security, $Path) | Out-Null
    }
    return @(@(Find-NodeUntrusted $Path $Hooks $Also $Skip) + @(Find-NodeAclProblems $Path $Mode $Hooks))
}

# icacls /T follows junctions (/L does not stop it), so a link someone with write access left in
# a tree would steer /setowner and /reset into whatever it points at. Links are removed (never
# followed) before any /T command runs on a tree.
function Remove-NodeLinks([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $Stack = New-Object System.Collections.Stack
    $Stack.Push((Get-Item -Force -LiteralPath $Path))
    while ($Stack.Count -gt 0) {
        $Item = $Stack.Pop()
        if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            if ($Item -is [IO.DirectoryInfo]) { [IO.Directory]::Delete($Item.FullName) } else { [IO.File]::Delete($Item.FullName) }
        } elseif ($Item -is [IO.DirectoryInfo]) { foreach ($Child in $Item.EnumerateFileSystemInfos()) { $Stack.Push($Child) } }
    }
}

# Takes a folder tree over: Administrators own everything in it, every ACL is reset to inherit,
# and the top gets $Grants alone (no inherited entries), so nothing a user set before stays.
function Set-NodeTree($Path, $Tools, [string[]]$Grants) {
    Remove-NodeLinks $Path
    Invoke-NodeTool $Tools.Icacls @($Path, "/setowner", "*S-1-5-32-544", "/T", "/Q") | Out-Null
    Invoke-NodeTool $Tools.Icacls @($Path, "/reset", "/T", "/Q") | Out-Null
    $Cmd = @($Path, "/inheritance:r")
    foreach ($Grant in $Grants) { $Cmd += "/grant:r"; $Cmd += $Grant }
    Invoke-NodeTool $Tools.Icacls $Cmd | Out-Null
}

# Shuts one folder to everyone but SYSTEM and Administrators, this folder only (no /T): its own
# entries are dropped (/reset), it stops inheriting, and the two are granted. Used on kept data at
# uninstall so no account but an administrator can write in it any more.
function Close-NodeDir([string]$Path, $Tools) {
    Invoke-NodeTool $Tools.Icacls @($Path, "/reset", "/Q") | Out-Null
    Invoke-NodeTool $Tools.Icacls @($Path, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)(F)", "/grant:r", "*S-1-5-32-544:(OI)(CI)(F)", "/Q") | Out-Null
}

# A space-free path to the node's ragon.exe for the job account (the forced command cannot name a
# path with a space, and the primary calls plain `ragon`): C:\Ragon\bin, a junction into
# %ProgramFiles%\Ragon\current\bin. Its parent is closed to users (read and execute only), so
# nobody can swap the junction; the path stays the same when an update renames the trees.
function New-NodeLink($Paths, $Tools) {
    if (-not $Paths.LinkRoot) { return }
    if (Test-Path $Paths.LinkBin) { [IO.Directory]::Delete($Paths.LinkBin) }
    Set-NodeTree $Paths.LinkRoot $Tools @("*S-1-5-18:(OI)(CI)(F)", "*S-1-5-32-544:(OI)(CI)(F)", "*S-1-5-32-545:(OI)(CI)(RX)")
    New-Item -ItemType Junction -Path $Paths.LinkBin -Target $Paths.Bin | Out-Null
}

# Removes the junction only (never what it points to), and its parent when nothing else is in it.
function Remove-NodeLink($Paths) {
    if (-not $Paths.LinkRoot -or -not (Test-Path $Paths.LinkRoot)) { return }
    if (Test-Path $Paths.LinkBin) { [IO.Directory]::Delete($Paths.LinkBin) }
    if (-not (Get-ChildItem -Force $Paths.LinkRoot)) { Remove-Item -Force $Paths.LinkRoot }
}

# Deletes a folder tree without following the links in it: a junction or symbolic link is
# removed itself, never what it points to. Windows PowerShell 5.1's Remove-Item -Recurse can
# follow a junction into the folder it names, and .NET Framework's Directory.Delete(path, true)
# stops at a junction ("The parameter is incorrect"), so the walk is done here.
function Remove-NodeTree([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $Item = Get-Item -Force -LiteralPath $Path
    if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        if ($Item -is [IO.DirectoryInfo]) { [IO.Directory]::Delete($Item.FullName) } else { [IO.File]::Delete($Item.FullName) }
        return
    }
    if ($Item -is [IO.DirectoryInfo]) {
        foreach ($Child in @($Item.EnumerateFileSystemInfos())) { Remove-NodeTree $Child.FullName }
        [IO.Directory]::Delete($Item.FullName)
    } else {
        # Only a read-only file needs its attributes changed before the delete. That change needs a
        # right on the file itself, which a private file of the node's service (its key: the access
        # list names that account alone) gives to no administrator, while the folder lets one delete it.
        if ($Item.IsReadOnly) { $Item.Attributes = [IO.FileAttributes]::Normal }
        [IO.File]::Delete($Item.FullName)
    }
}

# The active node-id marks the machine as a node. Reuse the id retained by an uninstall.
function Get-NodeId($Paths) {
    if (Test-Path $Paths.NodeId) {
        $Id = (Get-Content -Path $Paths.NodeId -TotalCount 1).Trim()
        if ($Id) { return $Id }
    }
    $Id = if (Test-Path -LiteralPath $Paths.RetainedNodeId) {
        (Get-Content -LiteralPath $Paths.RetainedNodeId -TotalCount 1).Trim()
    }
    if (-not $Id) { $Id = [Guid]::NewGuid().ToString() }
    [IO.File]::WriteAllText($Paths.NodeId, $Id + "`n")
    return $Id
}

# The placed ragon's server usage: --advertise (the node that advertises on the LAN also gets its
# firewall rules from `server install`: Ragon-Node-<service>-TCP for the engine's port and
# Ragon-Node-<service>-Web for the web UI's port 3100, Ragon-Node-<service>-mDNS for UDP 5353, and
# Ragon-Node-<service>-Front and -Link for the ports ragon.exe holds once the node is paired,
# program-scoped, Private and Domain only) and --jobs-dir (the service runs node jobs from that
# queue; `ragon update` lists it before it moves the node on) are passed only when it names them.
function Get-NodeServerUsage($Tools) {
    Invoke-NodeNative $Tools.Ragon @("server", "--help") | Out-Null
    return ($script:NodeNativeOutput -join " ")
}

# What the node needs of this PC (ragon-rs/supervisor/src/host_setup.rs decides, asks once, writes the
# old values down and changes them). Only the placed ragon.exe, which no user can change, is started. Its
# output goes to the console: it asks there. The exit code: 0 all right or restarting, 1 failed, 3 nobody
# said yes, 4 something is missing, $null for a ragon.exe that does not know it.
function Invoke-NodeSetup($Tools, [bool]$Yes, [bool]$CanAsk) {
    if ((Get-NodeServerUsage $Tools) -notlike "*server setup*") { return $null }
    $Words = "server setup"
    if ($Yes) { $Words += " --yes" } elseif (-not $CanAsk) { $Words += " --plan" }
    return Invoke-NodeLook $Tools.Ragon $Words
}

# The installing user's node choice (~\.config\dreamference\node-advertise.json), which `ragon web --lan`
# reads: a DGX Spark gets it from `ragon-admin node enable`, a Windows node here. An existing file is
# the user's and is never rewritten. No byte-order mark: the readers are JSON parsers.
function Get-NodeChoiceText { return '{"advertise": true, "web": true}' + "`n" }
function New-NodeChoice([string]$Path) {
    if (-not $Path -or (Test-Path -LiteralPath $Path)) { return $false }
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Path) | Out-Null
    [IO.File]::WriteAllText($Path, (Get-NodeChoiceText))
    return $true
}

# Removes the file New-NodeChoice wrote, unless the user has changed it since.
function Remove-NodeChoice([string]$Path) {
    if ($Path -and (Test-Path -LiteralPath $Path) -and ([IO.File]::ReadAllText($Path) -ceq (Get-NodeChoiceText))) {
        Remove-Item -Force -LiteralPath $Path
    }
}

function Save-NodeRecord($Paths, [string]$Tag, [string[]]$Created, [int]$Port, [string]$Sshd = "", [string]$Jobs = "", [string]$Choice = "", [bool]$SshConsent = $false) {
    $Lines = @("tag=$Tag", "service=$NodeServiceName", "created=$($Created -join ',')", "port=$Port", "state=$($Paths.NodeState)")
    if ($Paths.LinkBin) { $Lines += "link=$($Paths.LinkBin)" }
    if ($Sshd) { $Lines += "sshd=$Sshd" }
    if ($Jobs) { $Lines += "jobs=$Jobs" }
    if ($Choice) { $Lines += "choice=$Choice" }
    if ($SshConsent) { $Lines += "ssh-consent=yes" }
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Paths.Record) | Out-Null
    [IO.File]::WriteAllLines($Paths.Record, [string[]]$Lines)
}

# The release's sidecar archive (bar W13), copied where users cannot write and checked again there,
# then unpacked by the ragon.exe just placed (`ragon sidecars`, ragon-rs/node-package): programs and
# descriptors into current\bin, notices into current\notices, models into the model store. The
# archive checks every file against its own manifest. The models it replaces stay in the store's
# .rollback until the node is healthy (Install-RagonNode keeps or puts them back); a failed apply
# puts them back at once.
function Invoke-NodeSidecars($Paths, $Tools, $Expect) {
    $Zip = Join-Path $Paths.Root "sidecars.zip"
    Copy-Item -Force -LiteralPath $Expect.SidecarZip -Destination $Zip
    try {
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Zip).Hash.ToLower() -ne $Expect.Sidecars) {
            throw "the sidecar archive changed after it was checked; nothing was installed."
        }
        # Kept data can still have the journal of an install that never became healthy: the models of
        # before it go back first, as the store takes one change at a time.
        if (Test-Path -LiteralPath (Join-Path $Paths.Models ".rollback\journal.json")) {
            Invoke-NodeTool $Tools.Ragon @("sidecars", "rollback-models", "--models", $Paths.Models) | Out-Null
        }
        Invoke-NodeTool $Tools.Ragon @("sidecars", "stage", "--archive", $Zip, "--tree", $Paths.Current, "--models", $Paths.Models) | Out-Null
        try {
            Invoke-NodeTool $Tools.Ragon @("sidecars", "apply-models", "--models", $Paths.Models) | Out-Null
        } catch {
            Invoke-NodeNative $Tools.Ragon @("sidecars", "rollback-models", "--models", $Paths.Models) | Out-Null
            throw
        }
    } finally { Remove-Item -Force -LiteralPath $Zip -ErrorAction SilentlyContinue }
}

# Night Shift's scheduled task (\Ragon-Night-Shift, ragon-rs/src/night_timer.rs). ragon.exe registers
# it for the service's account and marks the queue with night\scheduled-task, and from then on the
# service starts night work only on the task's tick. A registration that fails is not fatal: without
# the mark the service keeps its own timer. Removing goes by the mark, which an uninstall that keeps
# the data would otherwise leave behind, with a task that runs a deleted program every minute.
function Get-NodeNightMarker($Paths) { return (Join-Path $Paths.State "night\scheduled-task") }

function Set-NodeNightTimer($Paths, $Tools) {
    if ((Invoke-NodeNative $Tools.Ragon @("night", "node", "--install-timer", "--jobs-dir", $Paths.Jobs)) -eq 0) { return }
    Write-Host "WARNING: the Night Shift task could not be registered; the service keeps its own timer. $($script:NodeNativeOutput -join ' ')"
    $Marker = Get-NodeNightMarker $Paths
    if (Test-Path -LiteralPath $Marker) { Remove-NodeTree $Marker }
}

function Remove-NodeNightTimer($Paths, $Tools, $Hooks) {
    $Marker = Get-NodeNightMarker $Paths
    if (-not (Test-Path -LiteralPath $Marker)) { return }
    if ((Test-Path (Join-Path $Paths.Bin "ragon.exe")) -and
        ((Invoke-NodeNative $Tools.Ragon @("night", "node", "--remove-timer", "--jobs-dir", $Paths.Jobs)) -eq 0)) { return }
    try {
        & $Hooks.RemoveNightTask
        Remove-NodeTree $Marker
    } catch {
        Write-Host "WARNING: the scheduled task \Ragon-Night-Shift was not removed; delete it in Task Scheduler. $($_.Exception.Message)"
    }
}

# Installs the node. $Tools: Ragon (the placed ragon.exe), Sc, Icacls, Sshd (paths of executables).
# $Hooks: UserExists, NewUser, RemoveUser, AddPath, RemovePath, RestartSshd, OwnerSid, RevokeCounters, JobService,
# RemoveNightTask, RemoveFirewall (scriptblocks).
# Called only after every download has been checked. $ClientBinaries are the unpacked executables
# to place next to ragon.exe; $Expect holds the SHA-256 each was checked with (Binaries, by file
# name) and the engine zip's (Engine): both are checked again once copied where users cannot write.
# $TrustedAlso: owner SIDs Test-NodePreflight accepts besides the system's (the installing user).
# The engine's arguments when -EngineArgs names none: the default model from the folders
# `ragon-admin node sync-model <node> qwen3.8-27b-nvfp4-dflash2` puts in the models folder, one
# per repository, named after it (ragon-rs/vectors/model-sync-folders.json; the receiver is
# ragon-rs/supervisor/src/model_inbox.rs). Until the copy arrives the engine does not start.
$DefaultModelFolders = @{
    Model = "Qwen3.8-27B-NVFP4"; Served = "RadixArk/Qwen3.8-27B-NVFP4"
    Draft = "qwen3.8-27b-dflash2-nvfp4-scalesearch"; SparseHead = "qwen3.8-27b-sparse-head"
}
function Get-DefaultEngineArgs([string]$Models, [int]$Port) {
    $F = $DefaultModelFolders
    return @("--model", (Join-Path $Models $F.Model), "--served-model-name", $F.Served,
        "--host", "0.0.0.0", "--port", "$Port", "--max-context", "131072",
        "--draft", (Join-Path $Models $F.Draft), "--draft-block", "12", "--sessions", "2",
        "--sparse-head-dir", (Join-Path $Models $F.SparseHead))
}

function Install-RagonNode($Paths, [string]$Tag, [string[]]$ClientBinaries, [string]$EngineZip, $Tools, $Hooks,
                           [string[]]$ServerArgs, [string[]]$EngineArgs, [string]$SshdConfig, [int]$Port, [int]$WaitSeconds,
                           $Expect, [string[]]$TrustedAlso = @(), $Web = @{}, [bool]$PairingV2 = $false) {
    $Problems = @(Test-NodePreflight $Paths $Hooks $TrustedAlso)
    if ($Problems.Count -gt 0) { throw (($Problems -join " ") + " Nothing was changed.") }
    # The link folder and the state folder are made now, before anything is downloaded, copied or
    # unpacked, closed to users from the moment they exist, and checked again (B3/N1: on a fresh
    # machine they did not exist at the preflight, and any user may make C:\Ragon until then).
    # A clean-up after a failure removes the state folder only when this install made it.
    if ($Paths.SshConsent -and (Test-Path -LiteralPath $Paths.SshConsent)) {
        throw "Undo the previous SSH consent from an elevated local console with -Role node -UndoSsh before reinstalling."
    }
    # The node's own ragon.exe is not placed yet, so the client's is asked.
    $Client = $ClientBinaries | Where-Object { (Split-Path -Leaf $_) -eq "ragon.exe" } | Select-Object -First 1
    $SshPrior = Get-NodeSshConsent $PairingV2 $SshdConfig $Tools.Sshd $Hooks.SshControl $Client
    $NewState = -not (Test-Path $Paths.State)
    $NewLink = [bool]$Paths.LinkRoot -and -not (Test-Path $Paths.LinkRoot)
    $Taken = @()
    if ($Paths.LinkRoot) { $Taken += @(New-NodeClosedDir $Paths.LinkRoot @("S-1-5-18", "S-1-5-32-544") @("S-1-5-32-545") $Hooks $TrustedAlso $Paths.LinkBin) }
    $Taken += @(New-NodeClosedDir $Paths.State @("S-1-5-18", "S-1-5-32-544") @() $Hooks $TrustedAlso "" "State")
    if ($Taken.Count -gt 0) {
        # Only an empty folder is removed, and a link itself, never what it points to.
        foreach ($Made in @(@($Paths.LinkRoot) | Where-Object { $NewLink }) + @(@($Paths.State) | Where-Object { $NewState })) {
            try { [IO.Directory]::Delete($Made) } catch { }
        }
        throw ("these appeared after the check and are not plain folders of an administrator: " + (@($Taken | Select-Object -First 5) -join "; ") + ". Nothing was installed; find out who made them before you try again.")
    }
    # Kept node folders: an install that did not make the state folder (kept weights, an earlier
    # node's data) must still undo a node-id or web home that THIS run wrote before a failure.
    $NewNodeId = -not (Test-Path -LiteralPath $Paths.NodeId)
    $WebHome = Join-Path $Paths.State "web"
    $WebAdvertPath = Join-Path $WebHome ".config\dreamference\node-advertise.json"
    $NewWebHome = -not (Test-Path -LiteralPath $WebHome)
    $WebConfig = Split-Path -Parent $WebAdvertPath
    $NewWebConfigDirs = @($WebConfig, (Split-Path -Parent $WebConfig)) |
        Where-Object { -not (Test-Path -LiteralPath $_) }
    $PriorWebAdvert = if (Test-Path -LiteralPath $WebAdvertPath) { [IO.File]::ReadAllBytes($WebAdvertPath) } else { $null }
    $WebWriteAttempted = $false
    $Created = @()
    # Models the sidecar archive replaced, kept until the node is healthy.
    $ModelsPending = $false
    $CreatedJobUser = $false
    $SshdRecorded = ""
    $JobsDir = ""
    $ChoiceRecorded = ""
    $Save = { Save-NodeRecord $Paths $Tag $Created $Port $SshdRecorded $JobsDir $ChoiceRecorded $PairingV2 }
    try {
        New-Item -ItemType Directory -Force -Path $Paths.Bin | Out-Null
        # Taken over before anything is written in it; closed to users until the table opens it.
        Set-NodeTree $Paths.State $Tools @("*S-1-5-18:(OI)(CI)(F)", "*S-1-5-32-544:(OI)(CI)(F)")
        # The link folder too, before the long steps: owner, reset and the junction.
        if ($Paths.LinkRoot) {
            New-NodeLink $Paths $Tools
            & $Hooks.AddPath $Paths.LinkBin
            $Created += "path:$($Paths.LinkBin)"
        }
        New-Item -ItemType Directory -Force -Path $Paths.NodeState | Out-Null
        & $Save
        foreach ($Dir in @($Paths.Models, $Paths.Advert, $Paths.Jobs)) { New-Item -ItemType Directory -Force -Path $Dir | Out-Null }
        foreach ($File in $ClientBinaries) {
            $Name = Split-Path -Leaf $File
            $Placed = Join-Path $Paths.Bin $Name
            Copy-Item -Force -LiteralPath $File -Destination $Placed
            if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Placed).Hash.ToLower() -ne $Expect.Binaries[$Name]) {
                throw "$Name changed after it was checked; nothing was installed."
            }
        }
        # The zip is copied where users cannot write and checked again there, then unpacked from it.
        $Zip = Join-Path $Paths.Root "engine.zip"
        Copy-Item -Force -LiteralPath $EngineZip -Destination $Zip
        try {
            if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Zip).Hash.ToLower() -ne $Expect.Engine) {
                throw "the engine zip changed after it was checked; nothing was installed."
            }
            Expand-NodeZip $Zip $Paths.Engine
        } finally { Remove-Item -Force -LiteralPath $Zip -ErrorAction SilentlyContinue }
        if ($Expect.PluginMirror) {
            $NodeMirrorStage = Join-Path $Paths.Root ".plugins-mirror.tar.zst.new"
            $NodeMirrorDest = Join-Path $Paths.Root "plugins-mirror.tar.zst"
            Copy-Item -Force -LiteralPath $Expect.PluginMirror -Destination $NodeMirrorStage
            Move-Item -Force -LiteralPath $NodeMirrorStage -Destination $NodeMirrorDest
        }
        if ($Expect.SidecarZip) {
            Invoke-NodeSidecars $Paths $Tools $Expect
            $ModelsPending = $true
        }
        $HasJobUser = & $Hooks.UserExists $NodeJobAccount
        if (-not $HasJobUser -and (-not $PairingV2 -or $SshPrior)) {
            & $Hooks.NewUser $NodeJobAccount $PairingV2
            $Created += "user:$NodeJobAccount"
            $CreatedJobUser = $true
            $HasJobUser = $true
            & $Save
        }
        $Engine = Join-Path $Paths.Engine "ragon-serve.exe"
        if (-not (Test-Path $Engine)) { throw "the engine zip has no ragon-serve.exe." }
        $Usage = Get-NodeServerUsage $Tools
        # `server install --advertise` makes the firewall rules of an advertising node (UDP 5353,
        # the web UI's port and the engine's port, Private and Domain only: a network marked Public stays closed).
        $Advertise = @()
        if ($Usage -match "--advertise") { $Advertise = @("--advertise", (Get-NodeId $Paths)) }
        # The job runner starts only with --jobs-dir; the record keeps it for `ragon update`.
        $Jobs = @()
        if ($Usage -match "--jobs-dir") { $JobsDir = $Paths.Jobs; $Jobs = @("--jobs-dir", $JobsDir) }
        # --host is where the supervisor probes the engine (a connection to 0.0.0.0 fails on Windows);
        # the address the engine listens on is its own argument, in $EngineArgs (--host 0.0.0.0).
        $Install = @("server", "install", "--name", $NodeServiceName, "--state-dir", $Paths.NodeState, "--host", "127.0.0.1",
            "--port", "$Port") + $Advertise + $Jobs + $ServerArgs + @("--", $Engine) + $EngineArgs
        Invoke-NodeTool $Tools.Ragon $Install | Out-Null
        $Created += "service:$NodeServiceName"
        & $Save
        # An advertised node shares its web UI with the network unless the user says otherwise.
        if ($Advertise.Count -gt 0 -and (New-NodeChoice $Paths.Choice)) {
            $ChoiceRecorded = $Paths.Choice
            & $Save
        }
        # The service's virtual account exists once the service does, so the table is applied now.
        $Sandbox = @($NodeSandboxAccounts | Where-Object { & $Hooks.UserExists $_ })
        $Job = if ($HasJobUser) { $NodeJobAccount } else { "" }
        foreach ($Command in (Get-NodeAclCommands $Paths $Sandbox $NodeServiceAccount $Job)) {
            # The id file is made by `ragon node id` later and inherits the root's entries; the
            # table's rows for it are applied only when it already exists.
            if (-not (Test-Path $Command[0])) { continue }
            Invoke-NodeTool $Tools.Icacls $Command | Out-Null
        }
        # Only the node's own service gets the tasks' folders. Another program's service of that name
        # has the same account, and an older version makes none.
        $Night = & $Hooks.JobService "$NodeServiceName-night"
        $NightIsOurs = $Night -and (Test-NodeJobService $NodeServiceName (Join-Path $Paths.Bin "ragon.exe") $Night.Line $Night.Account "night" $Paths.Rescue)
        $NightAccount = if ($NightIsOurs) { "$NodeServiceAccount-night" } else { $NodeServiceAccount }
        foreach ($Command in (Get-NodeNightCommands $Paths $NightAccount)) {
            New-Item -ItemType Directory -Force -Path $Command[0] | Out-Null
            Invoke-NodeTool $Tools.Icacls $Command | Out-Null
        }
        # After the queue's folders are closed and before the service starts.
        if ($JobsDir) { Set-NodeNightTimer $Paths $Tools }
        Close-NodeWebHome $Paths $Tools $NodeServiceAccount
        $WebWriteAttempted = $true
        Set-NodeWeb $Paths $Web | Out-Null
        if (-not $PairingV2 -and $SshdConfig -and (Set-NodeSshdBlock $SshdConfig $NodeJobAccount $Tools.Sshd)) {
            $SshdRecorded = $SshdConfig
            & $Save
            & $Hooks.RestartSshd
        }
        Invoke-NodeNative $Tools.Sc @("start", $NodeServiceName) | Out-Null
        $Started = Get-Date
        $Deadline = (Get-Date).AddSeconds($WaitSeconds)
        $Healthy = $false
        while ((Get-Date) -lt $Deadline) {
            $Code = Invoke-NodeNative $Tools.Ragon @("server", "status", "--name", $NodeServiceName, "--state-dir", $Paths.NodeState, "--port", "$Port")
            if ($Code -eq 0) { $Healthy = $true; break }
            Start-Sleep -Seconds 1
        }
        # Healthy also means every sidecar the archive described answers (on-demand ones one at a
        # time); only then are the models it replaced dropped. Not healthy: they stay in .rollback.
        if ($Healthy -and $ModelsPending) {
            $Since = [int][Math]::Ceiling(((Get-Date) - $Started).TotalSeconds) + 1
            $Healthy = (Invoke-NodeNative $Tools.Ragon @("sidecars", "health", "--state-dir", $Paths.NodeState, "--ragon", $Tools.Ragon, "--bin", $Paths.Bin, "--since-s", "$Since")) -eq 0
        }
        # Finish SSH setup while the replaced models are still available for rollback.
        # Read again: the person may have turned it off since the yes. Then it is as after a no.
        if ($SshPrior -and -not (& $Hooks.SshControl.Enabled $Client)) {
            & $Hooks.SshControl.Tell "SSH was not set up: node pairing was switched off while the install ran."
            $SshPrior = $null
            # A job account of this run stays disabled, so its password is of no use.
            $script:NodeJobPassword = ""
        }
        if ($SshPrior) {
            Invoke-NodeSshConsent $SshPrior $SshdConfig $Tools.Sshd $Paths.SshConsent $Hooks.SshControl $CreatedJobUser
        }
        if ($Healthy -and $ModelsPending) {
            Invoke-NodeTool $Tools.Ragon @("sidecars", "commit-models", "--models", $Paths.Models) | Out-Null
            $ModelsPending = $false
        }
        if ($ModelsPending) {
            # A fresh install can need engine weights before its first healthy start. Keep the
            # added models after setup succeeds if there are no old models to protect.
            $SidecarModelJournal = $null
            try {
                $SidecarModelJournal = Get-Content -Raw -LiteralPath (Join-Path $Paths.Models ".rollback/journal.json") -ErrorAction Stop |
                    ConvertFrom-Json -ErrorAction Stop
            } catch {
                # An unreadable journal must stay pending.
            }
            if ($SidecarModelJournal.replaced -is [array] -and $SidecarModelJournal.replaced.Count -eq 0 -and $SidecarModelJournal.added -is [array]) {
                Invoke-NodeTool $Tools.Ragon @("sidecars", "commit-models", "--models", $Paths.Models) | Out-Null
            }
        }
        return $Healthy
    } catch {
        $Message = $_.Exception.Message
        # The models the archive replaced go back before the clean-up, so a reinstall over kept data
        # that fails leaves the models it found.
        if ($ModelsPending) {
            if ((Invoke-NodeNative $Tools.Ragon @("sidecars", "rollback-models", "--models", $Paths.Models)) -ne 0) {
                $Message += " (and the replaced models could not all be put back: $($script:NodeNativeOutput -join ' '))"
            }
        }
        if (-not $NewState) {
            if ($NewNodeId -and (Test-Path -LiteralPath $Paths.NodeId)) { Remove-Item -Force -LiteralPath $Paths.NodeId -ErrorAction SilentlyContinue }
            try {
                if ($NewWebHome -and (Test-Path -LiteralPath $WebHome)) { Remove-NodeTree $WebHome }
                elseif ($WebWriteAttempted) {
                    if ($null -ne $PriorWebAdvert) { [IO.File]::WriteAllBytes($WebAdvertPath, $PriorWebAdvert) }
                    elseif (Test-Path -LiteralPath $WebAdvertPath) {
                        [IO.File]::Delete($WebAdvertPath)
                    }
                    foreach ($Dir in $NewWebConfigDirs) {
                        if ((Test-Path -LiteralPath $Dir -PathType Container) -and
                            -not (Get-ChildItem -Force -LiteralPath $Dir -ErrorAction Stop)) { [IO.Directory]::Delete($Dir) }
                    }
                }
            } catch { $Message += " (and the web state could not be restored: $($_.Exception.Message))" }
        }
        try { Uninstall-RagonNode $Paths $Tools $Hooks $SshdConfig $NewState | Out-Null } catch { $Message += " (and the clean-up failed: $($_.Exception.Message))" }
        throw $Message
    }
}

# Removes what Install-RagonNode made: the service (and its firewall rules, through the supervisor),
# the distribution, the sshd block, the job account if this installer made it. Weights and the
# forge's data stay unless $RemoveData.
# Where update rollback is set up (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md), the program folder is closed
# to every writer and the service runs from a kept version: that is taken back before anything is removed.
# A record without ragon-rescue is no set-up of ours: any account may write one there.
function Remove-NodeRollback($Paths, $Tools) {
    if (-not ((Test-Path -LiteralPath $Paths.Rescue) -and (Test-Path -LiteralPath $Paths.UpdateRecord))) { return }
    # A program that runs cannot be deleted.
    Invoke-NodeNative $Tools.Sc @("stop", $NodeServiceName) | Out-Null
    for ($Try = 1; $Try -le 8; $Try++) {
        if ((Invoke-NodeNative $Paths.Rescue @("--undo", "--yes")) -eq 0) { return }
        $Said = $script:NodeNativeOutput -join " "
        if (-not (Test-Path -LiteralPath $Paths.UpdateRecord)) { return }
        Start-Sleep -Seconds 2
    }
    Invoke-NodeNative $Tools.Sc @("start", $NodeServiceName) | Out-Null
    throw "update rollback is set up on this machine and could not be taken back ($Said). Nothing was removed."
}

# Removes the primary's watchdog (ragon-rs/watchdog) that watches this node's services: its service, the
# program in its own closed folder and, with $RemoveData, its key and records. Its own `uninstall` stops the
# service first; sc.exe is the fallback when the program is gone or that fails. A service of the name that
# runs another program stays. Returns whether something was removed; what stays is said, with the way to
# remove it, and the node's uninstall goes on.
function Remove-NodeWatchdog($Paths, $Tools, $Hooks, [bool]$RemoveData) {
    $Name = "ragon-primary-watchdog"
    $Folder = Split-Path -Parent $Paths.Watchdog
    # The service of the name is ours only when it runs this very program. A path that only begins with ours is another one.
    $Ran = {
        $Service = & $Hooks.JobService $Name
        if (-not $Service) { "" }
        elseif ($Service.Line -match '^\s*(?:"([^"]+)"|([^\s"]+))(?:\s|$)') { "$($Matches[1])$($Matches[2])" }
        else { "an unreadable command ($($Service.Line))" }
    }
    $IsOurs = { (& $Ran) -eq $Paths.Watchdog }
    $Other = & $Ran
    if ($Other -and $Other -ne $Paths.Watchdog) {
        # Neither the watchdog's own uninstall nor sc.exe may touch it. Only the watchdog's own files go.
        Write-Host "The service $Name stays: it runs $Other, which is not the watchdog's program."
        $Own = @("", ".old", ".new" | ForEach-Object { if ($_) { [IO.Path]::ChangeExtension($Paths.Watchdog, $_) } else { $Paths.Watchdog } })
        $Left = @($Own) + @(if ($RemoveData) { $Paths.WatchdogState }) | Where-Object { Test-Path -LiteralPath $_ }
        foreach ($Path in $Left) {
            try { Remove-NodeTree $Path } catch { Write-Host "WARNING: $Path stays: $($_.Exception.Message)" }
        }
        if ((Test-Path -LiteralPath $Folder) -and -not (Get-ChildItem -Force -LiteralPath $Folder)) { Remove-NodeTree $Folder }
        return ([bool]$Left -and -not ($Left | Where-Object { Test-Path -LiteralPath $_ }))
    }
    $Found = (& $IsOurs) -or (Test-Path -LiteralPath $Folder)
    $Why = ""
    if (Test-Path -LiteralPath $Paths.Watchdog) {
        $Words = @("uninstall") + @(if ($RemoveData) { "--purge" })
        if ((Invoke-NodeNative $Paths.Watchdog $Words) -ne 0) { $Why = $script:NodeNativeOutput -join " " }
    }
    if (& $IsOurs) {
        Invoke-NodeNative $Tools.Sc @("stop", $Name) | Out-Null
        Start-Sleep -Seconds 2
        if ((Invoke-NodeNative $Tools.Sc @("delete", $Name)) -ne 0) { $Why = $script:NodeNativeOutput -join " " }
    }
    $Stays = @()
    if (& $IsOurs) { $Stays += "the service $Name" }
    else {
        # Nothing runs from the folder now. The program that ran its own uninstall is still in it, as .old.
        $Left = @($Folder) + @(if ($RemoveData) { $Paths.WatchdogState })
        foreach ($Dir in $Left) {
            for ($Try = 1; (Test-Path -LiteralPath $Dir) -and $Try -le 4; $Try++) {
                try { Remove-NodeTree $Dir } catch { $Why = $_.Exception.Message; Start-Sleep -Seconds 1 }
            }
        }
    }
    foreach ($Dir in @($Folder) + @(if ($RemoveData) { $Paths.WatchdogState })) { if (Test-Path -LiteralPath $Dir) { $Stays += $Dir } }
    if ($Stays.Count -gt 0) {
        Write-Host "WARNING: the primary's watchdog was not removed whole: $($Stays -join ' and ') stays. $Why To remove it as administrator: sc.exe stop $Name, sc.exe delete $Name, then delete $Folder."
        return $false
    }
    if (-not $RemoveData -and (Test-Path -LiteralPath $Paths.WatchdogState)) {
        Write-Host "The key and the records of the primary's watchdog stay in $($Paths.WatchdogState); -RemoveData removes them too."
    }
    return $Found
}

# The real place of a path: its links and junctions followed, with / between its parts. An error when a part of
# it cannot be read or the links do not end: the path itself is no answer, it may lead anywhere. -MayBeMissing,
# for a path that need not exist: a part that is not there leads nowhere else.
function Get-NodeRealPath([string]$Path, [switch]$MayBeMissing) {
    $Text = $Path
    $Unknown = "the real place of $Path cannot be read"
    for ($Hop = 0; $Hop -lt 16; $Hop++) {
        $Text = $Text -replace '^\\\\\?\\', ''
        # A volume name in the input or in a mount target must resolve to the same drive namespace.
        if ($Text -match '^Volume\{') {
            if ($Text -notmatch '^(Volume\{[0-9a-f-]+\})(?:[\\/](.*))?$') { throw $Unknown }
            $Device = '\\?\' + $Matches[1] + '\'
            $Suffix = $Matches[2]
            try { $Volumes = @(Get-CimInstance Win32_Volume -ErrorAction Stop | Where-Object { $_.DeviceID -eq $Device }) }
            catch { throw "$($Unknown): $($_.Exception.Message)" }
            if ($Volumes.Count -ne 1 -or -not $Volumes[0].DriveLetter) { throw "$($Unknown): the volume has no unique drive letter" }
            $Text = $Volumes[0].DriveLetter + [IO.Path]::DirectorySeparatorChar + $Suffix
        }
        $At = $Text
        $Rest = ""
        $Next = $null
        while ($At) {
            $Item = $null
            try { $Item = Get-Item -Force -LiteralPath $At -ErrorAction Stop } catch {
                $Missing = $_.Exception -is [Management.Automation.ItemNotFoundException] -or $_.Exception -is [Management.Automation.DriveNotFoundException]
                if (-not ($Missing -and $MayBeMissing)) { throw "${Unknown}: $($_.Exception.Message)" }
            }
            $Parent = Split-Path -Parent $At
            if ($Item -and ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                $Targets = @($Item.Target)
                if ($Targets.Count -ne 1 -or [string]::IsNullOrWhiteSpace($Targets[0])) { throw "$($Unknown): the reparse target is unreadable" }
                $Next = $Targets[0] -replace '^\\\\\?\\', ''
                if ($Next -notmatch '^Volume\{' -and -not [IO.Path]::IsPathRooted($Next)) { $Next = Join-Path $Parent $Next }
                if ($Rest) { $Next = $Next.TrimEnd([char[]]"\/") + $Rest }
                break
            }
            # Above a drive or a share there is nothing to look at.
            if (-not $Parent -or $At -eq [IO.Path]::GetPathRoot($At)) { break }
            $Rest = [IO.Path]::DirectorySeparatorChar + (Split-Path -Leaf $At) + $Rest
            $At = $Parent
        }
        if (-not $Next) { return $Text.Replace("\", "/").TrimEnd("/") }
        $Text = $Next
    }
    throw "${Unknown}: its links do not end"
}

function Test-NodeUnder([string]$Real, [string]$Root) { return $Real.StartsWith("$Root/", [StringComparison]::OrdinalIgnoreCase) }

# What a web server wrote about itself: Value, the Text and the time (Written) it was read from, or Error when
# it cannot be read; $null when there is none.
function Get-NodeWebRecord([string]$File) {
    if (-not (Test-Path -LiteralPath $File)) { return $null }
    $Record = @{ File = $File; Text = $null; Written = [long]0; Value = $null; Error = $null }
    try {
        $Record.Written = (Get-Item -Force -LiteralPath $File -ErrorAction Stop).LastWriteTimeUtc.ToFileTimeUtc()
        $Record.Text = [IO.File]::ReadAllText($File)
        $Value = $Record.Text | ConvertFrom-Json
        $Number = { param($Of) $Of -is [int] -or $Of -is [long] }
        if (-not (& $Number $Value.pid) -or ($null -ne $Value.port -and -not (& $Number $Value.port)) -or
            ($null -ne $Value.started -and -not ($Value.started -is [string] -and $Value.started -match '^\d+$'))) { throw "it does not say which process it is" }
        $Record.Value = @{ Id = [int]$Value.pid; Port = $(if ($null -ne $Value.port) { [int]$Value.port } else { 3100 }); Started = $Value.started }
    } catch { $Record.Error = "$($_.Exception.Message)" }
    return $Record
}

# Whether a process with the number in the record is the one that wrote it: $true, $false (it has only the
# number) or $null (nobody can say). A version that wrote no time (up to v0.9.11.1): it had the number when
# the record was written, and it listens on the port.
function Test-NodeWebRecord($Record, [string]$Started, $Hooks) {
    if (-not $Started) { return $null }
    if ($Record.Value.Started) { return $Record.Value.Started -eq $Started }
    try { $Listens = [bool](& $Hooks.Listens $Record.Value.Id $Record.Value.Port) } catch { return $null }
    $Before = [long]$Started -le $Record.Written
    if ($Before -and $Listens) { return $true }
    if (-not $Before -and -not $Listens) { return $false }
    return $null
}

# Removes the record that was looked at, not one that a server has written since. An error when such a one was
# moved aside and cannot be put back: it is kept, and named.
function Remove-NodeWebRecord($Record) {
    $Same = { param($File) $Now = Get-NodeWebRecord $File; $Now -and $Now.Text -ceq $Record.Text -and $Now.Written -eq $Record.Written }
    if (-not (& $Same $Record.File)) { return }
    # Taken away first: what is looked at then is what is removed.
    $Taken = "$($Record.File).$([Guid]::NewGuid().ToString('N'))"
    try { [IO.File]::Move($Record.File, $Taken) } catch { return }
    if (& $Same $Taken) { Remove-Item -LiteralPath $Taken -Force -ErrorAction SilentlyContinue; return }
    # Move never replaces a file that is there.
    try { [IO.File]::Move($Taken, $Record.File) } catch {
        if (Test-Path -LiteralPath $Record.File -PathType Leaf) {
            throw "two other web servers of this account wrote $($Record.File) meanwhile. The later one's is there; the earlier one's is kept as $Taken. Look with ``ragon web status``, and delete $Taken when only one runs."
        }
        throw "another web server of this account wrote $($Record.File) meanwhile, and that file could not be put back ($($_.Exception.Message)). It is kept as ${Taken}: rename it to server.json, or ``ragon web stop`` does not find that server."
    }
}

# Which processes are this account's web page, run from the node's folder ($null when it does not run). The
# rule is that of `ragon web stop` and `ragon update` (ragon-rs/web/src/page_process.rs): a number says
# nothing by itself, so a process is held first and everything is read from it; it is the server that this
# account's server.json names (Test-NodeWebRecord), run by this account, and its real program is the node's
# ragon.exe. What it started belongs to it when each step down has the same account and a program of the same
# folder; $Ended are the page's processes that were ended before, still held, for what they started last.
# Anything else that runs from the folder is refused, before anything is changed, and so is a process that
# nobody can look at, unless its name is no program of the folder. One whose path leads nobody knows where is
# refused under any name (a link can give a program another one). Left out: the node's services with what
# they started, this script with what started it, and what the job and sandbox accounts (by their SIDs) run
# (the uninstall asks for those to be closed once no new one can come).
function Get-NodeWebPage($Paths, $Hooks, $Ended = @()) {
    $Root = Get-NodeRealPath $Paths.Root -MayBeMissing
    $All = @(& $Hooks.Processes)
    $ById = @{}
    foreach ($One in $All) { $ById[[int]$One.Id] = $One }
    # A start that Windows does not say is no proof of an order.
    $After = { param($Child, $Up) $Child.Start -and $Up.Start -and [long]$Child.Start -ge [long]$Up.Start }
    $Kept = @{}
    foreach ($One in $All) { if ($One.Service) { $Kept[[int]$One.Id] = $true } }
    do {
        $More = @($All | Where-Object { $Kept[[int]$_.Parent] -and -not $Kept[[int]$_.Id] -and (& $After $_ $ById[[int]$_.Parent]) })
        foreach ($One in $More) { $Kept[[int]$One.Id] = $true }
    } while ($More.Count)
    $Next = $ById[[int]$PID]
    $Kept[[int]$PID] = $true
    while ($Next) {
        $Up = $ById[[int]$Next.Parent]
        if (-not $Up -or $Kept[[int]$Up.Id] -or -not (& $After $Next $Up)) { break }
        $Kept[[int]$Up.Id] = $true
        $Next = $Up
    }
    $Accounts = @(@($NodeJobAccount) + $NodeSandboxAccounts | ForEach-Object { & $Hooks.Sid $_ } | Where-Object { $_ })
    $Me = & $Hooks.Me
    $Record = Get-NodeWebRecord (Join-Path (& $Hooks.WebState) "server.json")
    $By = { param($Held) if (-not $Held.Owner) { ", its account cannot be read" } elseif ($Held.Owner -ne $Me) { ", run by $(if ($Held.User) { $Held.User } else { $Held.Owner })" } }
    $Programs = $null
    $Here = @{}
    $Other = @()
    foreach ($One in $All) {
        if ($Kept[[int]$One.Id]) { continue }
        # A place that cannot be read excludes nothing: the process is held and looked at again.
        $Real = if ($One.Path) { try { Get-NodeRealPath $One.Path } catch { "" } }
        if ($Real -and -not (Test-NodeUnder $Real $Root)) { continue }
        try { $Held = & $Hooks.Hold ([int]$One.Id) } catch {
            if (-not $One.Path) {
                $Recorded = $Record -and $Record.Value -and $Record.Value.Id -eq $One.Id -and (Test-NodeWebRecord $Record $One.Start $Hooks) -ne $false
                if ($null -eq $Programs) { $Programs = @("ragon.exe") + @(if (Test-Path -LiteralPath $Paths.Root) { Get-ChildItem -LiteralPath $Paths.Root -Recurse -Force -File -ErrorAction Stop | ForEach-Object Name }) }
                if (-not $Recorded -and $Programs -notcontains $One.Name) { continue }
            }
            $Other += "process $($One.Id) ($(if ($One.Path) { $One.Path } else { $One.Name }): $($_.Exception.Message))"
            continue
        }
        if (-not $Held -or ($Held.Owner -and $Accounts -contains $Held.Owner)) { continue }
        try { $Held.Real = Get-NodeRealPath $Held.Path } catch {
            $Other += "process $($Held.Id) ($($Held.Path)$(& $By $Held); it may be one of the folder: $($_.Exception.Message))"
            continue
        }
        # Its number is another program's by now.
        if (-not (Test-NodeUnder $Held.Real $Root)) { continue }
        $Here[[int]$One.Id] = $Held
    }
    $Server = $null
    if ($Record -and $Record.Value) {
        $Found = $Here[$Record.Value.Id]
        if ($Found -and $Found.Owner -and $Found.Owner -eq $Me -and (Split-Path -Leaf $Found.Real) -eq "ragon.exe" -and
            (Test-NodeWebRecord $Record $Found.Started $Hooks) -eq $true) { $Server = $Found }
    }
    $Members = @($Ended) + @(if ($Server) { $Server })
    for ($At = 0; $At -lt $Members.Count; $At++) {
        $Up = $Members[$At]
        $Folder = Split-Path -Parent $Up.Real
        foreach ($Held in @($Here.Values)) {
            if ($Held.Parent -ne $Up.Id -or @($Members | Where-Object { $_.Id -eq $Held.Id }).Count) { continue }
            if ($Held.Owner -eq $Me -and [long]$Held.Started -ge [long]$Up.Started -and (Split-Path -Parent $Held.Real) -eq $Folder) { $Members += $Held }
        }
    }
    foreach ($Held in @($Here.Values | Sort-Object { $_.Id })) {
        if (@($Members | Where-Object { $_.Id -eq $Held.Id }).Count) { continue }
        $Other += "process $($Held.Id) ($($Held.Path)$(& $By $Held))"
    }
    if ($Other.Count) {
        $Unread = if ($Record -and $Record.Error) { "$($Record.File), in which the web page writes what it is, cannot be read ($($Record.Error)), and " }
        throw "${Unread}these run from the node's folder and are not known to be this account's web page: $($Other -join '; '). Whoever started them closes them first (a web page: ``ragon web stop`` as that user); then run the uninstall again."
    }
    $New = @($Members | Select-Object -Skip @($Ended).Count)
    if ($New.Count) { return @{ Members = $New; Server = $Server; Record = $Record } }
}

# Whether a task is the one `ragon web start` writes for the account $Me, for the ragon.exe of the node. An
# error when its program has a path that leads nobody knows where.
function Test-NodeWebTask($Task, [string]$Me, [string]$Root) {
    if (-not $Me -or $Task.Owner -ne $Me -or $Task.Execute -ne "conhost.exe") { return $false }
    $Shape = '^--headless (?:"(?<exe>[^"]+)"|(?<exe>[^"\s]+)) web serve(?: --lan)?(?: --port \d+)?(?: --log (?:"[^"]+"|[^"\s]+))?$'
    if ([string]$Task.Arguments -cnotmatch $Shape) { return $false }
    $Exe = Get-NodeRealPath $Matches["exe"] -MayBeMissing
    return (Test-NodeUnder $Exe $Root) -and (Split-Path -Leaf $Exe) -eq "ragon.exe"
}

# Ends this account's web page before anything of the node is removed: a program that runs cannot be
# deleted (tracker #3742). Its task goes first, or it would start the page again.
function Stop-NodeProcesses($Paths, $Hooks) {
    $Left = "Nothing was removed."
    $Stopped = ""
    $Ended = @()
    try {
        $Page = Get-NodeWebPage $Paths $Hooks
        $Task = & $Hooks.WebTask
        if ($Task -and (Test-NodeWebTask $Task (& $Hooks.Me) (Get-NodeRealPath $Paths.Root -MayBeMissing))) {
            try { & $Hooks.RemoveTask $Task } catch { throw "the task `"$($Task.Name)`", which starts the web page, could not be removed: $($_.Exception.Message)." }
            $Left = "The task `"$($Task.Name)`", which starts the web page, was removed (``ragon web start`` makes it again); nothing else was."
        }
        # Looked at again: the task may have started one just before it went.
        if (-not $Page) { $Page = Get-NodeWebPage $Paths $Hooks }
        for ($Pass = 1; $Page; $Pass++) {
            if ($Pass -gt 3) { throw "the web page starts again each time it is ended: stop what starts it, then run the uninstall again." }
            $Lost = ""
            foreach ($Held in $Page.Members) {
                try { & $Held.End }
                catch { throw "process $($Held.Id) ($($Held.Path)) of the web page could not be ended: $($_.Exception.Message). Run ``ragon web stop``, then the uninstall again." }
                $Ended += $Held
                if ($Page.Server -and $Held.Id -eq $Page.Server.Id) {
                    $Stopped = " The web page was ended (``ragon web start`` starts it again)."
                    # What it started is ended all the same.
                    try { Remove-NodeWebRecord $Page.Record } catch { $Lost = $_.Exception.Message }
                }
            }
            if ($Lost) { throw $Lost }
            $Page = Get-NodeWebPage $Paths $Hooks $Ended
        }
    } catch { throw "$($_.Exception.Message) $Left$Stopped" }
}

# The old graphics memory and page file go back last, with a restart, when the node's folder is gone: the
# two programs for it are kept beside the old values, in a folder that administrators alone write.
function Save-NodeWayBack($Paths) {
    if (-not $Paths.MemoryRecord -or -not (Test-Path -LiteralPath $Paths.MemoryRecord)) { return }
    $Settings = Split-Path -Parent $Paths.MemoryRecord
    foreach ($Program in (Join-Path $Paths.Bin "ragon.exe"), (Join-Path $Paths.Engine "ragon-graphics-memory.exe")) {
        if (Test-Path -LiteralPath $Program) { Copy-Item -Force -LiteralPath $Program -Destination $Settings }
    }
}

# The last step of an uninstall, because a yes to the old graphics memory restarts this PC. Nobody to ask:
# it only says what would go back, unless $Yes. $null: there is nothing to put back.
function Invoke-NodeWayBack($Paths, $Tools, [bool]$Yes, [bool]$CanAsk) {
    if (-not $Paths.MemoryRecord) { return $null }
    $Settings = Split-Path -Parent $Paths.MemoryRecord
    if (-not (Test-Path -LiteralPath $Paths.MemoryRecord)) {
        # The networks' record is gone with the last value put back. One that is still there names what is left.
        $Left = Join-Path $Settings "host.json"
        if (Test-Path -LiteralPath $Left) { Write-Host "Not every setting of this PC could be put back; the old values are in $Left." }
        elseif (Test-Path -LiteralPath $Settings) { Remove-Item -Recurse -Force -LiteralPath $Settings -ErrorAction SilentlyContinue }
        return $null
    }
    $Ragon = Join-Path $Settings "ragon.exe"
    if (-not (Test-Path -LiteralPath $Ragon) -or (Get-NodeServerUsage @{ Ragon = $Ragon }) -notlike "*server setup --restore*") {
        Write-Host "The graphics memory and the page file stay as Ragon set them; the values from before are in $($Paths.MemoryRecord)."
        return $null
    }
    $Words = "server setup --restore"
    if ($Yes) { $Words += " --yes" } elseif (-not $CanAsk) { $Words += " --plan" }
    $Exit = Invoke-NodeLook $Ragon $Words
    if (Test-Path -LiteralPath $Paths.MemoryRecord) {
        Write-Host "The old values stay in $($Paths.MemoryRecord). To put them back later, run as administrator: & `"$Ragon`" server setup --restore"
    }
    return $Exit
}

# $WithWatchdog: also remove the primary's watchdog. The clean-up of an install that failed leaves it: it
# did not come with that install.
function Uninstall-RagonNode($Paths, $Tools, $Hooks, [string]$SshdConfig, [bool]$RemoveData, [bool]$WithWatchdog = $false) {
    # First: when a program of the folder cannot be ended, the node stays as it is.
    Stop-NodeProcesses $Paths $Hooks
    Remove-NodeRollback $Paths $Tools
    # Before the services it watches: it would start them again.
    $NoWatchdog = $WithWatchdog -and (Remove-NodeWatchdog $Paths $Tools $Hooks $RemoveData)
    $Created = ""
    $Choice = ""
    $UsedConsent = $false
    if (Test-Path $Paths.Record) {
        $RecordLines = Get-Content -LiteralPath $Paths.Record -Encoding UTF8
        $UsedConsent = $RecordLines -contains "ssh-consent=yes"
        $ChoiceLine = $RecordLines | Where-Object { $_ -like "choice=*" } | Select-Object -First 1
        if ($ChoiceLine) { $Choice = $ChoiceLine.Substring(7) }
        $Line = $RecordLines | Where-Object { $_ -like "created=*" } | Select-Object -First 1
        if ($Line) { $Created = $Line.Substring(8) }
    }
    if ($Paths.SshConsent -and (Test-Path -LiteralPath $Paths.SshConsent)) {
        Remove-NodeSshConsent $Paths.SshConsent $Hooks.SshControl $Tools.Sshd
        $UsedConsent = $true
    }
    $Removed = @(if ($NoWatchdog) { "watchdog" })
    # The supervisor's own uninstall stops the service and removes it and its firewall rules;
    # sc.exe is the fallback when the binary is gone or that fails.
    $Ragon = Join-Path $Paths.Bin "ragon.exe"
    $Done = $false
    # This node's half of an Advisor pair (windows_service_manager.py registers it): it runs from the
    # same folder, and a program that runs cannot be deleted. Its account ends with the service.
    $Advisor = & $Hooks.JobService "RagonAdvisor"
    $AdvisorHere = $Advisor -and $Advisor.Line.IndexOf($Ragon, [StringComparison]::OrdinalIgnoreCase) -ge 0
    if ($AdvisorHere) {
        Invoke-NodeNative $Tools.Sc @("stop", "RagonAdvisor") | Out-Null
        Invoke-NodeNative $Tools.Sc @("delete", "RagonAdvisor") | Out-Null
        & $Hooks.RemoveFirewall @("Ragon-Advisor-Link")
    }
    # The public web tunnel is a separate service. Keep its configuration and key.
    $PublicWeb = & $Hooks.JobService "ragon-public-web"
    if ($PublicWeb -and $PublicWeb.Account -eq "NT SERVICE\ragon-public-web" -and
        $PublicWeb.Line -match '^\s*"([^"]+)"\s+server\s+public-service\s+--config\s+"[^"]+"\s*$') {
        $WebProgram = $Matches[1]
        if ([IO.Path]::IsPathRooted($WebProgram)) {
            $WebRoot = Get-NodeRealPath $Paths.Root -MayBeMissing
            $WebExe = Get-NodeRealPath ([IO.Path]::GetFullPath($WebProgram)) -MayBeMissing
            if ((Test-NodeUnder $WebExe $WebRoot) -and (Split-Path -Leaf $WebExe) -eq "ragon.exe") {
                $Stopped = Invoke-NodeNative $Tools.Sc @("stop", "ragon-public-web")
                if ($Stopped -ne 0 -and $Stopped -ne 1062) {
                    throw "could not stop ragon-public-web (sc.exe exit $Stopped); run the uninstall again after stopping the service."
                }
                $Deleted = Invoke-NodeNative $Tools.Sc @("delete", "ragon-public-web")
                if ($Deleted -ne 0 -and $Deleted -ne 1072) {
                    throw "could not remove ragon-public-web (sc.exe exit $Deleted); run the uninstall again."
                }
            }
        }
    }
    Remove-NodeNightTimer $Paths $Tools $Hooks
    if (Test-Path $Ragon) {
        $Done = ((Invoke-NodeNative $Tools.Ragon @("server", "uninstall", "--name", $NodeServiceName)) -eq 0)
        # What the set-up put back, and what it left (host_setup_windows.rs).
        @($script:NodeNativeOutput) | Where-Object { $_ -like "set-up: *" } | ForEach-Object { Write-Host $_ }
        # A profile that stays, and the command that removes it after a restart (service_profile.rs).
        @($script:NodeNativeOutput) | Where-Object { $_ -like "*\ServiceProfiles\* stays*" -or $_ -like "* stays: *\ServiceProfiles\*" } | ForEach-Object { Write-Host $_ }
    }
    if (-not $Done) {
        Invoke-NodeNative $Tools.Sc @("stop", $NodeServiceName) | Out-Null
        Start-Sleep -Seconds 2
        Invoke-NodeNative $Tools.Sc @("delete", $NodeServiceName) | Out-Null
        & $Hooks.RevokeCounters $NodeServiceName
    }
    # The services that run the jobs and the Night Shift tasks (ragon-rs/supervisor/src/job_service.rs),
    # after the one that starts them, and only when they are those: another program's service of the
    # name stays. Also after the supervisor's own uninstall: the ragon.exe of a rolled back node does
    # not know them.
    foreach ($Work in @("jobs", "night")) {
        $JobService = & $Hooks.JobService "$NodeServiceName-$Work"
        if ($JobService -and (Test-NodeJobService $NodeServiceName $Ragon $JobService.Line $JobService.Account $Work $Paths.Rescue)) {
            Invoke-NodeNative $Tools.Sc @("stop", "$NodeServiceName-$Work") | Out-Null
            Invoke-NodeNative $Tools.Sc @("delete", "$NodeServiceName-$Work") | Out-Null
        }
    }
    # The supervisor's firewall rules, by their names (never the client's Ragon-mDNS-* rules), also
    # after its own uninstall: the ragon.exe of a rolled back node knows only the rules of its version.
    & $Hooks.RemoveFirewall @("Ragon-Node-$NodeServiceName-mDNS", "Ragon-Node-$NodeServiceName-Web", "Ragon-Node-$NodeServiceName-TCP",
        "Ragon-Node-$NodeServiceName-Front", "Ragon-Node-$NodeServiceName-Link")
    $Removed += "service"
    Save-NodeWayBack $Paths
    Remove-NodeChoice $Choice
    if (-not $UsedConsent -and $SshdConfig -and (Test-Path $SshdConfig) -and ([IO.File]::ReadAllText($SshdConfig).Contains($NodeSshdBegin))) {
        Remove-NodeSshdBlock $SshdConfig $Tools.Sshd
        & $Hooks.RestartSshd
    }
    # With the service gone and no new job login possible, nothing of the job or sandbox accounts
    # may still run: it could plant a link in the kept data while icacls walks it.
    $Busy = @(& $Hooks.Busy)
    if ($Busy.Count -gt 0) {
        throw "these still run as the job or sandbox accounts: $(@($Busy | Select-Object -First 5) -join ', '). Close the desktop clients' agent sessions and any ssh session of the job account, then run the uninstall again (the service and the sshd block are already gone)."
    }
    if ($Paths.LinkBin) {
        & $Hooks.RemovePath $Paths.LinkBin
        Remove-NodeLink $Paths
    }
    if (Test-Path $Paths.Root) {
        # The service's files can stay locked for a moment after it stops.
        for ($Try = 1; (Test-Path $Paths.Root) -and $Try -le 8; $Try++) {
            try { Remove-NodeTree $Paths.Root } catch { Start-Sleep -Seconds 2 }
        }
        if (Test-Path $Paths.Root) { throw "could not remove $($Paths.Root); a file in it is still in use." }
        $Removed += "distribution"
    }
    # The pair's key and the engine's log, which is open until the program has ended.
    if ($AdvisorHere) { Remove-NodeTree (Join-Path $env:SystemRoot "RagonAdvisor") }
    # Kept data passes to Administrators first: files the job account wrote would otherwise be
    # owned by a deleted account's SID, which the next install refuses to adopt.
    if (-not $RemoveData -and (Test-Path $Paths.State)) {
        # No writer but an administrator first (this folder and the job folder, no /T), then the
        # links again (a first walk can be overtaken), then the owner.
        Remove-NodeLinks $Paths.State
        foreach ($Dir in @($Paths.Jobs, $Paths.State)) { if (Test-Path -LiteralPath $Dir) { Close-NodeDir $Dir $Tools } }
        Remove-NodeLinks $Paths.State
        if (Test-Path -LiteralPath $Paths.NodeId) {
            Move-Item -Force -LiteralPath $Paths.NodeId -Destination $Paths.RetainedNodeId
        }
        Invoke-NodeNative $Tools.Icacls @($Paths.State, "/setowner", "*S-1-5-32-544", "/T", "/Q") | Out-Null
    }
    if ($Created -like "*user:$NodeJobAccount*") { & $Hooks.RemoveUser $NodeJobAccount; $Removed += "user" }
    if ($RemoveData -and (Test-Path $Paths.State)) { Remove-NodeTree $Paths.State; $Removed += "data" }
    elseif (Test-Path $Paths.NodeState) { Remove-NodeTree $Paths.NodeState }
    return $Removed
}


function Replace-ClientBinary([string]$Staging, [string]$Destination) {
    # A running .exe cannot be overwritten, but it can be renamed.
    $Aside = $null
    if (Test-Path -LiteralPath $Destination) {
        $Aside = "$Destination.old"
        $Copy = 1
        while (Test-Path -LiteralPath $Aside) {
            try { Remove-Item -Force -LiteralPath $Aside -ErrorAction Stop } catch { $Copy += 1; $Aside = "$Destination.$Copy.old" }
        }
        Move-Item -Force -LiteralPath $Destination -Destination $Aside -ErrorAction Stop
    }
    try {
        Move-Item -Force -LiteralPath $Staging -Destination $Destination -ErrorAction Stop
    } catch {
        if ($Aside) {
            $PublishError = $_.Exception.Message
            try { [IO.File]::Move($Aside, $Destination) } catch {
                throw "Could not publish ${Destination}: $PublishError. Could not restore the old launcher ($($_.Exception.Message)); it is kept at $Aside."
            }
        }
        throw
    }
}


$Repo = if ($env:RAGON_RELEASE_REPO) { $env:RAGON_RELEASE_REPO } else { "dreamference/ragon" }
$PublicOrigin = "https://github.com"
$Api = if ($env:RAGON_RELEASE_API) { $env:RAGON_RELEASE_API } else { "https://api.github.com" }
$InstallDir = if ($env:RAGON_INSTALL_DIR) { $env:RAGON_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Programs\Ragon\bin" }

# -- which machine ---------------------------------------------------------------------------

# Under x64 emulation on an Arm PC, PROCESSOR_ARCHITECTURE says AMD64 and the real one is in
# PROCESSOR_ARCHITEW6432.
$Machine = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
switch ($Machine) {
    "ARM64" { $Arch = "aarch64" }
    "AMD64" { $Arch = "x86_64" }
    default { Fail "unsupported processor: $Machine" }
}
$Target = "$Arch-pc-windows-msvc"
# -- the fit check, the first step ---------------------------------------------------------------
#
# The release's fit.ps1 is the one copy of the fit rules. Only a signed manifest can authorize
# running the companion, whether this installer was downloaded or piped into PowerShell.

function Invoke-FitCheck([string]$Path, [string]$ModelsPath) {
    # Own process: the check ends with exit codes and reads the machine; its answer is JSON.
    $Shell = Join-Path $PSHOME "powershell.exe"
    if (-not (Test-Path -LiteralPath $Shell)) { $Shell = "powershell" }
    try {
        $FitArgs = if ($ModelsPath) { @("-ModelsPath", $ModelsPath) } else { @() }
        $Text = (& $Shell -NoProfile -ExecutionPolicy Bypass -File $Path -Json @FitArgs 2>$null) -join "`n"
        if ($LASTEXITCODE -ne 0) { return $null }
        $Fit = $Text | ConvertFrom-Json
        if ($Fit -is [PSCustomObject] -and $Fit.schema -eq 1 -and $Fit.facts -and $Fit.reason_key -and
            $Fit.disk_short_gb -match '^\d+$' -and $Fit.tier -in @("full", "entry", "client")) { return $Fit }
    } catch { }
    return $null
}

function Get-FitTierWord([string]$Tier) {
    switch ($Tier) { "full" { "full node" } "entry" { "entry node" } default { "client only" } }
}

# The first step line: "fit: full node (Chip, 128 GB)".
function Get-FitLine($Fit) {
    $Memory = if ($null -ne $Fit.facts.memory_gb) { ", $($Fit.facts.memory_gb) GB" } else { "" }
    $Chip = if ($Fit.facts.chip) { $Fit.facts.chip } else { "unidentified processor" }
    return "fit: $(Get-FitTierWord $Fit.tier) ($Chip$Memory)"
}

# The reason_key is part of the fit check's JSON interface.
function Get-FitReason($Fit) {
    switch ($Fit.reason_key) {
        "fc.reason.client_memory" { return "$($Fit.facts.memory_gb) GB is too little memory to hold the model with room to work." }
        "fc.reason.client_memory_unknown" { return "The memory of this machine could not be read." }
        "fc.reason.client_chip_generation" { return "Ragon has not yet been checked on this chip generation." }
        "fc.reason.client_chip" { return "Ragon's model server does not run on this chip yet." }
        default { return "The fit check classified this machine as client only." }
    }
}

# The disk warning, or "" when the disk is enough.
function Get-FitDiskWarning($Fit) {
    $Short = [int]$Fit.disk_short_gb
    if ($Short -gt 0) { return "disk: free $Short GB more before the node's model is pulled" }
    return ""
}

function Show-Fit($Fit) {
    Say "  $(Get-FitLine $Fit)"
    if ($Role -eq "node" -and $Fit.tier -eq "client") {
        Fail "this machine cannot be a Ragon node: $(Get-FitReason $Fit) Nothing was installed. Install the client here (-Role client) and use a node on your network."
    }
    $Warning = Get-FitDiskWarning $Fit
    if ($Warning) {
        Say "  WARNING: $Warning"
        if ($Role -eq "node" -and -not $NoModel) {
            Fail "free more disk space before installing a Ragon node, or pass -NoModel to provision it without weights. Nothing was installed."
        }
    }
}

function Show-FitUnavailable([string]$Reason) {
    Say "  fit: not checked ($Reason)"
    if ($Role -eq "node") {
        Fail "cannot install a Ragon node without a usable fit check ($Reason). Nothing was installed. Use a release with a signed fit.ps1, or install the client (-Role client)."
    }
}

if ($Role -ne "node" -and ($Uninstall -or $RemoveData -or $UndoSsh)) {
    Fail "-Uninstall, -RemoveData and -UndoSsh belong to -Role node."
}
if ($HostSetup -and ($Role -ne "node" -or $UndoSsh)) { Fail "-HostSetup belongs to an install or an uninstall with -Role node." }
if ($UndoSsh -and ($Uninstall -or $RemoveData -or $WhatIf)) { Fail "Use -UndoSsh on its own with -Role node." }

if ($WhatIf -and ($Role -ne "node" -or $Uninstall)) {
    Fail "-WhatIf previews a node install: use it with -Role node, without -Uninstall."
}

if ($env:RAGON_ENABLE_WSL -eq "1" -and $Role -eq "node" -and -not ($Uninstall -or $UndoSsh)) {
    Fail "Ragon does not install a node in WSL, so RAGON_ENABLE_WSL=1 cannot be used and nothing was changed. The node's parts are Windows programs: run Remove-Item Env:RAGON_ENABLE_WSL, then the same command again."
}

if ($WhatIf) {
    Say "Dry run (-WhatIf): nothing below is done, downloaded or changed."
    Say "The node, in order:"
    $Number = 0
    foreach ($Text in $NodeInstallStepTexts) { $Number++; Say "  $Number. $Text" }
    Say "Dry run done; nothing was changed."
    return
}

# .NET Framework's defaults predate TLS 1.2 on some images; GitHub requires it.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

# -- the signature ---------------------------------------------------------------------------

# Ragon's release keys, as `ragon update` compiles them in (ragon-rs/release-signing.pub) and
# install.sh carries them; every release from $SignedSince on signs SHA256SUMS with one of them.
$ReleaseKeys = @('ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAII9boVZe01adX9jSk8Hh/GAJURmqzCznictI3meZX0/i ragon-release-2026-11')
$SignedSince = "0.9.0"

# Whether a tag is $SignedSince or newer. A tag that is not a version is treated as new: a name
# nobody can read is no reason to skip the check (install.sh and `ragon update` decide the same way).
function Test-SigningRequired([string]$Name) {
    if ($Name.TrimStart("v") -notmatch "^(\d+)\.(\d+)\.(\d+)") { return $true }
    $Have = @([long]$Matches[1], [long]$Matches[2], [long]$Matches[3])
    $Since = @($SignedSince.Split(".") | ForEach-Object { [long]$_ })
    for ($I = 0; $I -lt 3; $I++) {
        if ($Have[$I] -gt $Since[$I]) { return $true }
        if ($Have[$I] -lt $Since[$I]) { return $false }
    }
    return $true
}

# Windows 11's own OpenSSH client first (an optional feature, on by default), then one on PATH.
function Find-SshKeygen {
    foreach ($Folder in @("System32", "Sysnative")) {
        $Path = Join-Path $env:SystemRoot "$Folder\OpenSSH\ssh-keygen.exe"
        if (Test-Path -LiteralPath $Path) { return $Path }
    }
    $Found = Get-Command ssh-keygen.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Found) { return $Found.Path }
    return $null
}

# The allowed-signers lines for public-key lines: `ragon-release <type> <key>`.
function Get-Signers([string[]]$Keys) {
    return @($Keys | ForEach-Object { $_.Trim() } | Where-Object { $_ -and -not $_.StartsWith("#") } |
        ForEach-Object { $Parts = $_ -split "\s+"; "ragon-release $($Parts[0]) $($Parts[1])" })
}

# ssh-keygen -Y verify, the signed file on standard input. Windows's ssh-keygen never sees the end
# of a pipe, and 5.1 re-encodes text it pipes to a program, so the input is the file itself. cmd.exe
# opens it: Start-Process wants it for itself alone, and Lock-File holds it open (tracker #4889).
# The command goes to cmd.exe in a variable: what a variable holds, a % in a path too, is not expanded.
# That ssh-keygen never returns for a file over 8192 bytes, so a longer one is refused, and a call that
# gives no answer is ended (tracker #5370).
function Test-Signature([string]$Keygen, [string]$Signers, [string]$Namespace, [string]$Signature, [string]$Message) {
    $Folder = Split-Path -Parent $Signers
    $Out = Join-Path $Folder "verify.out"
    $Err = Join-Path $Folder "verify.err"
    $Size = (Get-Item -LiteralPath $Message).Length
    if ($Size -gt 8192) {
        $script:VerifyOutput = "$(Split-Path -Leaf $Message) has $Size bytes; the ssh-keygen of Windows checks at most 8192"
        return $false
    }
    $env:RAGON_VERIFY = "`"$Keygen`" -Y verify -f `"$Signers`" -I ragon-release -n $Namespace -s `"$Signature`" < `"$Message`" > `"$Out`" 2> `"$Err`""
    try {
        $Process = Start-Process -FilePath (Join-Path ([Environment]::SystemDirectory) "cmd.exe") `
            -ArgumentList '/d /v:off /s /c "%RAGON_VERIFY%"' -NoNewWindow -PassThru
        # 5.1 knows the exit code only of a process whose handle was asked for while it ran.
        $null = $Process.Handle
    } finally { Remove-Item Env:RAGON_VERIFY }
    if (-not $Process.WaitForExit(30000)) {
        # ssh-keygen is a child of this cmd.exe and holds the files open.
        & (Join-Path ([Environment]::SystemDirectory) "taskkill.exe") /PID $Process.Id /T /F | Out-Null
        $null = $Process.WaitForExit(5000)
        $script:VerifyOutput = "ssh-keygen gave no answer in 30 seconds"
        return $false
    }
    $script:VerifyOutput = (@(Get-Content -LiteralPath $Out, $Err) -join " ").Trim()
    return ($Process.ExitCode -eq 0)
}

# Whether $Digest is signed and is the digest of $Sums: how a SHA256SUMS of any length is checked
# (specs/DREAMFERENCE_RELEASE_SIGNING.md section 3). Its namespace is its own, so no other signed file passes for it.
function Test-SumsDigest([string]$Keygen, [string]$Signers, [string]$Signature, [string]$Digest, [string]$Sums) {
    if (-not (Test-Signature $Keygen $Signers "ragon-release-digest" $Signature $Digest)) { return $false }
    $Hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $Sums).Hash.ToLower()
    if ([IO.File]::ReadAllText($Digest) -ceq "$Hash  SHA256SUMS`n") { return $true }
    $script:VerifyOutput = "SHA256SUMS does not match its signed digest"
    return $false
}

function Read-Sums([string]$Path) {
    $Table = @{}
    foreach ($Line in (Get-Content -LiteralPath $Path)) {
        $Parts = $Line.Trim() -split "\s+"
        if ($Parts.Count -ge 2) { $Table[$Parts[1].TrimStart("*")] = $Parts[0].ToLower() }
    }
    return $Table
}

# An offline release (-Source): the folder's files stand for the release's assets, by name. Its tag
# is -Version, or the version in the node's engine zip name; the signature check below still decides.
function Get-SourceRelease([string]$Folder, [string]$Wanted) {
    if (-not (Test-Path -LiteralPath $Folder -PathType Container)) { Fail "-Source $Folder is not a folder; nothing was installed." }
    $Files = @(Get-ChildItem -LiteralPath $Folder -File)
    $Tag = if ($Wanted) { "v" + $Wanted.TrimStart("v") } else {
        $Found = @($Files | ForEach-Object { if ($_.Name -match '^ragon-engine-(.+)-windows-gfx1151\.zip$') { $Matches[1] } } | Select-Object -Unique)
        if ($Found.Count -ne 1) { Fail "-Source $Folder does not say which release it holds; pass -Version. Nothing was installed." }
        "v" + $Found[0]
    }
    return [PSCustomObject]@{ tag_name = $Tag; assets = @($Files | ForEach-Object { [PSCustomObject]@{ name = $_.Name; url = $_.FullName } }) }
}

# -- download and check everything before installing anything ---------------------------------

$Work = Join-Path ([IO.Path]::GetTempPath()) ("ragon-install-" + [Guid]::NewGuid().ToString("N"))
$DownloadHeaders = @{ "Accept" = "application/octet-stream"; "User-Agent" = "ragon-install" }

# The token goes only to the API root, never to a download URL the release names: a release that was
# tampered with, or an old repository name taken over, would otherwise collect it (as in install.sh).
# Older web cmdlets can time out before headers but leave a stalled body open.
function Read-LegacyRelease([uri]$Uri, [hashtable]$Headers, [string]$Path) {
    $Request = [Net.HttpWebRequest][Net.WebRequest]::Create($Uri)
    $Request.Timeout = 30000
    $Request.ReadWriteTimeout = 60000
    $Request.Accept = $Headers["Accept"]
    $Request.UserAgent = $Headers["User-Agent"]
    $Request.AutomaticDecompression = [Net.DecompressionMethods]"GZip, Deflate"
    foreach ($Key in $Headers.Keys) {
        if ($Key -notin @("Accept", "User-Agent")) { $Request.Headers[$Key] = $Headers[$Key] }
    }
    $Response = $Request.GetResponse()
    try {
        $Stream = $Response.GetResponseStream()
        if ($Path) {
            $File = [IO.File]::Create($Path)
            try { $Stream.CopyTo($File) } finally { $File.Dispose() }
        } else {
            $Reader = [IO.StreamReader]::new($Stream)
            try { $Reader.ReadToEnd() | ConvertFrom-Json } finally { $Reader.Dispose() }
        }
    } finally { $Response.Dispose() }
}
function Refuse-PublicRelease([string]$Reason) {
    Fail "$Reason, so check the connection or set GH_TOKEN and retry."
}

function Read-PublicReleaseTag([string]$Root) {
    $Request = [Net.HttpWebRequest][Net.WebRequest]::Create("$Root/latest")
    $Request.AllowAutoRedirect = $false
    $Request.Timeout = 30000
    $Request.UserAgent = "ragon-install"
    try { $Response = $Request.GetResponse() }
    catch {
        if ($_.Exception.InnerException.Response) { $_.Exception.InnerException.Response.Dispose() }
        Refuse-PublicRelease "Could not read the public release page"
    }
    try {
        $Locations = @($Response.Headers.GetValues("Location"))
        $Pattern = "\A$([regex]::Escape($Root))/tag/(v(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2,3})\z"
        $Match = [regex]::Match(($Locations -join " "), $Pattern)
        if ([int]$Response.StatusCode -notin @(301, 302, 303, 307, 308) -or
            $Locations.Count -ne 1 -or -not $Match.Success) {
            Refuse-PublicRelease "The public release page did not return the expected redirect"
        }
        return $Match.Groups[1].Value
    } finally { $Response.Dispose() }
}

function Add-PublicAssetUrls($Sums) {
    foreach ($Name in $Sums.Keys) {
        if ($Name -cmatch '\A[a-zA-Z0-9][a-zA-Z0-9._+-]*\z') {
            $Assets[$Name] = "$PublicDownload$Name"
        }
    }
}

# The digest pair was added after the list's own signature. Its files sit outside the
# payload manifest, so probe both fixed names and treat only a 404 as absence.
function Get-OptionalPublicAsset([string]$Name) {
    $Assets[$Name] = "$PublicDownload$Name"
    try { return (Get-Asset $Name -Quiet) }
    catch {
        $Response = $_.Exception.Response
        if (-not $Response) { $Response = $_.Exception.InnerException.Response }
        if ($Response -and [int]$Response.StatusCode -eq 404) {
            if ($Response -is [IDisposable]) { $Response.Dispose() }
            $Assets.Remove($Name)
            return
        }
        Refuse-PublicRelease "Could not read $Name for $Tag"
    }
}

function Get-Asset([string]$Name, [switch]$Quiet) {
    $Path = Join-Path $Work $Name
    if ($Source) {
        if (-not $Quiet) { Say "  copying $Name" }
        Copy-Item -Force -LiteralPath $Assets[$Name] -Destination $Path
        return $Path
    }
    if (-not $Quiet) { Say "  downloading $Name" }
    $Sent = $DownloadHeaders.Clone()
    if ($Token -and $Assets[$Name].StartsWith("$Api/", [StringComparison]::Ordinal)) {
        $Sent["Authorization"] = "Bearer $Token"
    }
    if ($PSVersionTable.PSVersion -ge [version]::new(7, 4)) {
        Invoke-WebRequest -Uri $Assets[$Name] -Headers $Sent -OutFile $Path -UseBasicParsing -ConnectionTimeoutSeconds 30 -OperationTimeoutSeconds 60
    } else {
        Read-LegacyRelease -Uri $Assets[$Name] -Headers $Sent -Path $Path
    }
    return $Path
}

# Unpacks a download that has the checksum $Wanted and returns the SHA-256 of what is in it, or nothing
# when the checksum is another. The archive stays open meanwhile, and nobody can write a file that is
# open like this, so the bytes that were compared are the bytes that are unpacked and summed.
function Expand-Checked([string]$From, [string]$Wanted, [string]$To) {
    $In = [IO.File]::Open($From, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    $Sha = [Security.Cryptography.SHA256]::Create()
    try {
        $Hex = { param($Bytes) ([BitConverter]::ToString($Bytes) -replace "-", "").ToLower() }
        if ((& $Hex $Sha.ComputeHash($In)) -ne $Wanted) { return }
        $In.Position = 0
        $Gzip = New-Object IO.Compression.GZipStream($In, [IO.Compression.CompressionMode]::Decompress)
        $Out = [IO.File]::Create($To)
        try {
            $Summed = New-Object Security.Cryptography.CryptoStream($Out, $Sha, [Security.Cryptography.CryptoStreamMode]::Write)
            $Gzip.CopyTo($Summed)
            $Summed.FlushFinalBlock()
            return (& $Hex $Sha.Hash)
        } finally { $Out.Dispose(); $Gzip.Dispose() }
    } finally { $Sha.Dispose(); $In.Dispose() }
}

# Holds a file open until the downloads are removed, so nobody can write it between its check and its use.
# One list that is added to: as a script block (the line with arguments above) this script is not $script:.
$Held = New-Object System.Collections.ArrayList
function Lock-File([string]$Path) {
    [void]$Held.Add([IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read))
}

try {
    if ($Role -eq "node") {
        $NodePaths = Get-NodePaths $(if ($env:RAGON_NODE_PROGRAM_FILES) { $env:RAGON_NODE_PROGRAM_FILES } else { $env:ProgramFiles }) `
            $(if ($env:RAGON_NODE_PROGRAM_DATA) { $env:RAGON_NODE_PROGRAM_DATA } else { $env:ProgramData }) `
            $(if ($env:RAGON_NODE_LINK_ROOT) { $env:RAGON_NODE_LINK_ROOT } else { Join-Path $env:SystemDrive "Ragon" })
    }
    if (-not ($Uninstall -or $UndoSsh)) {
        # -- which release ---------------------------------------------------------------------------

        $Headers = @{ "Accept" = "application/vnd.github+json"; "User-Agent" = "ragon-install" }
        $Token = if ($env:GH_TOKEN) { $env:GH_TOKEN } elseif ($env:GITHUB_TOKEN) { $env:GITHUB_TOKEN } else { "" }
        if ($Token) { $Headers["Authorization"] = "Bearer $Token" }

        $PublicDownload = ""
        if ($Source) {
            $Release = Get-SourceRelease $Source $Version
        } elseif (-not ($Token -or $Version -or $env:RAGON_RELEASE_API) -and $Repo -ceq "dreamference/ragon") {
            $Root = "$PublicOrigin/$Repo/releases"
            $Tag = Read-PublicReleaseTag $Root
            $PublicDownload = "$Root/download/$Tag/"
            $Release = @{ tag_name = $Tag; assets = @(
                foreach ($Name in @("SHA256SUMS", "SHA256SUMS.sig")) {
                    @{ name = $Name; browser_download_url = "$PublicDownload$Name" }
                }
            ) }
        } else {
        $ReleaseUrl = if ($Version) { "$Api/repos/$Repo/releases/tags/v$($Version.TrimStart('v'))" } else { "$Api/repos/$Repo/releases/latest" }
        try {
            if ($PSVersionTable.PSVersion -ge [version]::new(7, 4)) {
                $Release = Invoke-RestMethod -Uri $ReleaseUrl -Headers $Headers -UseBasicParsing -ConnectionTimeoutSeconds 30 -OperationTimeoutSeconds 60
            } else {
                $Release = Read-LegacyRelease -Uri $ReleaseUrl -Headers $Headers
            }
        } catch {
            $Response = $_.Exception.Response
            if (-not $Response) { $Response = $_.Exception.InnerException.Response }
            $Status = if ($Response) { [int]$Response.StatusCode } else { 0 }
            $RateLimited = $Status -eq 429 -or ($Status -eq 403 -and (
                "$($_.ErrorDetails.Message) $($_.Exception.Message)" -match "rate limit" -or
                ($Response -is [Net.HttpWebResponse] -and $Response.Headers["X-RateLimit-Remaining"] -eq "0")
            ))
            if ($Response -is [Net.HttpWebResponse]) { $Response.Dispose() }
            if ($RateLimited) {
                Fail "GitHub's API rate limit is used up for this network ($ReleaseUrl). Wait a while, or set GH_TOKEN to any GitHub token and run this again."
            }
            Fail "could not read $ReleaseUrl ($($_.Exception.Message)). Drafts and pre-releases are not offered; a private fork needs GH_TOKEN."
        }
        }
        $Tag = $Release.tag_name
        $Assets = @{}
        foreach ($Asset in $Release.assets) {
            $Assets[$Asset.name] = if (-not $Token -and $Asset.browser_download_url) { $Asset.browser_download_url } else { $Asset.url }
        }
        # Offline, every release must be signed: a folder's tag is only a file name.
        if ($Source -and -not $Assets.ContainsKey("SHA256SUMS.sig")) { Fail "$Source has no SHA256SUMS.sig; an offline install needs the release's signed checksums. Nothing was installed." }

        New-Item -ItemType Directory -Path $Work | Out-Null

        # SHA256SUMS lists every asset of the release, this PC's checksum file and the desktop app's
        # installer among them, and its signature is what ties everything checked below to the release
        # job (specs/DREAMFERENCE_RELEASE_SIGNING.md).
        $Signed = $null
        if ($Assets.ContainsKey("SHA256SUMS.sig")) {
            $Keygen = Find-SshKeygen
            if (-not $Keygen) {
                Fail "ssh-keygen.exe, which checks the release's signature, was not found. Add Windows's OpenSSH Client (Settings > System > Optional features) and run this again; nothing was installed."
            }
            if (-not $Assets.ContainsKey("SHA256SUMS")) { Fail "release $Tag has SHA256SUMS.sig but no SHA256SUMS; nothing was installed." }
            try {
                $Signature = Get-Asset "SHA256SUMS.sig" -Quiet
                $SignedSums = Get-Asset "SHA256SUMS" -Quiet
            } catch {
                if ($PublicDownload) { Refuse-PublicRelease "Could not read the signed sums for $Tag" }
                throw
            }
            if ($PublicDownload) {
                $Listed = Read-Sums $SignedSums
                foreach ($Name in @("release-key-transition.pub", "release-key-transition.pub.sig")) {
                    if ($Listed.ContainsKey($Name)) { $Assets[$Name] = "$PublicDownload$Name" }
                }
            }
            # A release from before the digest has neither file; then the list's own signature is checked.
            $Digest = $null
            if ($PublicDownload) {
                $Digest = Get-OptionalPublicAsset "SHA256SUMS.digest"
                $DigestSig = Get-OptionalPublicAsset "SHA256SUMS.digest.sig"
            }
            if ($Assets.ContainsKey("SHA256SUMS.digest") -ne $Assets.ContainsKey("SHA256SUMS.digest.sig")) {
                if ($PublicDownload) { Refuse-PublicRelease "The signed digest for $Tag is incomplete" }
                Fail "release $Tag has only one of SHA256SUMS.digest and SHA256SUMS.digest.sig; nothing was installed."
            }
            if ($Assets.ContainsKey("SHA256SUMS.digest")) {
                if (-not $PublicDownload) {
                    $Digest = Get-Asset "SHA256SUMS.digest" -Quiet
                    $DigestSig = Get-Asset "SHA256SUMS.digest.sig" -Quiet
                }
                Lock-File $Digest
            }
            $Signers = Join-Path $Work "allowed_signers"
            $Lines = @(Get-Signers $ReleaseKeys)
            # A key rotation: the release names the new key, signed by a key trusted here under a
            # namespace of its own (specs/DREAMFERENCE_RELEASE_SIGNING.md section 5).
            if ($Assets.ContainsKey("release-key-transition.pub")) {
                if (-not $Assets.ContainsKey("release-key-transition.pub.sig")) {
                    Fail "release $Tag names a new release key but carries no endorsement of it; nothing was installed."
                }
                $NewKey = Get-Asset "release-key-transition.pub" -Quiet
                $NewKeySig = Get-Asset "release-key-transition.pub.sig" -Quiet
                [IO.File]::WriteAllText($Signers, (($Lines -join "`n") + "`n"))
                Lock-File $NewKey
                if (-not (Test-Signature $Keygen $Signers "ragon-release-key" $NewKeySig $NewKey)) {
                    Fail "release $Tag names a new release key that no trusted key has signed; nothing was installed."
                }
                $Lines += Get-Signers (Get-Content -LiteralPath $NewKey)
            }
            # LF and no byte-order mark, which ssh-keygen reads as it reads a file written on Linux.
            [IO.File]::WriteAllText($Signers, (($Lines -join "`n") + "`n"))
            Lock-File $Signers
            Lock-File $SignedSums
            $Trusted = if ($Digest) { Test-SumsDigest $Keygen $Signers $DigestSig $Digest $SignedSums }
                       else { Test-Signature $Keygen $Signers "ragon-release" $Signature $SignedSums }
            if (-not $Trusted) {
                if ($PublicDownload) { Refuse-PublicRelease "The signed sums for $Tag did not pass the signature check" }
                Fail "release $Tag failed its signature check: SHA256SUMS is not signed by Ragon's release key ($VerifyOutput). Nothing was installed."
            }
            $Signed = Read-Sums $SignedSums
            if ($PublicDownload) {
                $Wheels = @($Signed.Keys | Where-Object { $_ -clike "dreamference-*.whl" })
                $WheelPrefix = "dreamference-$($Tag.Substring(1))-"
                if ($Wheels.Count -ne 1 -or -not $Wheels[0].StartsWith($WheelPrefix, [StringComparison]::Ordinal)) {
                    Refuse-PublicRelease "The signed sums do not name release $Tag"
                }
                Add-PublicAssetUrls $Signed
            }
            $SignatureNote = "  release $Tag is signed by Ragon's release key"
        } elseif (-not $Version) {
            # Asked for the latest release, an install takes whatever is marked latest: the tag of an
            # unsigned one is only a name, and an old-looking one (v0.8.9) must not bypass the
            # signature. A release from before signing is installed only when named with -Version.
            Fail "the latest release ($Tag) is not signed (it has no SHA256SUMS.sig); nothing was installed. Pass -Version to install a release from before $SignedSince on purpose."
        } elseif (Test-SigningRequired $Tag) {
            Fail "release $Tag is not signed (it has no SHA256SUMS.sig); nothing was installed. Every release from $SignedSince on is signed by Ragon's release key, so an unsigned one did not come from its release job."
        } else {
            $SignatureNote = "  release $Tag predates signed releases ($SignedSince); it is checked against its checksums only"
        }

        if ($null -eq $Signed -or -not $Signed.ContainsKey("fit.ps1")) {
            Show-FitUnavailable "release $Tag has no signed fit.ps1"
        } else {
            $FitFile = $null
            if ($Assets.ContainsKey("fit.ps1")) {
                try { $FitFile = Get-Asset "fit.ps1" -Quiet } catch { }
            }
            if (-not $FitFile) {
                Show-FitUnavailable "could not get fit.ps1"
            } elseif ((Get-FileHash -Algorithm SHA256 -LiteralPath $FitFile).Hash.ToLower() -ne $Signed["fit.ps1"]) {
                Show-FitUnavailable "fit.ps1 does not match its checksum in SHA256SUMS"
            } else {
                $FitModels = if ($Role -eq "node" -and -not $NoModel -and $EngineArgs.Count -eq 0) { $NodePaths.Models }
                $FitAnswer = Invoke-FitCheck $FitFile $FitModels
                if ($FitAnswer) { Show-Fit $FitAnswer } else { Show-FitUnavailable "the check gave no usable answer" }
            }
        }
    }

    $Build = [Environment]::OSVersion.Version.Build
    if ($Build -lt 22000) {
        Fail "Ragon needs Windows 11 (build 22000 or later); this is build $Build."
    }

    # -- the node role: where it goes, who does it, and uninstall ---------------------------------

    $NodeEngineZip = ""
    $NodeResumes = $false
    if ($Role -eq "node") {
        $NodeKindFile = Join-Path $env:USERPROFILE ".config\dreamference\install-kind"
        $NodeJoinFile = Join-Path $env:USERPROFILE ".config\dreamference\joins-cluster"
        $NodePaths.Choice = Join-Path $env:USERPROFILE ".config\dreamference\node-advertise.json"
        $NodeSshdConfig = if ($NoSshd) { "" } elseif ($env:RAGON_NODE_SSHD_CONFIG) { $env:RAGON_NODE_SSHD_CONFIG } else { Join-Path $env:ProgramData "ssh\sshd_config" }
        # The web UI the service serves (on unless -NoWeb) and the primary its sign-in goes through.
        $NodeWeb = @{ Off = [bool]$NoWeb; Primary = $WebPrimary; PrimaryUrl = $WebPrimaryUrl
                      Pin = $(if ($WebPrimary) { Join-Path $env:USERPROFILE ".ragon\nodes\$WebPrimary\ca.pem" } else { "" }) }
        $WebProblem = Test-NodeWebSettings $NodeWeb
        if ($WebProblem) { Fail "$WebProblem Nothing was changed." }
        if ($WebPrimary -and -not (Test-Path -LiteralPath $NodeWeb.Pin)) {
            Fail "this user has not pinned the primary $WebPrimary yet ($($NodeWeb.Pin) is missing): run ragon login against it first. Nothing was changed."
        }
        $NodeTools = @{
            Ragon = (Join-Path $NodePaths.Bin "ragon.exe")
            Sc = (Join-Path $env:SystemRoot "System32\sc.exe")
            Icacls = (Join-Path $env:SystemRoot "System32\icacls.exe")
            Sshd = $(if (Test-Path (Join-Path $env:SystemRoot "System32\OpenSSH\sshd.exe")) { Join-Path $env:SystemRoot "System32\OpenSSH\sshd.exe" }
                     else { (Get-Command sshd.exe -ErrorAction SilentlyContinue).Source })
        }
        $NodeHooks = @{
            Acl = { param($Path) Get-NodeAclShape $Path }
            Busy = { Get-NodeBusyProcesses }
            Me = { [Security.Principal.WindowsIdentity]::GetCurrent().User.Value }
            WebState = { Join-Path $(if ($env:CODEX_HOME) { $env:CODEX_HOME } else { Join-Path $HOME ".ragon" }) "web" }
            # Every process, also one of which Windows says no program or start. The services come after:
            # a number that is a service's then is not a listed process that has ended.
            Processes = {
                $All = @(Get-CimInstance Win32_Process)
                $Services = @{}
                $Names = @($NodeServiceName, "$NodeServiceName-jobs", "$NodeServiceName-night", "RagonAdvisor", "ragon-public-web")
                foreach ($Service in @(Get-CimInstance Win32_Service -Filter "ProcessId>0")) { if ($Names -contains $Service.Name) { $Services[[int]$Service.ProcessId] = $true } }
                foreach ($Process in $All) {
                    @{
                        Id = [int]$Process.ProcessId; Parent = [int]$Process.ParentProcessId; Name = $Process.Name; Path = $Process.ExecutablePath
                        Start = $(if ($Process.CreationDate) { [string]$Process.CreationDate.ToFileTimeUtc() } else { "" }); Service = [bool]$Services[[int]$Process.ProcessId]
                    }
                }
            }
            # Opens a process: as long as the handle is open its number is nobody else's, so what is asked by
            # number afterwards is about this one, and it is ended through the same handle.
            Hold = {
                param($Id)
                try { $Process = [Diagnostics.Process]::GetProcessById($Id) } catch [ArgumentException] { return $null }
                $null = $Process.Handle
                if ($Process.HasExited) { return $null }
                $Row = Get-CimInstance Win32_Process -Filter "ProcessId=$Id"
                if ($Process.HasExited) { return $null }
                if (-not $Row -or -not $Row.ExecutablePath) { throw "its program cannot be read" }
                @{
                    Id = $Id; Parent = [int]$Row.ParentProcessId; Path = $Row.ExecutablePath
                    Started = [string]$Process.StartTime.ToFileTimeUtc()
                    Owner = [string](Invoke-CimMethod -InputObject $Row -MethodName GetOwnerSid -ErrorAction SilentlyContinue).Sid
                    User = [string](Invoke-CimMethod -InputObject $Row -MethodName GetOwner -ErrorAction SilentlyContinue).User
                    End = {
                        if ($Process.HasExited) { return }
                        $Process.Kill()
                        if (-not $Process.WaitForExit(10000)) { throw "it did not end" }
                    }.GetNewClosure()
                }
            }
            # Whether a process listens on a port, as Windows' own table has it.
            Listens = { param($Id, $Port) @(Get-NetTCPConnection -State Listen -ErrorAction Stop | Where-Object { $_.LocalPort -eq $Port -and $_.OwningProcess -eq $Id }).Count -gt 0 }
            # The SID of an account of this computer; nothing when there is none of that name.
            Sid = { param($Name) $User = Get-LocalUser -Name $Name -ErrorAction SilentlyContinue; if ($User) { $User.SID.Value } }
            # This account's task of `ragon web start`, by its exact name.
            WebTask = {
                $Name = "Ragon web ($([Security.Principal.WindowsIdentity]::GetCurrent().Name.Replace('\', ' ')))"
                $Service = New-Object -ComObject Schedule.Service
                $Service.Connect()
                $Folder = $Service.GetFolder("\")
                $Task = @($Folder.GetTasks(1) | Where-Object { $_.Name -eq $Name })[0]
                if (-not $Task) { return $null }
                $Xml = [xml]$Task.Xml
                $Runs = @($Xml.Task.Principals.Principal)
                $Owner = if ($Runs.Count -eq 1) { [string]$Runs[0].UserId } else { "" }
                if ($Owner -and $Owner -notlike "S-1-*") { $Owner = (New-Object Security.Principal.NTAccount($Owner)).Translate([Security.Principal.SecurityIdentifier]).Value }
                $Actions = @($Xml.Task.Actions.ChildNodes | Where-Object { $_.NodeType -eq "Element" })
                $One = $Actions.Count -eq 1 -and $Actions[0].LocalName -eq "Exec"
                @{
                    Name = $Task.Name; Owner = $Owner; Text = $Task.Xml
                    Execute = $(if ($One) { [string]$Actions[0].Command }); Arguments = $(if ($One) { [string]$Actions[0].Arguments })
                }
            }
            RemoveTask = {
                param($Task)
                $Service = New-Object -ComObject Schedule.Service
                $Service.Connect()
                $Folder = $Service.GetFolder("\")
                $Now = @($Folder.GetTasks(1) | Where-Object { $_.Name -eq $Task.Name })[0]
                if (-not $Now -or $Now.Xml -cne $Task.Text) { throw "it is no longer the one that was looked at" }
                $Folder.DeleteTask($Now.Name, 0)
            }
            UserExists = { param($Name) [bool](Get-LocalUser -Name $Name -ErrorAction SilentlyContinue) }
            # A local account for the node's jobs: not an administrator, a long random password. The
            # first pairing (`ragon node add` on the primary) logs in with it once and authorises the
            # primary's key, which is then forced to serve-job; it is shown once at the end of the
            # install, never written to a file or the log.
            NewUser = {
                param($Name, [bool]$Disabled)
                $Bytes = New-Object byte[] 18
                (New-Object Security.Cryptography.RNGCryptoServiceProvider).GetBytes($Bytes)
                $script:NodeJobPassword = "aA1-" + ([Convert]::ToBase64String($Bytes) -replace '\+', '-' -replace '/', '_')
                $Secret = ConvertTo-SecureString $script:NodeJobPassword -AsPlainText -Force
                New-LocalUser -Name $Name -Password $Secret -PasswordNeverExpires -UserMayNotChangePassword `
                    -AccountNeverExpires -Description "Ragon node jobs" -Disabled:$Disabled | Out-Null
            }
            RemoveUser = { param($Name) Remove-LocalUser -Name $Name -ErrorAction SilentlyContinue }
            RemoveFirewall = {
                param([string[]]$Names)
                if (Get-Command Get-NetFirewallRule -ErrorAction SilentlyContinue) {
                    try {
                        Get-NetFirewallRule -Name $Names -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue
                    } catch { }
                }
            }
            # The machine PATH, so the job account (which has no profile of its own) finds `ragon`.
            AddPath = {
                param($Dir)
                Edit-NodeMachinePath $Dir $true
            }
            RemovePath = {
                param($Dir)
                Edit-NodeMachinePath $Dir $false
            }
            # sshd reads its configuration at start. Restarting it from an ssh session ends that session,
            # so over ssh the script says so instead.
            OwnerSid = { param($Path) (Get-Acl -LiteralPath $Path).GetOwner([Security.Principal.SecurityIdentifier]).Value }
            RevokeCounters = { param($Service) Remove-NodeCounterGrant $Service }
            JobService = {
                param($Name)
                $Found = Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$Name" -ErrorAction SilentlyContinue
                if ($Found) { @{ Line = [string]$Found.ImagePath; Account = [string]$Found.ObjectName } }
            }
            # Only when ragon.exe cannot remove it (night_timer.rs): the same ownership check.
            RemoveNightTask = {
                $Task = Get-ScheduledTask -TaskPath "\" -TaskName "Ragon-Night-Shift" -ErrorAction SilentlyContinue
                if (-not $Task) { return }
                if ($Task.URI -ne "\Ragon-Night-Shift" -or $Task.Source -ne "Ragon Night Shift") { throw "the task belongs to another installation." }
                Unregister-ScheduledTask -TaskPath "\" -TaskName "Ragon-Night-Shift" -Confirm:$false -ErrorAction Stop
            }
            SshControl = @{
                CanAsk = { [Environment]::UserInteractive -and -not $env:SSH_CONNECTION -and -not [Console]::IsInputRedirected }
                RequireConsole = {
                    if ($env:SSH_CONNECTION) { throw "Undoing SSH consent can disconnect this session. Run it from an elevated local console." }
                }
                Read = {
                    $Service = Get-Service -Name sshd -ErrorAction SilentlyContinue
                    if ($Service) { @{ Status = [string]$Service.Status; Startup = [string]$Service.StartType } }
                }
                Ask = { param($Question) Read-Host $Question }
                AskSecret = { param($Question) (New-Object Net.NetworkCredential "", (Read-Host $Question -AsSecureString)).Password }
                Tell = { param($Text) Say $Text }
                Look = { param($Program, $Words) Invoke-NodeLook $Program $Words }
                Enabled = { param($Program) Test-NodeSshConsentEnabled $Program }
                # The first login makes the account's profile, where its pairing key is kept. The window
                # waits for a key at the end, so the result can be read.
                RunAs = {
                    param($Name, $Password, $Program, $Words)
                    $Login = New-Object Management.Automation.PSCredential ".\$Name", (ConvertTo-SecureString $Password -AsPlainText -Force)
                    Invoke-NodeWindow $Program $Words $Login
                }
                # The service keeps the key of the primary in its state folder (ragon-rs/remote-node/src/
                # node_account.rs). A node paired before it did has the key with the job account.
                Paired = {
                    $Homes = @($NodePaths.NodeState)
                    $User = Get-LocalUser -Name $NodeJobAccount -ErrorAction SilentlyContinue
                    if ($User) {
                        $Key = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$($User.SID.Value)"
                        $Homes += (Get-ItemProperty -LiteralPath $Key -ErrorAction SilentlyContinue).ProfileImagePath
                    }
                    Test-NodePaired $Homes
                }
                Start = { Start-Service -Name sshd }
                Stop = { Stop-Service -Name sshd }
                Restart = { Restart-Service -Name sshd }
                Startup = { param($Mode) Set-Service -Name sshd -StartupType $Mode }
                AccountSid = { param($Name) (Get-LocalUser -Name $Name).SID.Value }
                EnableAccount = { param($Name) Enable-LocalUser -Name $Name }
                DisableAccount = {
                    param($Name, $ExpectedSid)
                    $User = Get-LocalUser -Name $Name -ErrorAction SilentlyContinue
                    if ($User -and $User.SID.Value -eq $ExpectedSid -and $User.Enabled) {
                        Disable-LocalUser -InputObject $User
                    }
                }
            }
            RestartSshd = {
                if ($env:SSH_CONNECTION) { Say "  sshd: restart it (Restart-Service sshd) from a console for the new block to apply; this session is an ssh login." }
                elseif ((Get-Service sshd -ErrorAction SilentlyContinue).Status -eq "Running") { Restart-Service sshd }
            }
        }
        # -NoPath leaves the machine PATH alone too. A client pairs by logging in as the job account
        # and running a plain `ragon` (it has no profile, so only the machine PATH reaches it): say so.
        if ($NoPath) {
            $NodeHooks.AddPath = { param($Dir) Say "  PATH: unchanged (-NoPath). Pairing from a client runs ``ragon`` as the job account: add $Dir to the machine PATH before pairing." }
        }
        $Elevated = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
        if (-not $Elevated) { Fail "the node role needs an elevated PowerShell (Run as administrator); over SSH there is no UAC, so start the shell elevated. Nothing was changed." }
        if ($UndoSsh) {
            Remove-NodeSshConsent $NodePaths.SshConsent $NodeHooks.SshControl $NodeTools.Sshd
            Say "No installer-owned SSH changes remain."
            return
        }
        if ($Uninstall) {
            $Gone = Uninstall-RagonNode $NodePaths $NodeTools $NodeHooks $NodeSshdConfig ([bool]$RemoveData) $true
            Remove-Item -Force -LiteralPath $NodeKindFile, $NodeJoinFile -ErrorAction SilentlyContinue
            Say "Removed the node: $($Gone -join ', ')."
            if (-not $RemoveData) { Say "Weights and the forge's data under $($NodePaths.State) were kept; -RemoveData removes them too." }
            # Last: a yes may restart this PC.
            $BackExit = Invoke-NodeWayBack $NodePaths $NodeTools ([bool]$HostSetup) ([bool](& $NodeHooks.SshControl.CanAsk))
            if ($HostSetup -and $BackExit -notin $null, 0, 4) { Fail "The node is removed, but not every setting of this PC was put back." }
            return
        }
        $Problems = Test-NodeHost $Build $Arch $Elevated
        if ($Problems.Count -gt 0) { Fail ("not a node host: " + ($Problems -join " ") + " Nothing was changed.") }
        # An install that was stopped after "Add to my cluster" goes on with it. With the SSH consent
        # recorded the node itself is complete, and only the pairing is missing: the preflight would refuse
        # it, and its programs stay. The join goes on at the end, once this release's ragon.exe is in place
        # to say whether pairing is on: the node's own may be too old to know.
        $NodeWaits = @($NodePaths.Current, $NodePaths.SshConsent, $NodeJoinFile | Where-Object { -not (Test-Path -LiteralPath $_) }).Count -eq 0
        $NodeResumes = $NodeWaits -and (Get-NodeInstallKind $NodeHooks.SshControl $NodeJoinFile $true) -eq "join"
        # Before install payloads are downloaded or the client is touched.
        # The installing administrator, and the node's own accounts when they exist (a kept state folder
        # holds the job queue and the node id they wrote).
        $NodeTrustedAlso = @([Security.Principal.WindowsIdentity]::GetCurrent().User.Value) +
            @(@($NodeJobAccount) + $NodeSandboxAccounts | ForEach-Object { (Get-LocalUser -Name $_ -ErrorAction SilentlyContinue).SID.Value } | Where-Object { $_ })
        $Problems = @(if (-not $NodeResumes) { Test-NodePreflight $NodePaths $NodeHooks $NodeTrustedAlso })
        if ($Problems.Count -gt 0) { Fail ("the node cannot be installed: " + ($Problems -join " ") + " Nothing was changed.") }

        $NodeKind = if ($NodeResumes) { "join" } else { Get-NodeInstallKind $NodeHooks.SshControl $NodeJoinFile (Test-Path -LiteralPath $NodePaths.Record) }
    }

    $Required = @("ragon", "codex-code-mode-host")
    $Optional = @("ragon-search", "ragon-fetch", "ragon-code", "ragon-rescue", "ragon-primary-watchdog", "ragon-telemetry-export", "ragon-name", "ragon-automation-run-one", "ragon-profile", "codex-windows-sandbox-setup", "codex-command-runner")
    $SumsName = "ragon-$Target.sha256sums"
    if (-not $Assets.ContainsKey($SumsName)) { Fail "release $Tag has no $SumsName." }

    $SumsFile = Get-Asset $SumsName
    Lock-File $SumsFile
    if ($null -ne $Signed) {
        if (-not $Signed.ContainsKey($SumsName)) { Fail "SHA256SUMS has no checksum for $SumsName; nothing was installed." }
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $SumsFile).Hash.ToLower() -ne $Signed[$SumsName]) {
            Fail "$SumsName does not match its checksum in SHA256SUMS; nothing was installed."
        }
    }
    $Sums = Read-Sums $SumsFile
    if ($PublicDownload) { Add-PublicAssetUrls $Sums }
    foreach ($Name in $Required) {
        if (-not $Assets.ContainsKey("$Name-$Target.gz")) { Fail "release $Tag carries no $Name for $Target." }
    }

    Say "Installing Ragon $Tag for $Target (preview)"
    Say $SignatureNote

    $Wanted = @()
    foreach ($Name in $Required) { $Wanted += $Name }
    foreach ($Name in $Optional) {
        if ($Assets.ContainsKey("$Name-$Target.gz")) { $Wanted += $Name } else { Say "  release $Tag carries no $Name; skipping it" }
    }

    $Ready = @()
    $NodeExpect = @{ Binaries = @{}; Engine = "" }
    foreach ($Name in $Wanted) {
        $Asset = "$Name-$Target.gz"
        $Archive = Get-Asset $Asset
        if (-not $Sums.ContainsKey($Asset)) { Fail "$SumsName has no checksum for $Asset; nothing was installed." }
        $Binary = Join-Path $Work "$Name.exe"
        $NodeExpect.Binaries["$Name.exe"] = Expand-Checked $Archive $Sums[$Asset] $Binary
        if (-not $NodeExpect.Binaries["$Name.exe"]) { Fail "$Asset does not match its checksum; nothing was installed." }
        $Ready += $Name
    }

    # The node's engine: the zip must be named in the signed SHA256SUMS. A node install with no
    # signed sums fails (unlike the desktop app below, which is skipped), because the driver runs
    # whatever code object it is given (spec section 7).
    if ($Role -eq "node" -and -not $NodeResumes) {
        if ($null -eq $Signed) { Fail "the node role needs a signed release; $Tag has no SHA256SUMS.sig, so no engine can be checked. Nothing was installed." }
        $ZipName = "ragon-engine-$($Tag.TrimStart('v'))-windows-gfx1151.zip"
        if (-not $Assets.ContainsKey($ZipName)) { Fail "release $Tag carries no $ZipName; nothing was installed." }
        if (-not $Signed.ContainsKey($ZipName)) { Fail "SHA256SUMS has no checksum for $ZipName; nothing was installed." }
        $ZipFile = Get-Asset $ZipName
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $ZipFile).Hash.ToLower() -ne $Signed[$ZipName]) {
            Fail "$ZipName does not match its checksum in SHA256SUMS; nothing was installed."
        }
        if (-not (Test-ZipEntriesSafe $ZipFile (Join-Path $Work "zip-check"))) { Fail "$ZipName has an entry outside its folder; nothing was installed." }
        if (-not (Test-ZipHasEngine $ZipFile)) { Fail "$ZipName has no ragon-serve.exe; nothing was installed." }
        $NodeExpect.Engine = $Signed[$ZipName]
        # Kept past the clean-up of $Work below: the node is placed after the sandbox step.
        $NodeEngineZip = Join-Path ([IO.Path]::GetTempPath()) ("ragon-engine-" + [Guid]::NewGuid().ToString("N") + ".zip")
        Move-Item -Force -LiteralPath $ZipFile -Destination $NodeEngineZip
        # The sidecars' signed archive (bar W13), beside the engine zip: every sidecar program and the
        # voice and image models. A release without one installs a node without sidecars.
        $SidecarName = "ragon-sidecars-$($Tag.TrimStart('v'))-windows-x86_64.zip"
        if ($Signed.ContainsKey($SidecarName) -and -not $Assets.ContainsKey($SidecarName)) {
            $Where = if ($Source) { "$Source does not hold it" } else { "release $Tag does not carry it" }
            Fail "SHA256SUMS lists $SidecarName, but $Where; nothing was installed."
        }
        if ($Assets.ContainsKey($SidecarName)) {
            if (-not $Signed.ContainsKey($SidecarName)) { Fail "SHA256SUMS has no checksum for $SidecarName; nothing was installed." }
            $SidecarFile = Get-Asset $SidecarName
            if ((Get-FileHash -Algorithm SHA256 -LiteralPath $SidecarFile).Hash.ToLower() -ne $Signed[$SidecarName]) {
                Fail "$SidecarName does not match its checksum in SHA256SUMS; nothing was installed."
            }
            $NodeExpect.Sidecars = $Signed[$SidecarName]
            $NodeExpect.SidecarZip = Join-Path ([IO.Path]::GetTempPath()) ("ragon-sidecars-" + [Guid]::NewGuid().ToString("N") + ".zip")
            Move-Item -Force -LiteralPath $SidecarFile -Destination $NodeExpect.SidecarZip
        } else {
            Say "  release $Tag carries no $SidecarName; the node is installed without sidecars"
        }
    }

    # The desktop app: the release's installer for this PC (windows.yml names it
    # Ragon-Setup-<version>-<arm64|x64>.exe), checked against the release-wide SHA256SUMS
    # before anything is installed. A release without one installs the command-line client alone.
    $AppSetup = $null
    if (-not $NoApp) {
        $AppArch = if ($Arch -eq "aarch64") { "arm64" } else { "x64" }
        $SetupName = @($Assets.Keys | Where-Object { $_ -match "^Ragon-Setup-.+-$AppArch\.exe$" }) | Select-Object -First 1
        if (-not $SetupName) {
            Say "  release $Tag carries no desktop app for $Target; installing the command-line client only"
        } elseif (-not $Assets.ContainsKey("SHA256SUMS")) {
            Say "  release $Tag has no SHA256SUMS to check $SetupName against; leaving the desktop app out"
        } else {
            # The signed SHA256SUMS; only a release from before signing began gets here without one.
            $AllSums = $Signed
            if ($null -eq $AllSums) { $AllSums = Read-Sums (Get-Asset "SHA256SUMS") }
            if (-not $AllSums.ContainsKey($SetupName)) { Fail "SHA256SUMS has no checksum for $SetupName; nothing was installed." }
            $AppSetup = Get-Asset $SetupName
            $Actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $AppSetup).Hash.ToLower()
            if ($Actual -ne $AllSums[$SetupName]) { Fail "$SetupName does not match its checksum; nothing was installed." }
            # SmartScreen's first-run check is for files marked as coming from the internet, which
            # browsers mark; make sure this one carries no such mark.
            Unblock-File -LiteralPath $AppSetup
        }
    }

    # The pinned plugin mirror (S26, V18): plugins-mirror.tar.zst, checked against SHA256SUMS
    # before anything is placed, and installed beside the bin folder (and under the node root on
    # a node install). Earlier releases without one install normally.
    $PluginMirror = $null
    $MirrorName = "plugins-mirror.tar.zst"
    if ($null -ne $Signed -and $Signed.ContainsKey($MirrorName) -and -not $Assets.ContainsKey($MirrorName)) {
        $Where = if ($Source) { "$Source does not hold it" } else { "release $Tag does not carry it" }
        Fail "SHA256SUMS lists $MirrorName, but $Where; nothing was installed."
    }
    if ($Assets.ContainsKey($MirrorName)) {
        if (-not $Assets.ContainsKey("SHA256SUMS")) {
            Say "  release $Tag has no SHA256SUMS to check $MirrorName against; leaving the plugin mirror out"
        } else {
            $AllSums = $Signed
            if ($null -eq $AllSums) { $AllSums = Read-Sums (Get-Asset "SHA256SUMS") }
            if (-not $AllSums.ContainsKey($MirrorName)) { Fail "SHA256SUMS has no checksum for $MirrorName; nothing was installed." }
            $PluginMirror = Get-Asset $MirrorName
            $Actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $PluginMirror).Hash.ToLower()
            if ($Actual -ne $AllSums[$MirrorName]) { Fail "$MirrorName does not match its checksum in SHA256SUMS; nothing was installed." }
        }
    }

    # -- install ---------------------------------------------------------------------------------

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    foreach ($Name in $Ready) {
        Replace-ClientBinary (Join-Path $Work "$Name.exe") (Join-Path $InstallDir "$Name.exe")
    }

    $PluginMirrorInstalled = $null
    if ($PluginMirror) {
        $MirrorParent = Split-Path -Parent $InstallDir
        New-Item -ItemType Directory -Force -Path $MirrorParent | Out-Null
        $MirrorStage = Join-Path $MirrorParent ".$MirrorName.new"
        $MirrorDest = Join-Path $MirrorParent $MirrorName
        Move-Item -Force -LiteralPath $PluginMirror -Destination $MirrorStage
        Move-Item -Force -LiteralPath $MirrorStage -Destination $MirrorDest
        $PluginMirrorInstalled = $MirrorDest
    }

    # The NSIS installer, silent (/S): no administrator, no window, and the app is not started.
    $AppResult = ""
    if ($AppSetup) {
        try {
            $AppKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Ragon"
            $Record = Join-Path (Split-Path -Parent $InstallDir) "desktop-app"
            $AppDir = (Get-ItemProperty -Path $AppKey -ErrorAction SilentlyContinue).InstallLocation
            if (-not $AppDir -and (Test-Path -LiteralPath $Record -PathType Leaf)) {
                $PathLine = Get-Content -LiteralPath $Record | Where-Object { $_.StartsWith("path=") } | Select-Object -First 1
                if ($PathLine -and [IO.Path]::IsPathRooted($PathLine.Substring(5))) {
                    $RecordedDir = $PathLine.Substring(5)
                    if (Test-Path -LiteralPath (Join-Path $RecordedDir "Ragon.exe") -PathType Leaf) {
                        $AppDir = $RecordedDir
                    }
                }
            }
            if (-not $AppDir) { $AppDir = Join-Path $env:LOCALAPPDATA "Programs\Ragon\App" }
            $AppDir = [IO.Path]::GetFullPath($AppDir).TrimEnd([char]92)
            $AppRunning = (Test-Path -LiteralPath $AppDir -PathType Container) -and (
                Get-CimInstance Win32_Process | Where-Object {
                    $_.ExecutablePath -and $_.ExecutablePath.StartsWith("$AppDir\", [StringComparison]::OrdinalIgnoreCase)
                } | Select-Object -First 1
            )
            if ($AppRunning) {
                $AppResult = "deferred"
            } else {
                Say "  installing the desktop app"
                # NSIS requires /D to be last and unquoted, even for an app path with spaces.
                $Process = Start-Process -FilePath $AppSetup -ArgumentList "/S /D=$AppDir" -PassThru -Wait
                $AppResult = switch ($Process.ExitCode) {
                    0 { "ok" }
                    20 { "deferred" }
                    default { "the installer exited with $($Process.ExitCode)" }
                }
                if ($AppResult -eq "ok") {
                    Set-Content -LiteralPath $Record -Encoding UTF8 -Value @("path=$AppDir", "version=$Tag")
                }
            }
        } catch {
            $AppResult = $_.Exception.Message
        }
    }
} finally {
    $Held | ForEach-Object { $_.Dispose() }
    if (-not ($Uninstall -or $UndoSsh)) { Remove-Item -Recurse -Force -LiteralPath $Work -ErrorAction SilentlyContinue }
}

# -- PATH ------------------------------------------------------------------------------------

if (-not $NoPath) {
    # The registry value itself, unexpanded, and written back as the kind it was: the .NET
    # environment calls expand %USERPROFILE% and the like on read and write REG_SZ, which would
    # freeze every entry that depends on another variable.
    $Key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
    $UserPath = [string]$Key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $Kind = if ($Key.GetValueNames() -contains "Path") { $Key.GetValueKind("Path") } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
    # Always an array: with one entry (a fresh profile has just WindowsApps) PowerShell returns a
    # string, and + then glued the install folder onto it (`...\WindowsAppsC:\...`).
    $Entries = @($UserPath -split ";" | Where-Object { $_ })
    if (-not ($Entries -contains $InstallDir)) {
        $Key.SetValue("Path", (($Entries + $InstallDir) -join ";"), $Kind)
        # Setting and clearing a user variable through .NET broadcasts WM_SETTINGCHANGE, so new
        # terminals see the PATH just written. Its name is nobody else's.
        $Notice = "RAGON_PATH_CHANGED_" + [Guid]::NewGuid().ToString("N")
        [Environment]::SetEnvironmentVariable($Notice, "1", "User")
        [Environment]::SetEnvironmentVariable($Notice, $null, "User")
        Say "Added $InstallDir to your PATH (new terminals see it)."
    }
    $Key.Close()
    if (-not (($env:Path -split ";") -contains $InstallDir)) { $env:Path = "$env:Path;$InstallDir" }
}

# -- the sandbox, the firewall and the audit: one Administrator prompt ------------------------
#
# Codex's Windows sandbox runs commands as two local accounts that only an administrator can
# create; the offline one is what takes a command's network away at /airgapped on. One elevation
# sets them up for this user, lets ragon hear node announcements (mDNS, UDP 5353) on Private and
# Domain networks, and runs the egress audit once (section 7.1, 10.2, 14 of the spec). Declining
# leaves a working client whose commands run without a sandbox; ragon says so at every start.
#
# The firewall rules are machine-wide, so there is one per program path, named after it:
# "Ragon-mDNS-" and the first 8 hex digits of the SHA-256 of the full path, lowercased, in
# UTF-8 (section 16.4; `ragon uninstall` names and removes them the same way). An install removes
# only the rules whose program is in its own folders, so another user's install keeps its rules.

# Whether Codex's elevated sandbox is set up for a CODEX_HOME, read as Codex reads it
# (sandbox_setup_is_complete in codex-rs/windows-sandbox-rs): its setup marker and its accounts
# file, both at our setup version (SETUP_VERSION in windows-sandbox-rs/src/setup.rs, patch 0071).
$SandboxSetupVersion = 1005
function Test-SandboxSetUp([string]$CodexDir) {
    foreach ($File in @(".sandbox\setup_marker.json", ".sandbox-secrets\sandbox_users.json")) {
        try {
            $Version = (Get-Content -Raw -Path (Join-Path $CodexDir $File) -ErrorAction Stop | ConvertFrom-Json).version
        } catch {
            return $false
        }
        if ($Version -ne $SandboxSetupVersion) { return $false }
    }
    return $true
}

# The Administrator step. Its text is this constant, and it goes with the call: a file could be changed
# while the prompt is open.
$RaisedStep = @'
$ErrorActionPreference = "Continue"
# Ragon's programs write UTF-8; Windows PowerShell reads them in the console's code page. Without a console
# the page cannot be set, and the step goes on.
try { [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false) } catch { }
# Modules, programs and temporary files: from the system and this step's own folder, never the user's.
$env:PSModulePath = Join-Path $PSHOME "Modules"
$env:Path = [Environment]::GetEnvironmentVariable("Path", "Machine")
$Values = ConvertFrom-Json ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('@VALUES@')))
if ($Values.Id -notmatch "^[0-9a-f]{32}$") { exit 1 }
$Parent = Join-Path ([Environment]::GetFolderPath("ProgramFiles")) "Ragon Setup"
$Folder = Join-Path $Parent $Values.Id
# SYSTEM and Administrators write, users read (the log), nothing is inherited.
$Acl = New-Object Security.AccessControl.DirectorySecurity
$Acl.SetAccessRuleProtection($true, $false)
$Acl.SetOwner((New-Object Security.Principal.SecurityIdentifier("S-1-5-32-544")))
# S-1-3-4 (owner rights): the account that agreed owns what it makes here, and gets no more by that.
foreach ($Entry in @(@("S-1-5-18", "FullControl"), @("S-1-5-32-544", "FullControl"), @("S-1-5-32-545", "ReadAndExecute"), @("S-1-3-4", "ReadAndExecute"))) {
    $Sid = New-Object Security.Principal.SecurityIdentifier($Entry[0])
    $Acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($Sid, $Entry[1], "ContainerInherit,ObjectInherit", "None", "Allow")))
}
# Whether a folder is as the step makes it: itself no link, SYSTEM's or Administrators', and nobody else
# has more than read and execute (0x1200A9). One that cannot be read is not. Only steps make folders of
# this name, so one that is different is somebody else's: it is not listed, cleaned or taken over.
function Closed([string]$Path) {
    try {
        $Item = Get-Item -Force -LiteralPath $Path -ErrorAction Stop
        if (-not $Item.PSIsContainer -or ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
        $Kind = [Security.Principal.SecurityIdentifier]
        $List = Get-Acl -LiteralPath $Path -ErrorAction Stop
        $Admins = @("S-1-5-18", "S-1-5-32-544")
        if (-not $List.AreAccessRulesProtected -or $Admins -notcontains $List.GetOwner($Kind).Value) { return $false }
        $Rules = @($List.GetAccessRules($true, $true, $Kind))
        foreach ($Rule in $Rules) {
            if ($Admins -contains $Rule.IdentityReference.Value) { continue }
            if ("$($Rule.AccessControlType)" -ne "Allow" -or ([int]$Rule.FileSystemRights -band -bnot 0x1200A9)) { return $false }
        }
        return $Rules.Count -gt 0
    } catch { return $false }
}
# Made closed in one call when it is not there. Exit code 5: install.ps1 says that it cannot be trusted.
try { [IO.Directory]::CreateDirectory($Parent, $Acl) | Out-Null } catch { exit 5 }
if (-not (Closed $Parent)) { exit 5 }
if (Test-Path -LiteralPath $Folder) { exit 1 }
# What earlier steps left: their logs, and a program that was still running.
Get-ChildItem -LiteralPath $Parent -Directory -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match "^[0-9a-f]{32}$" -and $_.CreationTime -lt (Get-Date).AddHours(-1) } |
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
try { [IO.Directory]::CreateDirectory($Folder, $Acl) | Out-Null } catch { exit 1 }
if (-not (Closed $Folder)) { exit 5 }
$Log = Join-Path $Folder "step.log"
function Note([string]$Text) { Add-Content -LiteralPath $Log -Value $Text -Encoding UTF8 }
$Bin = Join-Path $Folder "bin"
$env:TEMP = $env:TMP = Join-Path $Folder "temp"
New-Item -ItemType Directory -Path $Bin, $env:TEMP | Out-Null
# The release's programs, copied here and compared here: only these copies are run. When one differs, is
# gone or has no sum, nothing is run and the firewall stays as it is.
$Programs = @($Values.Programs | Where-Object { $_ } | ForEach-Object { $_.PSObject.Properties })
$Same = @($Programs | Where-Object { $_.Name -eq "ragon.exe" }).Count -eq 1
if (-not $Same) { Note "changed=ragon.exe" }
foreach ($Program in $Programs) {
    $Name = $Program.Name
    if ($Name -notmatch "^[a-z0-9-]+\.exe$") { exit 1 }
    $Copy = Join-Path $Bin $Name
    Copy-Item -LiteralPath (Join-Path $Values.InstallDir $Name) -Destination $Copy -ErrorAction SilentlyContinue
    $Sum = (Get-FileHash -Algorithm SHA256 -LiteralPath $Copy -ErrorAction SilentlyContinue).Hash
    if ("$($Program.Value)" -notmatch "^[0-9a-f]{64}$" -or $Sum -ne $Program.Value) { $Same = $false; Note "changed=$Name" }
}
$Ragon = Join-Path $Bin "ragon.exe"
# The rule of one program (section 16.4): the first 8 hex digits of the SHA-256 of its full path,
# lowercased, in UTF-8.
function RuleName([string]$Program) {
    $Sha = [Security.Cryptography.SHA256]::Create()
    try { $Hash = $Sha.ComputeHash([Text.Encoding]::UTF8.GetBytes($Program.ToLowerInvariant())) } finally { $Sha.Dispose() }
    return "Ragon-mDNS-" + (($Hash[0..3] | ForEach-Object { $_.ToString("x2") }) -join "")
}
if ($Same) {
    & $Ragon sandbox setup --elevated --user $Values.User --codex-home $Values.CodexHome 2>&1 | ForEach-Object { Note "$_" }
    Note "sandbox-setup-exit=$LASTEXITCODE"
    try {
        # Only this install's rules go: those whose program is in its folders, whatever their name; a
        # rule that points at another user's install stays.
        $Mine = @($Values.InstallDir, $Values.AppDir) | Where-Object { $_ } | ForEach-Object { $_.TrimEnd("\") + "\" }
        Get-NetFirewallRule | Where-Object { $_.Name -like "Ragon-mDNS-*" } | ForEach-Object {
            $Program = [string]($_ | Get-NetFirewallApplicationFilter).Program
            $Ours = $false
            foreach ($Dir in $Mine) { if ($Program.StartsWith($Dir, [StringComparison]::OrdinalIgnoreCase)) { $Ours = $true } }
            if ($Ours) { $_ | Remove-NetFirewallRule -ErrorAction Stop }
        }
        foreach ($Program in $Values.Rules) {
            New-NetFirewallRule -Name (RuleName $Program) -DisplayName "Ragon node discovery (mDNS, $Program)" -Direction Inbound -Action Allow -Protocol UDP -LocalPort 5353 -Program $Program -Profile Private, Domain -ErrorAction Stop | Out-Null
        }
        Note "firewall=ok"
    } catch {
        Note "firewall=failed: $($_.Exception.Message)"
    }
    # The audit as the user would run it: their CODEX_HOME (their primary), their home folder
    # (the configuration file), and their variables, never the administrator's.
    $env:CODEX_HOME = $Values.CodexHome
    if ($Values.UserHome) { $env:HOME = $Values.UserHome }
    foreach ($Pair in @(@("DREAMFERENCE_VLLM_HOST", $Values.VllmHost), @("DREAMFERENCE_CONFIG_PATH", $Values.ConfigPath))) {
        if ($Pair[1]) { Set-Item -Path "Env:$($Pair[0])" -Value $Pair[1] } else { Remove-Item -Path "Env:$($Pair[0])" -ErrorAction SilentlyContinue }
    }
    & $Ragon audit egress 2>&1 | ForEach-Object { Note "$_" }
    Note "audit-exit=$LASTEXITCODE"
}
# Only the log stays, for the installer to read; what still runs goes with the next step.
Remove-Item -Recurse -Force -LiteralPath $Bin, $env:TEMP -ErrorAction SilentlyContinue
'@

# The arguments with which PowerShell runs the step. The values are in its text as JSON in base64, which
# has no quote, so nothing in a path is ever read as PowerShell. A command line ends at 32767 characters
# (tests/test_install_ps1.py keeps the text below that).
function Get-RaisedStep($Values) {
    $Json = $Values | ConvertTo-Json -Compress
    $Packed = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Json))
    # Comments stay here: they only make the command line longer.
    $Lines = @($RaisedStep -split "`r?`n" | Where-Object { $_ -notmatch "^\s*#" })
    $Command = ($Lines -join "`n").Replace("@VALUES@", $Packed)
    return "-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand " + [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Command))
}

# Runs the step and gives its exit code; with -Prompt Windows asks for Administrator rights first. The
# tests start the step with this function too, so they start it as the installer does.
function Invoke-RaisedStep([string]$Shell, [string]$Arguments, [switch]$Prompt) {
    if ($Prompt) {
        return (Start-Process -FilePath $Shell -ArgumentList $Arguments -Verb RunAs -Wait -PassThru -WindowStyle Hidden).ExitCode
    }
    # In this session the step gets standard handles of its own, as it does behind the prompt: no input,
    # and pipes that only this function reads. With this session's, the step's progress went into an ssh
    # or PowerShell pipe that was no longer read, filled it, and neither the step nor the installer went on.
    $Start = New-Object Diagnostics.ProcessStartInfo($Shell, $Arguments)
    $Start.UseShellExecute = $false
    $Start.RedirectStandardInput = $true
    $Start.RedirectStandardOutput = $true
    $Start.RedirectStandardError = $true
    $Step = [Diagnostics.Process]::Start($Start)
    $Step.StandardInput.Close()
    # Read to the end, so that the step never waits for room; the step's log is what the installer reads.
    $null = $Step.StandardOutput.ReadToEndAsync(), $Step.StandardError.ReadToEndAsync()
    $Step.WaitForExit()
    return $Step.ExitCode
}

$Ragon = Join-Path $InstallDir "ragon.exe"
if ($NoSandbox) {
    Say ""
    Say "Skipped the Windows sandbox (-NoSandbox): commands will run without one."
} elseif (-not (Test-Path (Join-Path $InstallDir "codex-windows-sandbox-setup.exe"))) {
    Say ""
    Say "Release $Tag carries no sandbox setup for ${Target}: commands will run without a sandbox."
} else {
    # Named now, as the user who ran this: with an administrator's credentials typed over the
    # shoulder of a standard user, the elevated process runs as that administrator instead, with
    # the administrator's environment and profile. So everything that is this user's is decided
    # here and handed over: the account, CODEX_HOME, and what picks the node the audit judges (the
    # remembered node in CODEX_HOME, the configuration under the home folder, and the variables).
    # The account's own name: $env:USERDOMAIN is the workgroup over OpenSSH, and the sandbox's
    # setup then fails with 1332 (no mapping between account names and security IDs).
    $User = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    $CodexHome = if ($env:CODEX_HOME) { $env:CODEX_HOME } else { Join-Path $env:USERPROFILE ".ragon" }
    $UserHome = if ($env:HOME) { $env:HOME } else { $env:USERPROFILE }
    New-Item -ItemType Directory -Force -Path $CodexHome | Out-Null
    # The desktop app's installer (desktop/electron/windows/installer.nsi) is per user, without
    # administrator rights, so it cannot add firewall rules: the app's two programs get theirs here
    # whenever it is present, the copy this run installed above included.
    $AppDir = ""
    try {
        $AppDir = (Get-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Ragon" -Name InstallLocation -ErrorAction Stop).InstallLocation
    } catch { }
    if (-not $AppDir) { $AppDir = Join-Path $env:LOCALAPPDATA "Programs\Ragon\App" }
    $Programs = @($Ragon)
    if (Test-Path (Join-Path $AppDir "Ragon.exe")) {
        $Programs += Join-Path $AppDir "Ragon.exe"
        $Programs += Join-Path $AppDir "resources\ragon.exe"
    }
    # The step's folder: a new one under Program Files, where only administrators write. The step makes
    # it, copies the programs into it, compares them there with the sums of the checked download, and
    # leaves its log in it.
    $StepId = [Guid]::NewGuid().ToString("N")
    $Log = Join-Path ([Environment]::GetFolderPath("ProgramFiles")) "Ragon Setup\$StepId\step.log"
    $Values = [ordered]@{
        Id = $StepId; InstallDir = $InstallDir; AppDir = $AppDir; Programs = $NodeExpect.Binaries; Rules = $Programs
        User = $User; CodexHome = $CodexHome; UserHome = $UserHome
        VllmHost = $env:DREAMFERENCE_VLLM_HOST; ConfigPath = $env:DREAMFERENCE_CONFIG_PATH
    }
    # The system's own PowerShell: a name alone is looked up in folders and keys that the user can change.
    $Shell = Join-Path ([Environment]::SystemDirectory) "WindowsPowerShell\v1.0\powershell.exe"
    $Arguments = Get-RaisedStep $Values
    $Principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    $NoDesktop = $false
    $Exit = $null
    Say ""
    try {
        if ($Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            Say "Setting up the Windows sandbox and the firewall rule (already running as Administrator)..."
            $Exit = Invoke-RaisedStep $Shell $Arguments
        } elseif (-not [Environment]::UserInteractive) {
            # Over SSH, or from a service, the session has no desktop (session 0, a window station
            # that is not visible): Windows cannot show the Administrator prompt there, and the
            # attempt fails with "requires an interactive window station", which reads as a decline.
            $NoDesktop = $true
            Say "Skipped the Administrator step: this session (SSH, or a service) has no desktop to show the prompt on."
        } else {
            Say "Windows will ask once for Administrator rights: to set up the sandbox that runs the agent's"
            Say "commands, to let ragon find nodes on Private networks, and to run the egress audit."
            $Exit = Invoke-RaisedStep $Shell $Arguments -Prompt
        }
    } catch {
        Say "The Administrator prompt was declined or failed ($($_.Exception.Message))."
    }
    $Lines = @()
    if (Test-Path -LiteralPath $Log) { $Lines = @(Get-Content -LiteralPath $Log -Encoding UTF8) }
    if ($Exit -eq 5) {
        Say "The folder $(Split-Path -Parent (Split-Path -Parent $Log)) is not as this installer makes it: another account may"
        Say "change it, or its rights cannot be read. So nothing of this install was run as Administrator, and the"
        Say "firewall was left as it was. Look whose it is, and move it away. Then: Run install.ps1 again."
    }
    # Said whatever else holds: an earlier install's sandbox does not make the changed file right.
    $Changed = @($Lines -match "^changed=" | ForEach-Object { $_.Substring(8) })
    if ($Changed.Count -gt 0) {
        Say "$($Changed -join ', ') in $InstallDir is not the release's any more: something changed it after it was"
        Say "installed, so nothing of this install was run as Administrator. Find out what did that. Then: Run install.ps1 again."
    }
    if ($Lines -contains "sandbox-setup-exit=0") {
        Say "Windows sandbox: set up for $User."
        foreach ($Line in $Lines) {
            if ($Line -eq "sandbox-setup-exit=0") { break }
            if ($Line -match "^The sandbox accounts' new passwords were given to " -or
                $Line -match "Could not give the sandbox accounts' new passwords to ") {
                Say $Line
            }
        }
    } elseif (Test-SandboxSetUp $CodexHome) {
        # A reinstall: the setup of an earlier install is still in place, and still what Codex uses.
        Say "Windows sandbox: set up for $User (by an earlier install; still in place)."
    } else {
        Say "Windows sandbox: NOT set up. Commands will run without one, and /airgapped on is refused."
        foreach ($Line in $Lines) { if ($Line -notmatch "^(firewall|audit-exit|changed)=" -and $Line -notmatch "^sandbox-setup-exit=") { Say "  $Line" } }
        if ($NoDesktop) {
            Say "  The sandbox setup needs a desktop session. At this PC's screen, run install.ps1 again and accept"
            Say "  the Administrator prompt; or ask an administrator to run, in an Administrator terminal:"
            Say "    & `"$Ragon`" sandbox setup --elevated --user `"$User`" --codex-home `"$CodexHome`""
        }
    }
    if ($Lines -contains "firewall=ok") {
        Say "Firewall: ragon may hear node announcements (UDP 5353) on Private and Domain networks."
    } elseif ($Changed.Count -gt 0) {
        Say "Firewall: left as it was."
    } elseif ($Lines.Count -gt 0) {
        Say "Firewall: the mDNS rule was not added; discovery may find nothing (ragon login --primary <address> still works)."
    } elseif ($NoDesktop) {
        Say "Firewall: the mDNS rule needs the same Administrator step; until then ragon finds nodes by asking"
        Say "  (ragon node list), but does not hear their announcements."
    }
    $AuditExit = $Lines | Where-Object { $_ -match "^audit-exit=" } | Select-Object -First 1
    if ($AuditExit) {
        Say "Egress audit:"
        $InAudit = $false
        foreach ($Line in $Lines) {
            if ($Line -match "^firewall=") { $InAudit = $true; continue }
            if ($Line -match "^audit-exit=") { break }
            if ($InAudit) { Say "  $Line" }
        }
        if ($AuditExit -ne "audit-exit=0") {
            Say "  (Run it again once ragon uses a node: ragon audit egress, in an Administrator terminal; as another"
            Say "  administrator, set CODEX_HOME=$CodexHome in that terminal first, so it judges your node.)"
        }
    }
}

if ($NodeResumes) {
    Say ""
    $NodeKind = Invoke-NodeJoin $NodePaths.SshConsent $NodeTools.Ragon "" $NodeHooks.SshControl $NodeJoinFile (Join-Path $InstallDir "ragon.exe")
    Save-NodeInstallKind $NodeKindFile $NodeKind
    Say "The node was installed before and stays as it is."
} elseif ($Role -eq "node") {
    Say ""
    Say "Installing the node under $($NodePaths.Root) (state under $($NodePaths.State))"
    try {
        $Binaries = @($Ready | ForEach-Object { Join-Path $InstallDir "$_.exe" })
        if ($EngineArgs.Count -eq 0) { $EngineArgs = Get-DefaultEngineArgs $NodePaths.Models $Port }
        # Also after "Add to my cluster": that answer does not stand for the switch.
        [bool]$PairingV2 = Test-NodeSshConsentEnabled (Join-Path $InstallDir "ragon.exe")
        $NodeExpect.PluginMirror = $PluginMirrorInstalled
        $Healthy = Install-RagonNode $NodePaths $Tag $Binaries $NodeEngineZip $NodeTools $NodeHooks @() $EngineArgs $NodeSshdConfig $Port 60 $NodeExpect $NodeTrustedAlso $NodeWeb $PairingV2
    } finally {
        if ($NodeEngineZip) { Remove-Item -Force -LiteralPath $NodeEngineZip -ErrorAction SilentlyContinue }
        if ($NodeExpect.SidecarZip) { Remove-Item -Force -LiteralPath $NodeExpect.SidecarZip -ErrorAction SilentlyContinue }
    }
    # The node's own copy: the firewall opens TCP 3100 for it alone, and the ragon on this shell's
    # PATH is the per-user client copy (the machine PATH reaches only new shells, never with -NoPath).
    if (Test-Path -LiteralPath $NodePaths.Choice) { Say "A phone or browser on this network: & '$($NodeTools.Ragon)' web start --lan ($($NodePaths.Choice) says whether it may)." }
    if ($Healthy) { Say "The ragon-node service is running and healthy." }
    else {
        Say "The ragon-node service is installed but not healthy yet: ragon server status --name ragon-node"
        if (Test-Path (Join-Path $NodePaths.Models ".rollback\journal.json")) {
            Say "  The models the sidecar archive replaced are kept in $(Join-Path $NodePaths.Models '.rollback') until the node is healthy:"
            Say "  ragon sidecars commit-models --models $($NodePaths.Models) keeps the new ones, ragon sidecars rollback-models --models $($NodePaths.Models) puts the old ones back."
        }
    }
    Say "Weights: from a Linux node, ragon-admin node sync-model <this node> qwen3.8-27b-nvfp4-dflash2 copies them into $($NodePaths.Models) and restarts the engine on them."
    # The job account's password: the first pairing's ssh login asks for it once. Shown here only.
    if ($script:NodeJobPassword) {
        Say "Pairing: on the primary, run ragon-admin node add <node> --user $NodeJobAccount"
        Say "SSH asks once for the password of $NodeJobAccount on this PC:"
        Say "  $script:NodeJobPassword"
        Say "  It is shown only now and stored nowhere. A new one: net user $NodeJobAccount * (elevated)."
    } elseif (& $NodeHooks.UserExists $NodeJobAccount) {
        Say "Pairing: the account $NodeJobAccount was kept with its password; set a new one with net user $NodeJobAccount * (elevated) if you do not know it."
    }
    if ($NodeKind -eq "join") {
        Say ""
        $NodeKind = Invoke-NodeJoin $NodePaths.SshConsent $NodeTools.Ragon $script:NodeJobPassword $NodeHooks.SshControl $NodeJoinFile
    } elseif (-not $NodeKind) {
        Invoke-NodePairingRequest $PairingV2 $NodePaths.SshConsent $NodeTools.Ragon $script:NodeJobPassword $NodeHooks.SshControl
    }
    $script:NodeJobPassword = ""
    if ($NodeKind) {
        try { Save-NodeInstallKind $NodeKindFile $NodeKind }
        catch { Say "Could not save the answer in $NodeKindFile; the desktop app asks again." }
    }
    # C:\Ragon\bin stays on the machine PATH: the job account has no profile and its first pairing
    # login runs plain `ragon`. The machine PATH comes before the user's, so new shells here find
    # the node's copy, which refuses `ragon update`.
    Say "On this PC, ragon in a new shell is the node's copy ($($NodePaths.LinkBin)); update with the client's own:"
    Say "  & `"$InstallDir\ragon.exe`" update   (elevated; it updates the client and the node)"
    Say 'Power: for the node to return after a power loss, set "Restore on AC power loss" / "Power on after power failure" in the PC''s firmware; Ragon cannot set it.'
}

# A desktop app that could not be installed fails the install, as in install.sh: no "Done.", and an
# error once everything else is said and done.
$AppFailed = $AppResult -and $AppResult -notin "ok", "deferred"
Say ""
if ($AppFailed) { Say "Ragon $Tag is in $InstallDir." } else { Say "Done. Ragon $Tag is in $InstallDir." }
if ($AppResult -eq "ok") {
    Say "The desktop app is installed: open Ragon from the Start menu."
} elseif ($AppResult -eq "deferred") {
    Say "Desktop app update deferred. Close Ragon and rerun the installer."
} elseif ($AppResult) {
    Say "The desktop app was NOT installed ($AppResult). If Windows blocked it, Smart App Control is on."
}
Say ""
Say "PREVIEW: these Windows builds are not signed. If Windows blocks ragon.exe, Smart App Control"
Say "is on; turn it off in Windows Security > App & browser control > Smart App Control settings."
Say ""
Say "Next:"
if ($Role -eq "client") {
    Say "If a Ragon web server is still running, run 'ragon web stop', then 'ragon web start' with its original options."
}
Say "  ragon node list          # the Ragon nodes (DGX Spark or another GB10) on your network"
Say "  cd <your project>; ragon # start working; it finds the node by itself"
Say "  ragon login --primary <address> # if your network is marked Public and discovery finds nothing"

# Last: a yes restarts this PC, and everything above is done and said by then.
if ($Role -eq "node" -and -not $NodeResumes) {
    Say ""
    $SetupExit = Invoke-NodeSetup $NodeTools ([bool]$HostSetup) ([bool](& $NodeHooks.SshControl.CanAsk))
    # 4: something is missing that Ragon cannot set, and the report has named it. The node works without it.
    if ($HostSetup -and $SetupExit -notin 0, 4) { Fail "The node is installed, but not every setting of this PC was changed." }
}
if ($AppFailed) { Fail "Ragon is installed, but its desktop app is not." }
