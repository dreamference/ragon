# est_minutes=12 needs=screen,two-nodes,model platform=windows scope=platform-specific tools=npm.cmd
# covers: W19 packaged node-pieces against a serving Windows node with a disposable gate account.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
# Without the serving node, its paired client and the account there is nothing to judge: no receipt.
foreach ($key in @('RAGON_GATE_E7_DIR', 'RAGON_GATE_NODE', 'RAGON_GATE_NODE_MODEL', 'RAGON_GATE_VERSION', 'RAGON_RUN_PAIRED_HOME')) {
    if (![Environment]::GetEnvironmentVariable($key)) {
        Write-Output "No verdict: the fixture gives no $key"
        exit 75
    }
}
Invoke-IssueRun '984' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=screen,two-nodes,model' {
    Open-RunProtocol
    Use-PackagedApp
    $checkout = Copy-RunSource @('desktop/electron')
    $env:RAGON_GATE_PIECES = '1'
    $env:RAGON_GATE_RESULT = Join-Path $fixture 'node-pieces.json'
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        # Playwright launches with a fresh home. Copy only the disposable client's pairing files.
        $spec = 'e2e/node-pieces.e2e.ts'
        $original = Get-Content -LiteralPath $spec -Raw
        $anchor = 'app = await launchOverCdp(exe, { RAGON_NODE: node }, 60_000, welcomed);'
        if (!$original.Contains($anchor)) { throw 'W19 fixture entry point changed' }
        $replacement = @'
app = await launchOverCdp(exe, { RAGON_NODE: node }, 60_000, home => {
        welcomed(home);
        const paired = process.env.RAGON_RUN_PAIRED_HOME!;
        for (const relative of [".ragon/node.json", ".ragon/nodes", ".config/dreamference/primary-jwt.pub.pem"]) {
          const source = fixturePath.join(paired, relative);
          const target = fixturePath.join(home, relative);
          if (!fixtureFs.existsSync(source) && relative.endsWith(".pem")) continue;
          fixtureFs.mkdirSync(fixturePath.dirname(target), { recursive: true });
          fixtureFs.cpSync(source, target, { recursive: true, dereference: true });
        }
      });
'@
        $imports = @'
import fixtureFs from "node:fs";
import fixturePath from "node:path";
'@
        Set-Content -LiteralPath $spec -Value ($imports + [Environment]::NewLine + $original.Replace($anchor, $replacement))
        Invoke-PackagedSpec 'node-pieces\.e2e\.ts$' 'playwright.json' 1
        $result = Get-Content -LiteralPath $env:RAGON_GATE_RESULT -Raw | ConvertFrom-Json
        $names = @('version', 'debug port', 'sign in', 'node in use and serving', 'sign out')
        if ($result.assertions.Count -ne $names.Count) { throw 'Expected five W19 assertions' }
        foreach ($name in $names) {
            $matching = @($result.assertions | Where-Object { $_.name -ceq $name -and $_.ok -eq $true })
            if ($matching.Count -ne 1) { throw "Missing successful W19 assertion $name" }
        }
        $names | Set-Content -LiteralPath (Join-Path $evidence 'w19-assertions.txt')
    } finally {
        Pop-Location
    }
}
