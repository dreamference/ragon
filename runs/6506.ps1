# est_minutes=5 needs=none platform=windows scope=platform-specific tools=python3.11
# covers: The installed ragon.exe answers with a config.toml that has the read-only attribute, and leaves the file as it is.
# covers: Once the sandbox is set up, the launcher selects the elevated one, and a profile's own choice wins over that.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6506' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $kit = Require-Kit
    $ragon = @('bin', 'App/resources', 'desktop/App/resources', 'desktop/resources', 'resources', '.') |
        ForEach-Object { Join-Path $kit "$_/ragon.exe" } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$ragon) {
        # A kit that was not installed holds the launcher packed, as a release does.
        $packed = Join-Path $kit 'ragon-x86_64-pc-windows-msvc.gz'
        if (!(Test-Path -LiteralPath $packed -PathType Leaf)) { throw 'No ragon.exe in RUN_KIT' }
        $bin = New-Item -ItemType Directory -Path (Join-Path $fixture 'bin')
        $ragon = Join-Path $bin.FullName 'ragon.exe'
        $from = [IO.Compression.GZipStream]::new([IO.File]::OpenRead($packed), [IO.Compression.CompressionMode]::Decompress)
        $to = [IO.File]::Create($ragon)
        try { $from.CopyTo($to) } finally { $to.Dispose(); $from.Dispose() }
    }

    # A private home: no setting of this machine takes part.
    $userHome = (New-Item -ItemType Directory -Path (Join-Path $fixture 'home')).FullName
    $env:USERPROFILE = $userHome
    $env:HOME = $userHome
    $env:CODEX_HOME = (New-Item -ItemType Directory -Path (Join-Path $userHome '.ragon')).FullName
    $env:LOCALAPPDATA = (New-Item -ItemType Directory -Path (Join-Path $userHome 'Local')).FullName
    $env:APPDATA = (New-Item -ItemType Directory -Path (Join-Path $userHome 'Roaming')).FullName
    $project = (New-Item -ItemType Directory -Path (Join-Path $fixture 'project')).FullName
    $config = Join-Path $env:CODEX_HOME 'config.toml'
    [IO.File]::WriteAllText($config, "# User settings`nmodel_reasoning_effort = `"low`"`n")
    $before = (Get-FileHash -LiteralPath $config).Hash

    # A model server on loopback with one answer, which is in no other text of the run.
    $answer = 'fixture-answer-6506'
    $address = Join-Path $fixture 'address.txt'
    $server = Join-Path $fixture 'server.py'
    @'
import json
import os
import sys
import time

sys.path.insert(0, sys.argv[1])
import ragon_stand_in

content = [{"type": "output_text", "text": sys.argv[3]}]
message = {"type": "message", "id": "msg", "role": "assistant", "content": content}


def item(self, body):
    turn = json.loads(body.get("client_metadata", {}).get("x-codex-turn-metadata", "{}"))
    if turn.get("sandbox"):
        with open(sys.argv[4], "a", encoding="ascii") as out:
            out.write(turn["sandbox"] + "\n")
    return message


ragon_stand_in._Handler._item = item
with ragon_stand_in.StandInModel() as model:
    with open(sys.argv[2] + ".new", "w", encoding="ascii") as out:
        out.write(model.url)
    os.replace(sys.argv[2] + ".new", sys.argv[2])
    time.sleep(600)
'@ | Set-Content -Encoding ascii -LiteralPath $server
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    # The sandbox each turn names in its request.
    $sandboxes = Join-Path $fixture 'sandboxes.txt'
    $words = @($server, (Join-Path $source 'tests'), $address, $answer, $sandboxes) | ForEach-Object { "`"$_`"" }
    $model = Start-Process -FilePath $python -ArgumentList $words -PassThru -NoNewWindow `
        -RedirectStandardOutput (Join-Path $evidence 'server.out') -RedirectStandardError (Join-Path $evidence 'server.err')
    $nothing = Join-Path $fixture 'nothing.txt'
    [IO.File]::WriteAllText($nothing, '')

    # One whole `ragon exec`; what it said on the error stream.
    function Invoke-Session([string]$Name, [string[]]$Options = @()) {
        $out = Join-Path $evidence "$Name.out"
        $err = Join-Path $evidence "$Name.err"
        $session = Start-Process -FilePath $ragon -ArgumentList ($Options + @('exec', '--ephemeral', '--skip-git-repo-check', '-c', 'features.code_mode=false', 'hello')) `
            -WorkingDirectory $project -PassThru -NoNewWindow `
            -RedirectStandardInput $nothing -RedirectStandardOutput $out -RedirectStandardError $err
        # Windows PowerShell 5.1 keeps the exit code only of a process whose handle was read.
        [void]$session.Handle
        if (!$session.WaitForExit(120000)) {
            $session.Kill()
            throw "${Name}: no end after 120 s"
        }
        $session.WaitForExit()
        $said = [IO.File]::ReadAllText($err)
        if ($session.ExitCode -ne 0) { throw "${Name}: ragon exec exited $($session.ExitCode): $said" }
        if (![IO.File]::ReadAllText($out).Contains($answer)) { throw "${Name}: no answer from the model server: $said" }
        Write-Host "ok: $Name answered"
        $said
    }

    # The sandbox the commands of such a session would run in.
    function Get-Sandbox([string]$Name, [string[]]$Options = @()) {
        [IO.File]::WriteAllText($sandboxes, '')
        [void](Invoke-Session $Name $Options)
        $named = @([IO.File]::ReadAllLines($sandboxes) | Select-Object -Unique)
        if ($named.Count -ne 1) { throw "${Name}: expected one sandbox, got '$($named -join ', ')'" }
        Write-Host "${Name}: $($named[0])"
        $named[0]
    }

    try {
        for ($i = 0; !(Test-Path -LiteralPath $address); $i++) {
            if ($model.HasExited -or $i -ge 100) { throw 'The stand-in model server did not start' }
            Start-Sleep -Milliseconds 200
        }
        $env:DREAMFERENCE_VLLM_HOST = [IO.File]::ReadAllText($address)

        Set-ItemProperty -LiteralPath $config -Name IsReadOnly -Value $true
        $said = Invoke-Session 'read-only'
        if (!$said.Contains("Ragon's settings hold for this run only")) { throw "read-only: the start does not say so: $said" }
        if ((Get-FileHash -LiteralPath $config).Hash -cne $before) { throw 'read-only: config.toml was changed' }
        if (!(Get-Item -LiteralPath $config).IsReadOnly) { throw 'read-only: config.toml lost its attribute' }

        # The control: the same file without the attribute is brought up to date.
        Set-ItemProperty -LiteralPath $config -Name IsReadOnly -Value $false
        $said = Invoke-Session 'writable'
        if ($said.Contains('for this run only')) { throw "writable: the file was not written: $said" }
        if ((Get-FileHash -LiteralPath $config).Hash -ceq $before) { throw 'writable: config.toml was not brought up to date' }

        # Use the SETUP_VERSION declaration that the launcher build applies to windows-sandbox-rs.
        $setupSource = Join-Path $env:RUN_REPO 'codex-patches/0071-sandbox-loopback.patch'
        $declaration = @(Select-String -LiteralPath $setupSource -CaseSensitive -Pattern '^\+pub const SETUP_VERSION: u32 = ([0-9]+);$')
        if ($declaration.Count -ne 1) { throw 'Expected one SETUP_VERSION declaration in the launcher source patch' }
        $setupVersion = [uint32]$declaration[0].Matches[0].Groups[1].Value

        # A home whose sandbox is set up, as sandbox_setup_is_complete reads it. The
        # accounts are stand-ins: no session here runs a command.
        $account = { param($name) @{ username = $name; password = '' } }
        $setup = @{
            '.sandbox/setup_marker.json' = @{
                version = $setupVersion; offline_username = 'stand-in-offline'; online_username = 'stand-in-online'
            }
            '.sandbox-secrets/sandbox_users.json' = @{
                version = $setupVersion; offline = (& $account 'stand-in-offline'); online = (& $account 'stand-in-online')
            }
        }
        foreach ($name in $setup.Keys) {
            $file = Join-Path $env:CODEX_HOME $name
            [void](New-Item -ItemType Directory -Force -Path (Split-Path -Parent $file))
            [IO.File]::WriteAllText($file, (ConvertTo-Json $setup[$name]))
        }
        [IO.File]::WriteAllText((Join-Path $env:CODEX_HOME 'work.config.toml'), "[windows]`nsandbox = `"unelevated`"`n")
        [IO.File]::WriteAllText($config, "# User settings`nmodel_reasoning_effort = `"low`"`n")
        foreach ($readOnly in $true, $false) {
            $kind = if ($readOnly) { 'read-only' } else { 'writable' }
            Set-ItemProperty -LiteralPath $config -Name IsReadOnly -Value $readOnly
            $sandbox = Get-Sandbox "$kind-set-up"
            if ($sandbox -cne 'windows_elevated') { throw "${kind}: the sandbox that is set up is not selected: $sandbox" }
            $sandbox = Get-Sandbox "$kind-profile" @('-p', 'work')
            if ($sandbox -cne 'windows_sandbox') { throw "${kind}: the profile's own sandbox is not used: $sandbox" }
            if ($readOnly -and (Get-FileHash -LiteralPath $config).Hash -cne $before) { throw 'set-up: config.toml was changed' }
            if ($readOnly -and !(Get-Item -LiteralPath $config).IsReadOnly) { throw 'set-up: config.toml lost its attribute' }
        }
    } finally {
        if (!$model.HasExited) { $model.Kill() }
    }
}
