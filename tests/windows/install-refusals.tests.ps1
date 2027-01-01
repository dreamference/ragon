# What install.ps1 refuses and what its parameters leave alone (tracker #1018, #1019, #1020): the real
# script, in a Windows PowerShell 5.1 of its own, against a signed stand-in release
# (signed-release.ps1). Every refusal must leave nothing installed, and the same release untouched
# must install, or the refusals prove nothing.
#
# The user's PATH is the one thing changed outside the temporary folder; it is put back at the end.
. (Join-Path $PSScriptRoot "signed-release.ps1")
$EnvKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
$NoExpand = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
$HadPath = $EnvKey.GetValueNames() -contains "Path"
$SavedPath = $EnvKey.GetValue("Path", $null, $NoExpand)
$SavedKind = if ($HadPath) { $EnvKey.GetValueKind("Path") } else { $null }

function Assert-UserPath([string]$Value, [string]$What) {
    $Now = [string]$EnvKey.GetValue("Path", "", $NoExpand)
    Assert-True ($Now -ceq $Value) "$What (got $Now)"
    $Kind = $EnvKey.GetValueKind("Path")
    Assert-True ($Kind -eq [Microsoft.Win32.RegistryValueKind]::ExpandString) "the PATH value is still REG_EXPAND_SZ (got $Kind)"
}

try {
    Open-StandIn
    Start-ReleaseServer
    $Sums = Join-Path $Release "SHA256SUMS"
    $Signature = Join-Path $Release "SHA256SUMS.sig"

    # -- what a download may not be (#693) -------------------------------------------------------

    Write-Host "The latest release, unsigned"
    Reset-Release
    Remove-Item -LiteralPath $Signature
    Assert-Refused (Invoke-Install "-NoPath") "ERROR: the latest release ($Tag) is not signed (it has no SHA256SUMS.sig); nothing was installed."

    Write-Host "The latest release, its programs and their checksums swapped after it was signed"
    Reset-Release
    Set-ClientAssets $Damaged
    Assert-Refused (Invoke-Install "-NoPath") "ERROR: $SumsName does not match its checksum in SHA256SUMS; nothing was installed."

    Write-Host "The latest release, untouched"
    Reset-Release
    Assert-Installed (Invoke-Install "-NoPath")
    Assert-SetupRan
    Remove-Installed

    # -- what the parameters do (#696) -----------------------------------------------------------

    Write-Host "-NoPath leaves the user's PATH alone; without it the folder is added"
    $Fresh = "%USERPROFILE%\AppData\Local\Microsoft\WindowsApps"
    $EnvKey.SetValue("Path", $Fresh, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    Assert-Installed (Invoke-Install "-NoApp -NoPath")
    Assert-UserPath $Fresh "the user's PATH is as it was"
    Assert-Installed (Invoke-Install "-NoApp")
    Assert-UserPath "$Fresh;$env:RAGON_INSTALL_DIR" "the install folder is on the user's PATH"
    Remove-Installed

    Write-Host "-NoApp neither fetches nor runs the Setup exe"
    $Seen = (Get-Requests).Count
    Assert-Installed (Invoke-Install "-NoPath -NoApp")
    $Asked = @(Get-Requests | Select-Object -Skip $Seen)
    Assert-True (@($Asked -match "/assets/ragon-$Target\.gz ").Count -eq 1) "the server logged the client's download"
    Assert-True (@($Asked -match "Ragon-Setup").Count -eq 0) "the server was never asked for the Setup exe"
    Assert-True (-not (Test-Path -LiteralPath $Ran)) "the Setup exe was not run"
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $Prefix "desktop-app"))) "no app is recorded"
    Remove-Installed

    foreach ($Switch in @("-Uninstall", "-RemoveData")) {
        Write-Host "$Switch without -Role node"
        $Seen = (Get-Requests).Count
        Assert-Refused (Invoke-Install "-NoPath $Switch") "ERROR: -Uninstall, -RemoveData and -UndoSsh belong to -Role node."
        Assert-True ((Get-Requests).Count -eq $Seen) "the server was not asked for anything"
    }

    Write-Host "Windows 10 (a copy of the installer that sees build 19045)"
    $Text = [IO.File]::ReadAllText($Installer)
    $Real = '$Build = [Environment]::OSVersion.Version.Build'
    Assert-True (($Text.Split("`n") | Where-Object { $_.Trim() -ceq $Real }).Count -eq 1) "install.ps1 reads the build in one place"
    $Windows10 = Join-Path $Keys "install-19045.ps1"
    [IO.File]::WriteAllText($Windows10, $Text.Replace($Real, '$Build = 19045'))
    Assert-Refused (Invoke-Install "-NoPath" $Windows10) "ERROR: Ragon needs Windows 11 (build 22000 or later); this is build 19045."

    # -- a node whose "Add to my cluster" was stopped (#1572) --------------------------------------

    # The node role is x86_64 only. The node is a folder that looks installed, everything it touches
    # is under $Temp, and SSH_CONNECTION stands for "nobody to ask", on every machine alike.
    if ($Machine -ne "ARM64") {
        $NodeHome = Join-Path $Temp "home"
        $NodeFiles = Join-Path $Prefix "Ragon"
        $Joining = Join-Path $NodeHome ".config\dreamference\joins-cluster"
        $Kind = Join-Path $NodeHome ".config\dreamference\install-kind"
        $Consent = Join-Path $NodeFiles "node-ssh-consent"
        $NodeEnv = @{
            RAGON_NODE_PROGRAM_FILES = $Prefix; RAGON_NODE_PROGRAM_DATA = (Join-Path $Temp "data")
            RAGON_NODE_LINK_ROOT = (Join-Path $Temp "link"); USERPROFILE = $NodeHome; SSH_CONNECTION = "stand-in"
        }
        $NodeSaved = @{}
        foreach ($Name in @($NodeEnv.Keys)) {
            $NodeSaved[$Name] = [Environment]::GetEnvironmentVariable($Name)
            [Environment]::SetEnvironmentVariable($Name, $NodeEnv[$Name])
        }
        try {
            Remove-Installed
            New-Item -ItemType Directory -Force -Path (Join-Path $NodeFiles "current\bin"), (Split-Path -Parent $Joining) | Out-Null
            Copy-Item -LiteralPath $Program -Destination (Join-Path $NodeFiles "current\bin\ragon.exe")
            foreach ($File in @($Consent, (Join-Path $NodeFiles "node-install"), $Joining)) { [IO.File]::WriteAllText($File, "kept`n") }
            # The node's own files: the client beside them is this release's.
            function Get-NodeFiles { $Prefix = $NodeFiles; Get-Installed }
            $Node = Get-NodeFiles
            # The node role needs the release's fit check: a stand-in that calls every PC a full node.
            Reset-Release
            $Fit = Join-Path $Release "fit.ps1"
            [IO.File]::WriteAllText($Fit, "param([switch]`$Json)`n'{`"schema`":1,`"facts`":{`"chip`":`"stand-in`",`"memory_gb`":128},`"reason_key`":`"stand-in`",`"disk_short_gb`":0,`"tier`":`"full`"}'`nexit 0`n")
            New-SignedRelease

            Write-Host "A stopped 'Add to my cluster' goes on when the install is run again"
            $Code = Invoke-Install "-Role node -NoPath"
            Assert-True ($Code -eq 0) "install.ps1 exits 0 (got $Code)"
            Assert-True (Test-Said 'Going on with "Add to my cluster", as answered before') "it goes on with the answer"
            Assert-True (Test-Said "it is not paired. To ask again: runas /user:RagonJob") "it goes on with the pairing request"
            Assert-True (Test-Said "The node was installed before and stays as it is.") "it says that the node stays"
            Assert-True ((Get-NodeFiles) -ceq $Node) "the node was not changed"
            # The node's own ragon.exe cannot say whether pairing is on (tracker #385).
            Assert-Installed $Code
            Assert-True (Test-Path -LiteralPath $Joining) "not paired yet: the next run goes on too"
            Assert-True ([IO.File]::ReadAllText($Kind) -ceq "join`n") "the desktop app finds the answer"

            Write-Host "The same with pairing switched off: nothing is asked for, and the answer stays"
            Remove-Item -Recurse -Force -LiteralPath (Join-Path $Prefix "bin")
            $env:RAGON_TEST_PAIRING = "false"
            try { $Code = Invoke-Install "-Role node -NoPath" } finally { $env:RAGON_TEST_PAIRING = $null }
            Assert-Installed $Code
            Assert-True (Test-Said "Not paired yet: node pairing is off in") "it says that pairing is off"
            Assert-True (-not (Test-Said "To ask again")) "it names no request"
            Assert-True ((Get-NodeFiles) -ceq $Node -and (Test-Path -LiteralPath $Joining)) "the node and the answer stay"

            Write-Host "An installed node with nothing to go on with is still refused"
            $Installed = "ERROR: the node cannot be installed: a node is already installed in $NodeFiles"
            Remove-Item -LiteralPath $Joining
            $Before = Get-Installed
            Assert-Refused (Invoke-Install "-Role node -NoPath") $Installed $Before
            [IO.File]::WriteAllText($Joining, "join`n")
            Remove-Item -LiteralPath $Consent
            $Before = Get-Installed
            Assert-Refused (Invoke-Install "-Role node -NoPath") $Installed $Before

            # -- a node release with a bad engine or sidecar archive (#691) ------------------------

            # Every release here lists plugins-mirror.tar.zst in its signed sums and does not carry it.
            # install.ps1 looks at that after the node's archives and before it places anything, so a
            # check that lets a bad archive through ends there, and no node is made on this machine.
            Remove-Installed
            Remove-Item -LiteralPath $Joining
            $Mirror = Join-Path $Release "plugins-mirror.tar.zst"
            $Engine = Join-Path $Release "ragon-engine-9.9.9-windows-gfx1151.zip"
            $Sidecars = Join-Path $Release "ragon-sidecars-9.9.9-windows-x86_64.zip"
            $EngineName = Split-Path -Leaf $Engine
            $SidecarsName = Split-Path -Leaf $Sidecars
            $PastTheArchives = "ERROR: SHA256SUMS lists plugins-mirror.tar.zst, but release $Tag does not carry it; nothing was installed."

            function Set-Zip([string]$Path, [string]$Entry, [string]$Text) {
                Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
                Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
                $Zip = [IO.Compression.ZipFile]::Open($Path, [IO.Compression.ZipArchiveMode]::Create)
                try {
                    $Writer = New-Object IO.StreamWriter($Zip.CreateEntry($Entry).Open())
                    try { $Writer.Write($Text) } finally { $Writer.Dispose() }
                } finally { $Zip.Dispose() }
            }

            # The good release, after $Change was made to it; signed after the change.
            function Reset-NodeRelease([scriptblock]$Change = {}) {
                Set-Zip $Engine "ragon-serve.exe" "engine"
                Set-Zip $Sidecars "sidecars.txt" "sidecars"
                [IO.File]::WriteAllText($Mirror, "mirror")
                & $Change
                Reset-Release
                Remove-Item -LiteralPath $Mirror
            }

            function Assert-NodeRefused([string]$Message, [string]$Arguments = "") {
                $Code = Invoke-Install "-Role node -NoPath -NoApp $Arguments"
                # install.ps1 leaves the archives it had already checked in TEMP (tracker #2263).
                Get-ChildItem -LiteralPath $ChildTemp -Force | Where-Object { $_.Name -match "^ragon-(engine|sidecars)-[0-9a-f]{32}\.zip$" } | Remove-Item -Force
                Assert-Refused $Code $Message
                foreach ($Name in @("RAGON_NODE_PROGRAM_DATA", "RAGON_NODE_LINK_ROOT")) {
                    Assert-True (-not (Test-Path -LiteralPath $NodeEnv[$Name])) "$Name was not made"
                }
            }

            Write-Host "A node release with good archives gets past their checks"
            Reset-NodeRelease
            Assert-NodeRefused $PastTheArchives

            Write-Host "The node's engine, swapped after the release was signed"
            Reset-NodeRelease
            Set-Zip $Engine "ragon-serve.exe" "another engine"
            Assert-NodeRefused "ERROR: $EngineName does not match its checksum in SHA256SUMS; nothing was installed."

            Write-Host "The node's sidecars, swapped after the release was signed"
            Reset-NodeRelease
            Set-Zip $Sidecars "sidecars.txt" "other sidecars"
            Assert-NodeRefused "ERROR: $SidecarsName does not match its checksum in SHA256SUMS; nothing was installed."

            Write-Host "No engine in the release"
            Reset-NodeRelease { Remove-Item -LiteralPath $Engine }
            Assert-NodeRefused "ERROR: release $Tag carries no $EngineName; nothing was installed."

            Write-Host "An engine and sidecars the signed sums do not name"
            Reset-NodeRelease { Remove-Item -LiteralPath $Engine }
            Set-Zip $Engine "ragon-serve.exe" "engine"
            Assert-NodeRefused "ERROR: SHA256SUMS has no checksum for $EngineName; nothing was installed."
            Reset-NodeRelease { Remove-Item -LiteralPath $Sidecars }
            Set-Zip $Sidecars "sidecars.txt" "sidecars"
            Assert-NodeRefused "ERROR: SHA256SUMS has no checksum for $SidecarsName; nothing was installed."

            Write-Host "Sidecars the signed sums name and the release does not carry"
            Reset-NodeRelease
            Remove-Item -LiteralPath $Sidecars
            Assert-NodeRefused "ERROR: SHA256SUMS lists $SidecarsName, but release $Tag does not carry it; nothing was installed."

            Write-Host "A signed engine zip that leaves its folder, or holds no engine"
            Reset-NodeRelease { Set-Zip $Engine "../ragon-serve.exe" "engine" }
            Assert-NodeRefused "ERROR: $EngineName has an entry outside its folder; nothing was installed."
            Reset-NodeRelease { Set-Zip $Engine "readme.txt" "no engine" }
            Assert-NodeRefused "ERROR: $EngineName has no ragon-serve.exe; nothing was installed."

            Write-Host "A release from before signing: its client may be installed, a node may not"
            Reset-NodeRelease
            Remove-Item -LiteralPath $Signature
            $NewTag = $Tag
            Stop-ReleaseServer
            try {
                $Tag = "v0.8.9"
                Start-ReleaseServer
                Assert-NodeRefused "ERROR: cannot install a Ragon node without a usable fit check (release $Tag has no signed fit.ps1)." "-Version $Tag"
            } finally {
                Stop-ReleaseServer
                $Tag = $NewTag
            }
            Start-ReleaseServer
        } finally {
            foreach ($Name in @($NodeSaved.Keys)) { [Environment]::SetEnvironmentVariable($Name, $NodeSaved[$Name]) }
            foreach ($Name in @("fit.ps1", "plugins-mirror.tar.zst", "ragon-engine-*.zip", "ragon-sidecars-*.zip")) {
                Remove-Item -Path (Join-Path $Release $Name) -Force -ErrorAction SilentlyContinue
            }
            Remove-Installed
        }
    }

    # -- -Source, with no server to ask (#695) ---------------------------------------------------

    Stop-ReleaseServer
    $Offline = "-Source `"$Release`" -Version $Tag -NoPath"

    Write-Host "-Source with a damaged archive"
    Reset-Release
    $Archive = Join-Path $Release "ragon-$Target.gz"
    [IO.File]::WriteAllBytes($Archive, [IO.File]::ReadAllBytes($Archive) + [byte[]](0x21))
    Assert-Refused (Invoke-Install $Offline) "ERROR: ragon-$Target.gz does not match its checksum; nothing was installed."

    Write-Host "-Source with SHA256SUMS changed after it was signed"
    Reset-Release
    [IO.File]::AppendAllText($Sums, ("0" * 64) + "  injected-after-signing.zip`n")
    Assert-Refused (Invoke-Install $Offline) "ERROR: release $Tag failed its signature check: SHA256SUMS is not signed by Ragon's release key"

    Write-Host "-Source without SHA256SUMS.sig"
    Reset-Release
    Remove-Item -LiteralPath $Signature
    Assert-Refused (Invoke-Install $Offline) "has no SHA256SUMS.sig; an offline install needs the release's signed checksums. Nothing was installed."

    Write-Host "-Source with the untouched release"
    Reset-Release
    Assert-Installed (Invoke-Install $Offline)
    Assert-SetupRan

    Write-Host "install.ps1 refusal and parameter checks passed."
} finally {
    if ($HadPath) { $EnvKey.SetValue("Path", $SavedPath, $SavedKind) } else { $EnvKey.DeleteValue("Path", $false) }
    $EnvKey.Close()
    Close-StandIn
}
