# est_minutes=4 needs=none platform=windows scope=platform-specific tools=npm.cmd
# covers: Windows packaged desktop Decline and source phone-page vectors. Live phone and packaged desktop on Linux are separate.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '4062' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    Open-RunProtocol
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web')
    # A real app-server won't emit malformed requests. Drive the packaged UI with
    # the existing scripted app-server and exercise the phone page's matching cases.
    Invoke-Logged 'phone.log' node.exe @((Join-Path $checkout 'ragon-rs/web/tests/phone_page.mjs'),
        (Join-Path $checkout 'ragon-rs/web/static/phone.js'))
    if (!(Select-String -Quiet '^ok$' (Join-Path $evidence 'phone.log'))) {
        throw 'The phone-page checks did not complete'
    }

    Push-Location (Join-Path $checkout 'desktop/ui')
    try {
        Install-Js 'ui-deps.log'
        $selection = 'card and the key give only an answer the request lists'
        $report = Join-Path $evidence 'desktop-card.json'
        Invoke-Logged 'desktop-card.log' npm.cmd @('test', '--', 'src/AppApproval.test.tsx', '-t', $selection,
            '--reporter=json', "--outputFile=$report")
        Assert-TestCount 'desktop-card.json' 2 -Selection $selection
    } finally {
        Pop-Location
    }

    Use-PackagedApp
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        Write-PackagedApprovalFixture
        @'
import { expect, test } from "@playwright/test";
import { openApproval } from "./issue-packaged-approval";
import { received } from "./stand-in";

for (const [prompt, id, command] of [
  ["Publish the crate with an unreadable answer.", "approve-unreadable", "cargo publish -p fetcher"],
  ["Clean the crate with places alike.", "approve-alike", "cargo clean -p fetcher"],
]) {
  test(prompt, async () => {
    const { page, home, close } = await openApproval(prompt);
    try {
      const card = page.locator(".approval", { hasText: command });
      const deny = card.getByRole("button", { name: "Deny", exact: true });
      await expect(deny).toBeEnabled();
      await expect(card.getByRole("button", { name: /allow|approve/i })).toHaveCount(0);
      await deny.click();
      await expect.poll(() => received(home).find((frame) => frame.id === id)?.result)
        .toEqual({ decision: "decline" });
    } finally {
      await close();
    }
  });
}
'@ | Set-Content -Encoding utf8 -Path 'e2e/issue-4062.e2e.ts'
        Invoke-PackagedSpec 'issue-4062\.e2e\.ts$' 'malformed.json' 2
    } finally {
        Pop-Location
    }
}
