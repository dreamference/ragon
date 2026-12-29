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
} finally {
    Close-StandIn
}
