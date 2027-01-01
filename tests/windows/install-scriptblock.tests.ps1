# The documented command executes downloaded installer text as a script block with arguments.
. (Join-Path $PSScriptRoot 'signed-release.ps1')

try {
    Open-StandIn
    Reset-Release
    $Text = [IO.File]::ReadAllText($Installer)
    $Messages = @(& ([scriptblock]::Create($Text)) -Role client -Version $Tag -Source $Release -NoApp -NoPath -NoSandbox 6>&1)
    $script:Output = $Messages -join "`n"
    Assert-True (Test-Said "Done. Ragon $Tag is in $env:RAGON_INSTALL_DIR.") 'the signed install reached its final message'
    foreach ($Name in 'ragon.exe', 'codex-code-mode-host.exe') {
        $Installed = Join-Path $env:RAGON_INSTALL_DIR $Name
        Assert-True ((Get-FileHash -LiteralPath $Installed).Hash -eq (Get-FileHash -LiteralPath $Program).Hash) "$Name matches the release"
    }
    Assert-True (@(Get-ChildItem -LiteralPath $ChildTemp -Filter 'ragon-install-*').Count -eq 0) 'the installer released and removed its downloads'

    # No arguments: the release API supplies the tag and the default client install reaches the end.
    Remove-Installed
    Remove-Item -LiteralPath $Setup
    New-SignedRelease
    Copy-Item -LiteralPath $Installer -Destination (Join-Path $Release "install.ps1")
    Start-ReleaseServer
    $Environment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
    $SavedPath = $Environment.GetValue("Path", $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    $SavedKind = if ($null -ne $SavedPath) { $Environment.GetValueKind("Path") }
    try {
        $Command = @'
$ErrorActionPreference = "Stop"
$Text = Invoke-RestMethod -UseBasicParsing "$env:RAGON_RELEASE_API/assets/install.ps1"
if ($Text -is [byte[]]) { $Text = [Text.Encoding]::UTF8.GetString($Text) }
$Text | Invoke-Expression
'@
        $Encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Command))
        $Shell = (Get-Process -Id $PID).Path
        $Messages = @(& $Shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand $Encoded 2>&1)
        $Code = $LASTEXITCODE
        $script:Output = $Messages -join "`n"
        Assert-Installed $Code
        Assert-True (Test-Said "Done. Ragon $Tag is in $env:RAGON_INSTALL_DIR.") 'the one-line command reached its final message'
        Assert-True (@(Get-Requests | Where-Object { $_ -match '/releases/latest ' }).Count -gt 0) 'the no-argument install requested the latest release'
    } finally {
        if ($null -eq $SavedPath) { $Environment.DeleteValue("Path", $false) }
        else { $Environment.SetValue("Path", $SavedPath, $SavedKind) }
        $Environment.Dispose()
    }
} finally {
    Close-StandIn
}
