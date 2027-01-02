<#
.SYNOPSIS
Packages the Windows HIP engine as the release asset ragon-engine-<version>-windows-gfx1151.zip
and appends its line to SHA256SUMS.

.DESCRIPTION
The zip is flat: the engine executable, the Advisor's stage program (ragon-advisor-packed.exe, which
the engine's build makes too), every DLL they load that is not part of Windows, and
ENGINE-MANIFEST.txt (version, engine commit, SHA-256 of each file). The node unpacks it into
%ProgramFiles%\Ragon\engine; Windows then finds the DLLs beside the executable, so no ROCm or
TheRock install is needed on PATH.

How the DLLs are found:
- Each program's import and delay-import tables are read (a small PE parser below), then
  those of every DLL found, recursively.
- A DLL is shipped when it sits in -BuildDir or one of -RuntimeDirs (TheRock's bin by default).
  Anything else (System32, the API sets) is part of Windows and is not shipped; a name found
  nowhere is reported and fails the run unless it is an api-ms-*/ext-ms-* set.
- The Visual C++ runtime (vcruntime*, msvcp*, concrt*, vcomp*) is not part of Windows: when the
  engine imports it, the x64 Visual Studio 2022 redistributable is shipped app-local with its notice.
- Libraries HIP loads at run time by name (amd_comgr*, hiprtc*) are not in any import table;
  -Extra adds them by wildcard (the default covers both), and ragon-graphics-memory.exe, which
  the node starts to set the graphics memory (ragon-rs/supervisor/src/memory_setup_windows.rs).

Verification: with -VerifyArgs both staged programs are run from the staging directory with
PATH reduced to System32 and HIP_PATH/ROCM_PATH removed, so a missing DLL fails here and not on
a node: a loader failure (a DLL or an entry point not found) fails the run, and the exit
code must be -VerifyExit (0 by default; ragon-serve --help gives 0, before engine 0.9.13 it gave 2). The Advisor's program
refuses with exit code 1 while its preview is switched off, which it is here.

A build without the Advisor's program is refused: a node could then set no Advisor up. Only
-WithoutAdvisor packs one, for a dry run that packages the engine of a release before 0.9.12.
Engines from 0.9.13 onward also require ragon-graphics-memory.exe in the build directory.
A dry run may pass -PinnedVersion to apply the requirements of the engine it actually packs.

Reproducible: entries are sorted by name and stamped 2000-01-01 00:00, so the same inputs give
the same zip and the same SHA-256.

.EXAMPLE
pwsh scripts/package_windows_engine.ps1 -BuildDir C:\build\bin -Version 0.9.13 `
  -Commit 43373cc -OutDir C:\out -VerifyArgs '--help' -VerifyExit 0
#>
param(
    [Parameter(Mandatory = $true)][string]$BuildDir,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$OutDir,
    [string]$Exe = 'ragon-serve.exe',
    [string]$Commit = 'unknown',
    [string[]]$RuntimeDirs = @('C:\TheRock\build\bin'),
    [string[]]$Extra = @('amd_comgr*.dll', 'hiprtc*.dll', 'ragon-graphics-memory.exe'),
    [string]$VerifyArgs = '',
    [int]$VerifyExit = 0,
    [string]$Arch = 'gfx1151',
    [switch]$WithoutAdvisor,
    [string]$PinnedVersion = ""
)
$ErrorActionPreference = 'Stop'
# `powershell -File` passes `a,b` as one string: accept lists separated by commas or semicolons.
$RuntimeDirs = @($RuntimeDirs | ForEach-Object { $_ -split '[;,]' } | Where-Object { $_ })
$Extra = @($Extra | ForEach-Object { $_ -split '[;,]' } | Where-Object { $_ })

function Get-PeImports([string]$Path) {
    $b = [System.IO.File]::ReadAllBytes($Path)
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    if ([BitConverter]::ToUInt32($b, $pe) -ne 0x4550) { throw "$Path is not a PE file" }
    $coff = $pe + 4
    $nsec = [BitConverter]::ToUInt16($b, $coff + 2)
    $optSize = [BitConverter]::ToUInt16($b, $coff + 16)
    $opt = $coff + 20
    $magic = [BitConverter]::ToUInt16($b, $opt)
    $dirs = if ($magic -eq 0x20b) { $opt + 112 } else { $opt + 96 }
    $sections = for ($i = 0; $i -lt $nsec; $i++) {
        $s = $opt + $optSize + 40 * $i
        [pscustomobject]@{
            Va   = [BitConverter]::ToUInt32($b, $s + 12)
            Size = [Math]::Max([BitConverter]::ToUInt32($b, $s + 8), [BitConverter]::ToUInt32($b, $s + 16))
            Raw  = [BitConverter]::ToUInt32($b, $s + 20)
        }
    }
    $off = {
        param([uint32]$rva)
        foreach ($s in $sections) {
            if ($rva -ge $s.Va -and $rva -lt $s.Va + $s.Size) { return [int]($rva - $s.Va + $s.Raw) }
        }
        return -1
    }
    $str = {
        param([int]$o)
        $e = $o
        while ($b[$e] -ne 0) { $e++ }
        [System.Text.Encoding]::ASCII.GetString($b, $o, $e - $o)
    }
    $names = New-Object System.Collections.Generic.List[string]
    # Directory 1: imports (20-byte descriptors, name RVA at +12, ends with a zero descriptor).
    $rva = [BitConverter]::ToUInt32($b, $dirs + 8)
    if ($rva -ne 0) {
        $o = & $off $rva
        while ($o -ge 0) {
            $name = [BitConverter]::ToUInt32($b, $o + 12)
            if ($name -eq 0) { break }
            $names.Add((& $str (& $off $name)))
            $o += 20
        }
    }
    # Directory 13: delay imports (32-byte descriptors, name RVA at +4).
    $rva = [BitConverter]::ToUInt32($b, $dirs + 13 * 8)
    if ($rva -ne 0) {
        $o = & $off $rva
        while ($o -ge 0) {
            $name = [BitConverter]::ToUInt32($b, $o + 4)
            if ($name -eq 0) { break }
            $names.Add((& $str (& $off $name)))
            $o += 32
        }
    }
    return $names
}

$programs = @($Exe)
if (-not $WithoutAdvisor) { $programs += 'ragon-advisor-packed.exe' }
$base = $Version -replace '^v|[-+].*$', ''
if ($PinnedVersion -and $Version -match '-dev\.') { $base = $PinnedVersion }
if ([version]$base -ge [version]'0.9.13') {
    $graphics = 'ragon-graphics-memory.exe'
    $programs += $graphics
    $Extra = @($Extra | Where-Object { $_ -ne $graphics })
}
foreach ($program in $programs) {
    if (-not (Test-Path (Join-Path $BuildDir $program))) { throw "no $(Join-Path $BuildDir $program)" }
}
$searchDirs = @($BuildDir) + @($RuntimeDirs | Where-Object { Test-Path $_ })
$system = Join-Path $env:SystemRoot 'System32'

$vcRuntime = '^(vcruntime|msvcp|concrt|vcomp)\d.*\.dll$'
$vcRedistRoots = @($env:VCToolsRedistDir | Where-Object { $_ })
if (-not $vcRedistRoots -and ${env:ProgramFiles(x86)}) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    if (Test-Path -LiteralPath $vswhere) {
        $vs = & $vswhere -latest -products '*' -version '[17.0,18.0)' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($vs) {
            $root = Join-Path $vs 'VC/Redist/MSVC'
            if (Test-Path -LiteralPath $root) {
                $vcRedistRoots = @(Get-ChildItem -LiteralPath $root -Directory |
                    Sort-Object Name -Descending | Select-Object -ExpandProperty FullName)
            }
        }
    }
}

function Get-VcRuntimePath([string]$Dll) {
    $family = if ($Dll -match '^vcomp') { 'OpenMP' } else { 'CRT' }
    $candidates = @(foreach ($root in $vcRedistRoots) {
        $p = Join-Path $root "x64/Microsoft.VC143.$family/$Dll"
        if (Test-Path -LiteralPath $p -PathType Leaf) { (Resolve-Path -LiteralPath $p).Path }
    })
    if (-not $candidates) { throw "$Dll is missing from the x64 Visual Studio 2022 redistributable (set VCToolsRedistDir)" }
    # Prefer the toolset copy that matches the staged engine when several versions are installed.
    $staged = Join-Path $BuildDir $Dll
    if ($candidates.Count -gt 1 -and (Test-Path -LiteralPath $staged -PathType Leaf)) {
        $hash = (Get-FileHash -LiteralPath $staged).Hash
        foreach ($candidate in $candidates) {
            if ((Get-FileHash -LiteralPath $candidate).Hash -eq $hash) { return $candidate }
        }
    }
    return $candidates[0]
}

# Walk the import closure.
$ship = [ordered]@{}            # lower-case file name -> full path
$seen = @{}
$missing = New-Object System.Collections.Generic.List[string]
$queue = New-Object System.Collections.Generic.Queue[string]
foreach ($program in $programs) { $queue.Enqueue((Join-Path $BuildDir $program)) }
foreach ($dir in $searchDirs) {
    foreach ($pattern in $Extra) {
        Get-ChildItem -Path $dir -Filter $pattern -File -ErrorAction SilentlyContinue | ForEach-Object {
            $key = $_.Name.ToLowerInvariant()
            if (-not $ship.Contains($key)) {
                $path = if ($key -match $vcRuntime) { Get-VcRuntimePath $_.Name } else { $_.FullName }
                $ship[$key] = $path
                $queue.Enqueue($path)
            }
        }
    }
}
while ($queue.Count -gt 0) {
    $file = $queue.Dequeue()
    foreach ($dll in Get-PeImports $file) {
        $key = $dll.ToLower()
        if ($seen.ContainsKey($key)) { continue }
        $seen[$key] = $true
        $found = $null
        if ($key -match $vcRuntime) {
            $found = Get-VcRuntimePath $dll
        } else {
            foreach ($dir in $searchDirs) {
                $p = Join-Path $dir $dll
                if (Test-Path $p) { $found = (Resolve-Path $p).Path; break }
            }
        }
        if ($found) {
            if (-not $ship.Contains($key)) { $ship[$key] = $found; $queue.Enqueue($found) }
        } elseif ($key -match '^(api|ext)-ms-') {
            continue
        } elseif (-not (Test-Path (Join-Path $system $dll))) {
            $missing.Add("$dll (imported by $(Split-Path $file -Leaf))")
        }
    }
}
if ($missing.Count -gt 0) { throw "DLLs found neither in the build, the runtime dirs nor System32: $($missing -join '; ')" }

# Stage flat.
$name = "ragon-engine-$Version-windows-$Arch"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$stage = Join-Path $OutDir $name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Path $stage | Out-Null
foreach ($program in $programs) { Copy-Item (Join-Path $BuildDir $program) (Join-Path $stage $program) }
foreach ($path in $ship.Values) { Copy-Item $path (Join-Path $stage (Split-Path $path -Leaf)) }
if ($ship.Keys -match $vcRuntime) {
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../ragon-rs/desk-env/windows-crt-licence.txt') `
        -Destination (Join-Path $stage 'MICROSOFT-VC-RUNTIME-LICENSE.txt')
}
$files = Get-ChildItem -File $stage | Sort-Object Name
$manifest = @("ragon-engine $Version windows $Arch", "engine commit $Commit", '')
foreach ($f in $files) { $manifest += "$((Get-FileHash -Algorithm SHA256 $f.FullName).Hash.ToLower())  $($f.Name)" }
[System.IO.File]::WriteAllText((Join-Path $stage 'ENGINE-MANIFEST.txt'), (($manifest -join "`n") + "`n"))

# Verify with no SDK on PATH.
function Test-Program([string]$Name, [string]$Arguments, [int]$Exit) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = Join-Path $stage $Name
    $psi.Arguments = $Arguments
    $psi.WorkingDirectory = $stage
    $psi.UseShellExecute = $false
    $psi.EnvironmentVariables['PATH'] = "$system;$env:SystemRoot"
    foreach ($v in 'HIP_PATH', 'ROCM_PATH', 'HIP_PATH_64', 'RAGON_ADVISOR_WINDOWS_PAIR') { $psi.EnvironmentVariables.Remove($v) }
    $proc = [System.Diagnostics.Process]::Start($psi)
    $proc.WaitForExit()
    # NTSTATUS codes of the loader: a DLL missing, an entry point missing, a DLL of the wrong
    # architecture, a DLL whose initialisation failed.
    $loader = @{ -1073741515 = 'a DLL was not found'; -1073741511 = 'an entry point was not found';
                 -1073741701 = 'a DLL has the wrong image format'; -1073741502 = 'a DLL failed to initialise' }
    if ($loader.ContainsKey($proc.ExitCode)) { throw "$Name did not load with PATH reduced to System32: $($loader[$proc.ExitCode])" }
    if ($proc.ExitCode -ne $Exit) { throw "$Name $Arguments exited $($proc.ExitCode), not $Exit, with PATH reduced to System32" }
    Write-Host "verified: $Name $Arguments loads and exits $Exit with PATH reduced to System32"
}
if ($VerifyArgs -ne '') {
    Test-Program $Exe $VerifyArgs $VerifyExit
    if (-not $WithoutAdvisor) { Test-Program 'ragon-advisor-packed.exe' '' 1 }
}

# Zip reproducibly.
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$zip = Join-Path $OutDir "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
$stamp = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
$fs = [System.IO.File]::Open($zip, [System.IO.FileMode]::CreateNew)
$archive = New-Object System.IO.Compression.ZipArchive($fs, [System.IO.Compression.ZipArchiveMode]::Create)
foreach ($f in (Get-ChildItem -File $stage | Sort-Object { $_.Name } -Culture '')) {
    $entry = $archive.CreateEntry($f.Name, [System.IO.Compression.CompressionLevel]::Optimal)
    $entry.LastWriteTime = $stamp
    $out = $entry.Open()
    $in = [System.IO.File]::OpenRead($f.FullName)
    $in.CopyTo($out)
    $in.Dispose(); $out.Dispose()
}
$archive.Dispose(); $fs.Dispose()

$sha = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
$line = "$sha  $name.zip"
$sums = Join-Path $OutDir 'SHA256SUMS'
$kept = @()
if (Test-Path $sums) { $kept = @(Get-Content $sums | Where-Object { $_ -notmatch "  $([regex]::Escape("$name.zip"))$" }) }
[System.IO.File]::WriteAllText($sums, ((@($kept) + $line) -join "`n") + "`n")
Write-Host "files: $($files.Count) ($(($ship.Keys | Sort-Object) -join ', '))"
Write-Host $line
