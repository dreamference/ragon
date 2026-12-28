# est_minutes=3 needs=none platform=windows scope=platform-specific tools=npm.cmd
# covers: Windows packaged developer approval card and local card rendering. Mac runs the live sync-host checks.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '3802' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    Open-RunProtocol
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web')
    Push-Location (Join-Path $checkout 'desktop/ui')
    try {
        Install-Js 'ui-deps.log'
        $report = Join-Path $evidence 'cards.json'
        $selection = 'shows every field of a request|shows .* of a waiting approval'
        Invoke-Logged 'cards.log' npm.cmd @('test', '--', 'src/AppApproval.test.tsx', 'src/SyncedView.test.tsx',
            '-t', $selection,
            '--reporter=json', "--outputFile=$report")
        Assert-TestCount 'cards.json' 5 -Selection $selection
    } finally {
        Pop-Location
    }
    Use-PackagedApp
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        Write-PackagedApprovalFixture
        # The scripted request needs scope that a normal model shell call does not request.
        $standIn = Join-Path (Get-Location).Path 'e2e/stand-in.ts'
        $text = [IO.File]::ReadAllText($standIn)
        $command = 'command: "cargo test -p fetcher",'
        if ([regex]::Matches($text, [regex]::Escape($command)).Count -ne 1) {
            throw 'The command approval fixture has changed'
        }
        [IO.File]::WriteAllText($standIn, $text.Replace($command, @'
command: "cargo test -p fetcher", cwd: "C:/proof/project",
              networkApprovalContext: { host: "scope.example", protocol: "https" },
              additionalPermissions: { fileSystem: { write: ["C:/proof/output"] } },
'@))
        @'
import { expect, test } from "@playwright/test";
import { openApproval } from "./issue-packaged-approval";
import { received } from "./stand-in";

test("the packaged developer card shows the requested scope before approval", async () => {
  const { page, home, close } = await openApproval("Run the crate's tests with a rule.");
  try {
    const card = page.locator(".approval", { hasText: "cargo test -p fetcher" });
    for (const text of ["C:/proof/project", "scope.example (https)", "C:/proof/output"]) {
      await expect(card).toContainText(text);
    }
    await card.getByRole("button", { name: "Allow once", exact: true }).click();
    await expect.poll(() => received(home).find((frame) => frame.id === "approve-rule")?.result)
      .toEqual({ decision: "accept" });
  } finally {
    await close();
  }
});
'@ | Set-Content -Encoding utf8 -Path 'e2e/issue-3802.e2e.ts'
        Invoke-PackagedSpec 'issue-3802\.e2e\.ts$' 'packaged.json' 1
    } finally {
        Pop-Location
    }
}
