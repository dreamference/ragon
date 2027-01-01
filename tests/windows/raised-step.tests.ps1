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
# The programs are stand-ins that print what they are, so no sandbox account is made. As Administrator
# the firewall rules of the stand-in alone are made and removed, and a "Ragon Setup" that others can
# change is made under Program Files and removed; that part is left out, and says so, when the folder is
# there before the test. Writes under a temporary folder and in the step's own folder, and removes both;
# with -Prompt the second one stays, for only an administrator can remove it.
param([switch]$Prompt, [switch]$PayloadOnly)
$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon-raised-step-test-" + [Guid]::NewGuid().ToString("N"))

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

function Get-StepArguments([string]$Id) {
    Get-RaisedStep ([ordered]@{
        Id = $Id; InstallDir = $Install; AppDir = $null; Programs = $Sums; Rules = $(if ($Prompt) { @() } else { @($Ragon) })
        User = "$env:USERDOMAIN\$env:USERNAME"; CodexHome = (Join-Path $Temp "codex home"); UserHome = $Temp
        VllmHost = $null; Node = $null; ConfigPath = $null
    })
}

# Runs the step as install.ps1 does, with $Between between the call's making and its run.
function Invoke-Step([scriptblock]$Between) {
    $Id = [Guid]::NewGuid().ToString("N")
    $script:Folder = Join-Path $Setup $Id
    $script:Made += $script:Folder
    $Arguments = Get-StepArguments $Id
    & $Between
    $script:Exit = Invoke-RaisedStep $Shell $Arguments -Prompt:$Prompt
    $script:Lines = @()
    $Log = Join-Path $script:Folder "step.log"
    if (Test-Path -LiteralPath $Log) { $script:Lines = @(Get-Content -LiteralPath $Log -Encoding UTF8) }
}

# The firewall rules of the stand-in, one a line. Only an administrator makes them.
function Get-Rules {
    if ($Prompt) { return "" }
    return @(Get-NetFirewallRule -Name "Ragon-mDNS-*" -ErrorAction SilentlyContinue | Where-Object {
            ([string]($_ | Get-NetFirewallApplicationFilter).Program).StartsWith("$Temp\", [StringComparison]::OrdinalIgnoreCase)
        } | ForEach-Object { $_.Name } | Sort-Object) -join " "
}

$Lines = @()
$Ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $Root "install.ps1"), [ref]$null, [ref]$null)
$Text = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.AssignmentStatementAst] -and
        $N.Left.Extent.Text -eq '$RaisedStep' }, $true))
$Function = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $N.Name -eq "Get-RaisedStep" }, $true))
if ($Text.Count -ne 1 -or $Function.Count -ne 1) { throw "install.ps1 should define the step once" }
. ([ScriptBlock]::Create($Text[0].Extent.Text))
. ([ScriptBlock]::Create($Function[0].Extent.Text))

if ($PayloadOnly) {
    $Install = $Temp
    $Ragon = Join-Path $Install "ragon.exe"
    $Sums = @{}
    $Arguments = Get-StepArguments ([Guid]::NewGuid().ToString("N"))
    $Encoded = ($Arguments -split " ")[-1]
    $Command = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($Encoded))
    $Packed = [regex]::Match($Command, "FromBase64String\('([^']+)'\)").Groups[1].Value
    $Payload = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Packed)) | ConvertFrom-Json
    if ($Prompt) {
        Assert-True ($Payload.Rules -is [array] -and $Payload.Rules.Count -eq 0) "prompt payload has an empty firewall rules array"
    } else {
        Assert-True ($Payload.Rules -is [array] -and $Payload.Rules.Count -eq 1 -and $Payload.Rules[0] -eq $Ragon) "elevated payload has one firewall rule for ragon.exe"
    }
    return
}

$Principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
$Admin = $Principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($Admin -eq [bool]$Prompt) { throw "run this as Administrator, or with -Prompt and not as Administrator" }
$Shell = Join-Path ([Environment]::SystemDirectory) "WindowsPowerShell\v1.0\powershell.exe"
$Setup = Join-Path ([Environment]::GetFolderPath("ProgramFiles")) "Ragon Setup"
$Made = @()
$There = Test-Path -LiteralPath $Setup

$Expand = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $N.Name -eq "Expand-Checked" }, $true))
if ($Expand.Count -ne 1) { throw "install.ps1 should define Expand-Checked once" }
. ([ScriptBlock]::Create($Expand[0].Extent.Text))
$Invoke = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $N.Name -eq "Invoke-RaisedStep" }, $true))
if ($Invoke.Count -ne 1) { throw "install.ps1 should start the step in one place" }
. ([ScriptBlock]::Create($Invoke[0].Extent.Text))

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

    Write-Host "A step whose caller's output nobody reads"
    # As over ssh with the output through a PowerShell pipe that is no longer read: the caller's pipes
    # fill, and its input stays open. The step writes more than a pipe holds, and progress, and refuses.
    $Loud = "[Console]::Out.Write('o' * 1048576); [Console]::Error.Write('e' * 1048576); " +
        "foreach (`$N in 1..50) { Write-Progress -Activity step -PercentComplete (2 * `$N) }; exit 5"
    $Launch = Join-Path $Temp "launch.ps1"
    $Done = Join-Path $Temp "launch.done"
    # The caller itself loads no module, so it writes nothing of its own into the pipes.
    [IO.File]::WriteAllText($Launch, (@(
                '$Ast = [Management.Automation.Language.Parser]::ParseFile($args[0], [ref]$null, [ref]$null)',
                '$Invoke = @($Ast.FindAll({ param($N) $N -is [Management.Automation.Language.FunctionDefinitionAst] -and $N.Name -eq "Invoke-RaisedStep" }, $true))',
                '. ([ScriptBlock]::Create($Invoke[0].Extent.Text))',
                '$Exit = Invoke-RaisedStep $args[1] $args[2]',
                '[IO.File]::WriteAllText($args[3], "exit=$Exit")') -join "`r`n"))
    $Start = New-Object Diagnostics.ProcessStartInfo($Shell, ('-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{0}" "{1}" "{2}" "{3}" "{4}"' -f
            $Launch, (Join-Path $Root "install.ps1"), $Shell,
            ("-NoProfile -NonInteractive -EncodedCommand " + [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Loud))), $Done))
    $Start.UseShellExecute = $false
    $Start.RedirectStandardInput = $true
    $Start.RedirectStandardOutput = $true
    $Start.RedirectStandardError = $true
    $Caller = [Diagnostics.Process]::Start($Start)
    $Ended = $Caller.WaitForExit(120000)
    if (-not $Ended) {
        foreach ($Child in @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($Caller.Id)")) {
            Stop-Process -Id $Child.ProcessId -Force -ErrorAction SilentlyContinue
        }
        $Caller.Kill()
    }
    $Said = if (Test-Path -LiteralPath $Done) { [IO.File]::ReadAllText($Done) } else { "nothing" }
    Assert-True ($Ended -and $Said -eq "exit=5") "it ends, and its exit code comes back ($Said)"

    $Earlier = "Ragon-mDNS-test-" + [Guid]::NewGuid().ToString("N")
    if (-not $Prompt) {
        New-NetFirewallRule -Name $Earlier -DisplayName $Earlier -Direction Inbound -Action Allow -Protocol UDP -LocalPort 5353 -Program $Ragon -Profile Private -Enabled False | Out-Null
    }
    $Before = Get-Rules

    Write-Host "A program that is changed between the call and the step"
    Invoke-Step { Copy-Item -Force -LiteralPath $Other -Destination $Ragon }
    Assert-True ($Lines -contains "changed=ragon.exe") "it is named"
    Assert-True (@($Lines -match "^(OTHER|RELEASE) ").Count -eq 0) "nothing was run"
    Assert-True (@($Lines -match "^((sandbox-setup|audit)-exit|firewall)=").Count -eq 0) "neither the setup, the firewall nor the audit"
    Assert-True ((Get-Rules) -ceq $Before) "the firewall rules are as they were ($Before)"
    Copy-Item -Force -LiteralPath $Release -Destination $Ragon

    Write-Host "A program that is gone"
    $Helper = Join-Path $Install "codex-command-runner.exe"
    Invoke-Step { Remove-Item -LiteralPath $Helper }
    Assert-True ($Lines -contains "changed=codex-command-runner.exe") "it is named"
    Assert-True (@($Lines -match "^RELEASE ").Count -eq 0) "nothing was run"
    Assert-True ((Get-Rules) -ceq $Before) "the firewall rules are as they were"
    Copy-Item -LiteralPath $Release -Destination $Helper

    Write-Host "The release's programs"
    Invoke-Step { }
    Assert-True ($Exit -eq 0) "the step ended well"
    if (-not $Prompt) {
        $After = Get-Rules
        Assert-True ($After -and $After -notmatch " " -and $After -cne $Before) "the old rule went and the new one came ($After)"
    }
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

    Write-Host "The folder that holds the steps' folders"
    if (-not (Test-Path -LiteralPath $Setup)) { throw "the step made no $Setup" }
    $Parent = Get-Acl -LiteralPath $Setup
    Assert-True ($Parent.AreAccessRulesProtected -and $Parent.GetOwner($Sid).Value -eq "S-1-5-32-544") "it is closed as well"
    if ($Prompt -or $There) {
        Write-Host "  left out: one that others can change (needs Administrator, and no $Setup before the test)"
    } else {
        $Rules = Get-Rules
        foreach ($One in $Made) { Remove-Item -Recurse -Force -LiteralPath $One -ErrorAction SilentlyContinue }
        Remove-Item -LiteralPath $Setup
        $Elsewhere = Join-Path $Temp "elsewhere"
        foreach ($Case in @("inherits", "users change it", "is a link")) {
            $Real = $Setup
            if ($Case -eq "is a link") {
                New-Item -ItemType Directory -Path $Elsewhere | Out-Null
                New-Item -ItemType Junction -Path $Setup -Value $Elsewhere | Out-Null
                $Real = $Elsewhere
            } else {
                New-Item -ItemType Directory -Path $Setup | Out-Null
            }
            if ($Case -eq "users change it") {
                $Parent.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule(
                            (New-Object $Sid "S-1-5-32-545"), "Modify", "ContainerInherit,ObjectInherit", "None", "Allow")))
                Set-Acl -LiteralPath $Setup -AclObject $Parent
            }
            $Old = New-Item -ItemType Directory -Path (Join-Path $Real ("f" * 32))
            Set-Content -LiteralPath (Join-Path $Old.FullName "kept") -Value "theirs"
            $Old.CreationTime = (Get-Date).AddHours(-3)
            Invoke-Step { }
            $Kept = (Test-Path -LiteralPath (Join-Path $Old.FullName "kept")) -and @(Get-ChildItem -Force -LiteralPath $Real).Count -eq 1
            $Same = (Get-Rules) -ceq $Rules
            # Before the checks: a failed one must leave nothing under Program Files.
            if ($Case -eq "is a link") { [IO.Directory]::Delete($Setup) } else { Remove-Item -Recurse -Force -LiteralPath $Setup }
            Assert-True ($Exit -eq 5 -and $Kept -and $Same) "one that $($Case): refused, not cleaned, the firewall as it was"
        }
    }

    Write-Host "Raised step checks passed."
} finally {
    if (-not $Prompt) {
        Get-NetFirewallRule -Name "Ragon-mDNS-*" -ErrorAction SilentlyContinue | Where-Object {
            ([string]($_ | Get-NetFirewallApplicationFilter).Program).StartsWith("$Temp\", [StringComparison]::OrdinalIgnoreCase)
        } | Remove-NetFirewallRule
        foreach ($One in $Made) { Remove-Item -Recurse -Force -LiteralPath $One -ErrorAction SilentlyContinue }
        if ((Test-Path -LiteralPath $Setup) -and @(Get-ChildItem -LiteralPath $Setup -Force).Count -eq 0) { Remove-Item -LiteralPath $Setup }
    }
    Remove-Item -Recurse -Force -LiteralPath $Temp -ErrorAction SilentlyContinue
}
