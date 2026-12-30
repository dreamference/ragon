# Exercise the exact replay graders without a Windows service or an installed product.
param([ValidateSet('5043','5007','4785','syntax')][string]$Issue, [switch]$Wrong)

. (Join-Path $PSScriptRoot 'windows-replay.ps1')

switch ($Issue) {
    'syntax' {
        foreach ($script in @('windows-replay.ps1','5043.ps1','5007.ps1','4785.ps1','4972.ps1','test_windows_replay.ps1')) {
            $tokens = $null
            $errors = $null
            $ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot $script), [ref]$tokens, [ref]$errors)
            if ($errors.Count) { throw "$script has parse errors: $errors" }
            $forbidden = @($ast.FindAll({
                param($node)
                $node -is [Management.Automation.Language.CommandAst] -and
                    $node.GetCommandName() -in @('Invoke-Expression','Stop-Process','Stop-Computer','Restart-Computer')
            }, $true))
            if ($forbidden.Count) { throw "$script uses an unsafe process or evaluation command" }
            Write-Output "Syntax and command checks passed for $script"
        }
    }
    '5043' {
        Assert-ReplayVersion '0.9.11.1' 'ragon 0.9.11+1'
        $original = [byte[]]@(0,128,255)
        $notes = [byte[]]@(255,37,0)
        $actualNotes = if ($Wrong) { [byte[]]@(255,37,1) } else { $notes.Clone() }
        Assert-ReplayBytes $original $original.Clone() 'Document'
        Assert-ReplayBytes $notes $actualNotes 'NTFS named stream'
        Write-Output 'Both Desk byte comparisons passed'
    }
    '5007' {
        $pageLog = if ($Wrong) { 'RESULT green: 23 rows' } else { 'RESULT green: 25 rows' }
        Assert-PageReplay 'All 109 node process checks passed.' $pageLog
        Write-Output 'Installer process and complete native page receipts passed'
    }
    '4785' {
        $first = @{ ready = $true; backend = 'vulkan'; markerBefore = $false; marker = $true; answered = $false; running = $false }
        $next = @{ ready = $true; backend = 'cpu'; markerBefore = $true; marker = $true; answered = $true; running = $true }
        if ($Wrong) { $next.backend = 'vulkan' }
        Assert-VoiceReplay $first $next
        Write-Output 'Same-directory CPU restart receipt passed'
    }
}
