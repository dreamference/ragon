# The Administrator step of the real install.ps1 runs the release's programs and no others: a program
# that is changed after the step was put together, and before the step runs, is named and not run.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\raised-step.tests.ps1
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\raised-step.tests.ps1 -Prompt
#
# The first form needs a PowerShell that runs as Administrator. The second one needs one that does not:
# Windows asks each time, and the change is made before the question, so the time it stays open does
# not matter. The last line of a good run is "Raised step checks passed.".
#
# The programs are stand-ins that print what they are, so no sandbox account is made; the list of
# firewall rules is empty, so no rule is made or removed. Writes under a temporary folder and in the
# step's own folder ("Ragon Setup" under Program Files), and removes both; with -Prompt the second one
# stays, for only an administrator can remove it.
param([switch]$Prompt)
$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-raised-step-test-" + [Guid]::NewGuid().ToString("N"))
$Shell = Join-Path ([Environment]::SystemDirectory) "WindowsPowerShell\v1.0\powershell.exe"
$Setup = Join-Path ([Environment]::GetFolderPath("ProgramFiles")) "Ragon Setup"
$Made = @()

function Assert-True($Condition, [string]$What) {
    if (-not $Condition) { throw "FAILED: $What`n--- the step's log ---`n$($script:Lines -join "`n")" }
    Write-Host "  ok: $What"
}

# A program that prints its word, where it is and its arguments.
function New-Program([string]$File, [string]$Word) {
    $Code = "$File.cs"
    [IO.File]::WriteAllText($Code, 'class P { static int Main(string[] a) { System.Console.WriteLine("' + $Word +
        ' " + System.Reflection.Assembly.GetExecutingAssembly().Location + " " + string.Join(" ", a)); return 0; } }')
    & (Join-Path $env:SystemRoot "Microsoft.NET\Framework\v4.0.30319\csc.exe") /nologo "/out:$File" $Code
    if ($LASTEXITCODE -ne 0) { throw "the stand-in program did not compile" }
}

# Runs the step as install.ps1 does, with $Between between the call's making and its run.
function Invoke-Step([scriptblock]$Between) {
    $Id = [Guid]::NewGuid().ToString("N")
    $script:Folder = Join-Path $Setup $Id
    $script:Made += $script:Folder
    $Arguments = Get-RaisedStep ([ordered]@{
        Id = $Id; InstallDir = $Install; AppDir = $null; Programs = $Sums; Rules = @()
        User = "$env:USERDOMAIN\$env:USERNAME"; CodexHome = (Join-Path $Temp "codex home"); UserHome = $Temp
        VllmHost = $null; Node = $null; ConfigPath = $null
    })
    & $Between
    if ($Prompt) {
        Start-Process -FilePath $Shell -ArgumentList $Arguments -Verb RunAs -Wait -WindowStyle Hidden
    } else {
        Start-Process -FilePath $Shell -ArgumentList $Arguments -Wait -NoNewWindow
    }
    $script:Lines = @()
    $Log = Join-Path $script:Folder "step.log"
    if (Test-Path -LiteralPath $Log) { $script:Lines = @(Get-Content -LiteralPath $Log -Encoding UTF8) }
}

$Lines = @()
$Principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
$Admin = $Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($Admin -eq [bool]$Prompt) { throw "run this as Administrator, or with -Prompt and not as Administrator" }

$Ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $Root "install.ps1"), [ref]$null, [ref]$null)
$Text = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.AssignmentStatementAst] -and
        $N.Left.Extent.Text -eq '$RaisedStep' }, $true))
$Function = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $N.Name -eq "Get-RaisedStep" }, $true))
if ($Text.Count -ne 1 -or $Function.Count -ne 1) { throw "install.ps1 should define the step once" }
. ([ScriptBlock]::Create($Text[0].Extent.Text))
. ([ScriptBlock]::Create($Function[0].Extent.Text))
$Expand = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $N.Name -eq "Expand-Checked" }, $true))
if ($Expand.Count -ne 1) { throw "install.ps1 should define Expand-Checked once" }
. ([ScriptBlock]::Create($Expand[0].Extent.Text))

try {
    # A folder with a space and a typographic quote in its name.
    $Install = Join-Path $Temp ("in stall" + [char]0x2019 + "s")
    New-Item -ItemType Directory -Path $Install | Out-Null
    $Release = Join-Path $Temp "release.exe"
    $Other = Join-Path $Temp "other.exe"
    New-Program $Release "RELEASE"
    New-Program $Other "OTHER"
    # The sum as install.ps1 takes it: while it unpacks the download, and only for the checked one.
    $Archive = Join-Path $Temp "release.gz"
    $Bytes = [IO.File]::ReadAllBytes($Release)
    $Gzip = New-Object IO.Compression.GZipStream([IO.File]::Create($Archive), [IO.Compression.CompressionMode]::Compress)
    $Gzip.Write($Bytes, 0, $Bytes.Length)
    $Gzip.Dispose()
    $Unpacked = Join-Path $Temp "unpacked.exe"
    Assert-True (-not (Expand-Checked $Archive ("0" * 64) $Unpacked)) "an archive with another checksum gives no sum"
    Assert-True (-not (Test-Path -LiteralPath $Unpacked)) "and is not unpacked"
    $Sum = Expand-Checked $Archive (Get-FileHash -Algorithm SHA256 -LiteralPath $Archive).Hash.ToLower() $Unpacked
    Assert-True ($Sum -ceq (Get-FileHash -Algorithm SHA256 -LiteralPath $Release).Hash.ToLower()) "the sum is the program's"
    Assert-True ((Get-FileHash -Algorithm SHA256 -LiteralPath $Unpacked).Hash -eq $Sum) "and so is the unpacked file's"
    # As many programs as a release has, so the call is as long as a real one.
    $Sums = @{}
    foreach ($Name in @("ragon", "codex-code-mode-host", "codex-command-runner", "codex-windows-sandbox-setup",
                         "ragon-docs", "ragon-node", "ragon-sync", "ragon-loop-guard")) {
        Copy-Item -LiteralPath $Release -Destination (Join-Path $Install "$Name.exe")
        $Sums["$Name.exe"] = $Sum
    }
    $Ragon = Join-Path $Install "ragon.exe"

    Write-Host "The release's programs"
    Invoke-Step { }
    Assert-True ($Lines -contains "sandbox-setup-exit=0") "the setup ran"
    Assert-True ($Lines -contains "audit-exit=0") "the audit ran"
    Assert-True ($Lines -contains "firewall=ok") "the firewall part ran"
    $Ran = @($Lines | Where-Object { $_ -match "^RELEASE " })
    Assert-True ($Ran.Count -eq 2 -and -not ($Ran | Where-Object { -not $_.StartsWith("RELEASE $Folder\bin\ragon.exe ") })) "both ran from the step's folder"
    Assert-True (@($Lines -match "^changed=").Count -eq 0) "no program is called changed"
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $Folder "bin"))) "only the log stays"

    Write-Host "The rights of the step's folder"
    $Acl = Get-Acl -LiteralPath $Folder
    Assert-True $Acl.AreAccessRulesProtected "it inherits nothing"
    $Sid = [Security.Principal.SecurityIdentifier]
    Assert-True ($Acl.GetOwner($Sid).Value -eq "S-1-5-32-544") "Administrators own it"
    $Writers = @($Acl.GetAccessRules($true, $true, $Sid) | Where-Object {
        [int]($_.FileSystemRights -band -bnot ([Security.AccessControl.FileSystemRights]"ReadAndExecute, Synchronize")) -ne 0
    } | ForEach-Object { $_.IdentityReference.Value } | Sort-Object -Unique)
    Assert-True (($Writers -join " ") -eq "S-1-5-18 S-1-5-32-544") "SYSTEM and Administrators write, nobody else ($($Writers -join ' '))"

    Write-Host "A program that is changed between the call and the step"
    Invoke-Step { Copy-Item -Force -LiteralPath $Other -Destination $Ragon }
    Assert-True ($Lines -contains "changed=ragon.exe") "it is named"
    Assert-True (@($Lines -match "^(OTHER|RELEASE) ").Count -eq 0) "nothing was run"
    Assert-True (@($Lines -match "^(sandbox-setup|audit)-exit=").Count -eq 0) "neither the setup nor the audit"
    Copy-Item -Force -LiteralPath $Release -Destination $Ragon

    Write-Host "A program that is gone"
    Invoke-Step { Remove-Item -LiteralPath (Join-Path $Install "codex-command-runner.exe") }
    Assert-True ($Lines -contains "changed=codex-command-runner.exe") "it is named"
    Assert-True (@($Lines -match "^RELEASE ").Count -eq 0) "nothing was run"

    Write-Host "Raised step checks passed."
} finally {
    if (-not $Prompt) {
        foreach ($One in $Made) { Remove-Item -Recurse -Force -LiteralPath $One -ErrorAction SilentlyContinue }
        if ((Test-Path -LiteralPath $Setup) -and @(Get-ChildItem -LiteralPath $Setup -Force).Count -eq 0) { Remove-Item -LiteralPath $Setup }
    }
    Remove-Item -Recurse -Force -LiteralPath $Temp -ErrorAction SilentlyContinue
}
