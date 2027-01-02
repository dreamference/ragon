<#
.SYNOPSIS
    Ragon fit check for Windows: which tier of Ragon this machine can run.

.DESCRIPTION
    specs/DREAMFERENCE_FIT_CARD.md sections 3, 5.2, 6.1-6.3. Windows PowerShell 5.1, no
    administrator rights, no modules. It makes no network request: it reads a few facts
    (CIM, one drive) and prints one answer. Run it with
        irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 | iex
    or, for the script's own output as JSON, save it and run  .\fit.ps1 -Json

    One function per fact. When RAGON_FIT_FIXTURES names a directory, each of them reads a
    JSON file there instead of asking Windows (the only test seam). Never read: the computer
    name, the user name, serial numbers, network interfaces.
#>
param([switch]$Json, [string]$ModelsPath)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version 2.0

# The release table. The release workflow replaces everything between the two marker lines
# with release/fit-table.json; the copy below is the seed table (schema 1).
# ---- fit-table begin ----
$FitTableJson = @'
{
  "schema": 1,
  "release": "0.9.11",
  "rules": {
    "nominal_sizes_gb": [16, 24, 32, 36, 48, 64, 96, 128, 192, 256],
    "below_fraction": 0.85,
    "tiers": [{"min_gb": 128, "tier": "full"}, {"min_gb": 64, "tier": "entry"}, {"min_gb": 0, "tier": "client"}],
    "disk_needed_gb": 0
  },
  "families": [
    {"id": "nvidia-gb10", "match": {"os": "linux", "gpu_pci": "10de:2e12", "gpu_name": "GB10"}, "engine": true},
    {"id": "apple-m5", "match": {"os": "macos", "cpu_brand_re": "^Apple M([5-9]|[1-9][0-9])"}, "engine": true, "min_os": "27.2", "speed": "full", "warn_memory_gb": 48},
    {"id": "apple-silicon", "match": {"os": "macos", "cpu_brand_re": "^Apple M[234]([^0-9]|$)"}, "engine": true, "min_os": "27.2", "speed": "slower", "min_memory_gb": 48, "warn_memory_gb": 48},
    {"id": "apple-m1", "match": {"os": "macos", "cpu_brand_re": "^Apple M1"}, "engine": false, "reason": "needs_m2"},
    {"id": "amd-gfx1151", "match": {"cpu_brand_re": "Ryzen AI Max\\+? 395"}, "engine": true}
  ],
  "rows": [
    {"family": "amd-gfx1151", "memory_gb": 128, "os": ["windows"], "tier": "full",
     "read_tps": {"value": 508, "kind": "M", "source": "release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md"},
     "write_tps": {"value": 38, "kind": "M", "source": "release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md"},
     "first_token_2k_s": {"value": 3.8, "kind": "M", "source": "release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md"}},
    {"family": "amd-gfx1151", "memory_gb": 64, "os": ["windows", "linux"], "tier": "entry",
     "read_tps": {"value": 508, "kind": "E", "from": "same_chip_less_memory", "base": "release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md"},
     "write_tps": {"value": 38, "kind": "E", "from": "same_chip_less_memory", "base": "release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md"},
     "first_token_2k_s": {"value": 3.8, "kind": "E", "from": "same_chip_less_memory", "base": "release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md"},
     "conversations": {"value": 2, "kind": "E", "from": "same_chip_less_memory", "base": "release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md"}}
  ]
}
'@
# ---- fit-table end ----

$GiB = 1073741824.0
$inv = [Globalization.CultureInfo]::InvariantCulture
$InstallCommand = "& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1)))"

# ---- the facts: one function each ----

function Read-Fixture {
    # The fixture file of one fact, parsed; $null when there is none.
    param([string]$Name)
    $path = Join-Path $env:RAGON_FIT_FIXTURES ($Name + ".json")
    if (-not (Test-Path -LiteralPath $path)) { return $null }
    return (Get-Content -LiteralPath $path -Raw | ConvertFrom-Json)
}

function Get-FitOS {
    # Caption and Version of Win32_OperatingSystem, or $null.
    try {
        if ($env:RAGON_FIT_FIXTURES) { return (Read-Fixture "os") }
        $o = Get-CimInstance -ClassName Win32_OperatingSystem -OperationTimeoutSec 5
        return [pscustomobject]@{ Caption = $o.Caption; Version = $o.Version }
    } catch { return $null }
}

function Get-FitChip {
    # Name of the first processor, or $null.
    try {
        if ($env:RAGON_FIT_FIXTURES) { $c = Read-Fixture "cpu" }
        else { $c = Get-CimInstance -ClassName Win32_Processor -OperationTimeoutSec 5 }
        return (@($c)[0]).Name
    } catch { return $null }
}

function Get-FitGpu {
    # Names of the video controllers (a model name, never an identifier), or an empty list.
    try {
        if ($env:RAGON_FIT_FIXTURES) { $g = Read-Fixture "gpu" }
        else { $g = Get-CimInstance -ClassName Win32_VideoController -OperationTimeoutSec 5 }
        return @($g | ForEach-Object { $_.Name })
    } catch { return @() }
}

function Get-FitMemoryBytes {
    # The SUM of the memory modules' capacities. TotalPhysicalMemory leaves out the GPU
    # carve-out (a 128 GB machine with a 96 GB carve-out reports 32 GB), so it is not used.
    try {
        if ($env:RAGON_FIT_FIXTURES) { $m = Read-Fixture "memory" }
        else { $m = Get-CimInstance -ClassName Win32_PhysicalMemory -OperationTimeoutSec 5 }
        $sum = [double]0
        foreach ($module in @($m)) { $sum += [double]$module.Capacity }
        if ($sum -le 0) { return $null }
        return $sum
    } catch { return $null }
}

function Get-FitDiskFreeBytes {
    # Free bytes on the drive of the user's profile folder, or $null.
    try {
        if ($env:RAGON_FIT_FIXTURES) {
            $d = Read-Fixture "disk"
            if ($null -eq $d) { return $null }
            return [double]$d.FreeBytes
        }
        $letter = [Environment]::GetFolderPath("UserProfile").Substring(0, 1)
        $free = (Get-PSDrive -Name $letter).Free
        if ($null -eq $free) { return $null }
        return [double]$free
    } catch { return $null }
}

# ---- the rule (the table's rules block; no threshold lives in this file) ----

function Get-NominalGb {
    # The nominal size: the smallest listed size that is at least the bytes read; a reading
    # below below_fraction of it takes the step below. $null for an unknown reading.
    param($Rules, $Bytes)
    if ($null -eq $Bytes) { return $null }
    $gb = $Bytes / $GiB
    $sizes = @($Rules.nominal_sizes_gb | ForEach-Object { [double]$_ })
    $at = -1
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        if ($sizes[$i] -ge $gb) { $at = $i; break }
    }
    if ($at -lt 0) { return [int]$sizes[$sizes.Count - 1] }
    if ($gb -lt ($sizes[$at] * [double]$Rules.below_fraction)) {
        if ($at -eq 0) { return [int][math]::Floor($gb) }
        return [int]$sizes[$at - 1]
    }
    return [int]$sizes[$at]
}

function Find-Family {
    # The first family of the table that matches this Windows machine, or $null.
    param($Table, $Chip, $Gpus)
    foreach ($f in $Table.families) {
        $m = $f.match
        if ($m.PSObject.Properties["os"] -and $m.os -ne "windows") { continue }
        if ($m.PSObject.Properties["cpu_brand_re"]) {
            if ($Chip -and ($Chip -match $m.cpu_brand_re)) { return $f }
            continue
        }
        if ($m.PSObject.Properties["gpu_name"]) {
            foreach ($g in $Gpus) { if ($g -match [regex]::Escape($m.gpu_name)) { return $f } }
        }
    }
    return $null
}

function Find-Row {
    param($Table, $FamilyId, $MemoryGb)
    foreach ($r in $Table.rows) {
        if ($r.family -ne $FamilyId -or [int]$r.memory_gb -ne $MemoryGb) { continue }
        $targets = @($r.os)
        if ($targets -contains "windows" -or $targets -contains "any") { return $r }
    }
    return $null
}

function Get-CleanChip {
    param($Name)
    if (-not $Name) { return $null }
    $n = [string]$Name
    $n = $n -replace "\(R\)|\(TM\)|\(tm\)", ""
    $n = $n -replace "\s+w/\s.*$", ""
    return (($n -replace "\s+", " ").Trim())
}

function Get-Cell {
    # A row's expectation cell as an ordered {value, kind}, or $null when the row has none.
    param($Row, [string]$Name)
    if ($null -eq $Row -or -not $Row.PSObject.Properties[$Name]) { return $null }
    $c = $Row.$Name
    if ($null -eq $c -or -not $c.PSObject.Properties["value"]) { return $null }
    return [ordered]@{ value = $c.value; kind = $c.kind }
}

# Model sync writes the exact revision and its verified file list after staging the flat folder.
function Test-FitCachedModel([string]$Models, $Model) {
    try {
        $Directory = Get-Item -Force -LiteralPath (Join-Path $Models ($Model.repo.Split('/')[-1]))
        if (-not $Directory.PSIsContainer -or ($Directory.Attributes -band [IO.FileAttributes]::ReparsePoint)) { return $false }
        $Folder = $Directory.FullName
        $Record = Get-Item -Force -LiteralPath (Join-Path $Folder ".ragon-model.tsv")
        if ($Record.PSIsContainer -or ($Record.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            $Record.Length -gt 1MB) { return $false }
        $Lines = @(Get-Content -LiteralPath $Record.FullName)
        if ($Lines.Count -lt 2 -or $Lines[0] -cne "$($Model.repo)`t$($Model.revision)") { return $false }
        $Entries = @{}
        foreach ($Line in ($Lines | Select-Object -Skip 1)) {
            $Fields = $Line -split "`t"
            if ($Fields.Count -ne 3 -or $Fields[1] -cnotmatch '^(?:[0-9a-f]{40}|[0-9a-f]{64})$' -or
                $Fields[2] -notmatch '^[1-9][0-9]*$' -or $Entries.ContainsKey($Fields[0])) { return $false }
            $Path = $Folder
            foreach ($Part in $Fields[0].Split('/')) {
                if ($Part -notmatch '^[^\\/:*?"<>|\x00-\x1f]+$' -or $Part -match '[. ]$') { return $false }
                $Item = Get-Item -Force -LiteralPath (Join-Path $Path $Part)
                if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { return $false }
                $Path = $Item.FullName
            }
            if ($Item.PSIsContainer -or $Item.Length -ne [long]$Fields[2]) { return $false }
            $Entries[$Fields[0]] = @{ Hash = $Fields[1]; Bytes = $Item.Length }
        }
        if ($Model.files.Count -gt 0) {
            foreach ($File in $Model.files) {
                $Entry = $Entries[$File.name]
                if (-not $Entry -or $Entry.Hash -cne $File.hash -or $Entry.Bytes -ne $File.bytes) { return $false }
            }
            return $true
        }

        if (-not ($Entries.ContainsKey("config.json") -and $Entries.ContainsKey("tokenizer.json"))) { return $false }
        $IndexName = "model.safetensors.index.json"
        if (-not $Entries.ContainsKey($IndexName)) { return $Entries.ContainsKey("model.safetensors") }
        if ($Entries[$IndexName].Bytes -gt 16MB) { return $false }
        $Index = Get-Content -LiteralPath (Join-Path $Folder $IndexName) -Raw | ConvertFrom-Json
        $Shards = @($Index.weight_map.PSObject.Properties | ForEach-Object { $_.Value } | Sort-Object -Unique)
        foreach ($Shard in $Shards) {
            if ($Shard -notlike "*.safetensors" -or -not $Entries.ContainsKey($Shard)) { return $false }
        }
        return $Shards.Count -gt 0
    } catch { return $false }
}

function Get-FitDiskNeeded($Table, [string]$Models) {
    $Full = [int]$Table.rules.disk_needed_gb
    if (-not $Models -or -not $Table.PSObject.Properties["windows_cache_budget"]) { return $Full }
    $Budget = $Table.windows_cache_budget
    if (-not $Budget.PSObject.Properties["models"]) { return $Full }
    $Remaining = [long]$Budget.working_bytes
    foreach ($Model in $Budget.models) { $Remaining += [long]$Model.bytes }
    if ([math]::Ceiling($Remaining / 1e9) -ne $Full) { return $Full }
    foreach ($Model in $Budget.models) {
        if (Test-FitCachedModel $Models $Model) { $Remaining -= [long]$Model.bytes }
    }
    return [int][math]::Ceiling($Remaining / 1e9)
}

# ---- the answer ----

$table = $FitTableJson | ConvertFrom-Json
$os = Get-FitOS
$chip = Get-CleanChip (Get-FitChip)
$gpus = Get-FitGpu
$memBytes = Get-FitMemoryBytes
$memGb = Get-NominalGb $table.rules $memBytes
$diskBytes = Get-FitDiskFreeBytes
$diskFreeGb = $null
if ($null -ne $diskBytes) { $diskFreeGb = [int][math]::Floor($diskBytes / $GiB) }

$osName = "Windows"
$osVersion = $null
if ($os) {
    if ($os.Caption -match "Windows (\d+)") { $osName = "Windows " + $Matches[1] }
    $osVersion = [string]$os.Version
}
$chipLabel = $chip
if (-not $chipLabel) { $chipLabel = "an unidentified processor" }

$family = Find-Family $table $chip $gpus
$tier = "client"
$reasonKey = $null
$row = $null
if ($null -eq $family -or -not $family.engine) {
    $reasonKey = "fc.reason.client_chip"
    if ($family -and $family.PSObject.Properties["reason"] -and $family.reason -eq "chip_generation") { $reasonKey = "fc.reason.client_chip_generation" }
} elseif ($null -eq $memGb) {
    $reasonKey = "fc.reason.client_memory_unknown"
} else {
    foreach ($t in $table.rules.tiers) {
        if ($memGb -ge [int]$t.min_gb) { $tier = $t.tier; break }
    }
    if ($tier -eq "client") { $reasonKey = "fc.reason.client_memory" }
    else {
        $reasonKey = "fc.reason." + $tier
        $row = Find-Row $table $family.id $memGb
    }
}
if ($tier -eq "client") { $nextKey = "fc.next.install_client" } else { $nextKey = "fc.next.install_node" }

$diskShort = 0
if ($tier -ne "client" -and $null -ne $diskFreeGb -and [int]$table.rules.disk_needed_gb -gt $diskFreeGb) {
    $diskShort = [math]::Max(0, (Get-FitDiskNeeded $table $ModelsPath) - $diskFreeGb)
}

$expect = [ordered]@{}
foreach ($name in @("read_tps", "write_tps", "first_token_2k_s", "conversations")) {
    $cell = Get-Cell $row $name
    if ($cell) { $expect[$name] = $cell }
}

if ($Json) {
    $facts = [ordered]@{
        os = "windows"; os_version = $osVersion; chip = $chip
        gpu = ($gpus | Select-Object -First 1); memory_gb = $memGb; disk_free_gb = $diskFreeGb
    }
    $out = [ordered]@{
        schema = 1; release = $table.release; tier = $tier; reason_key = $reasonKey
        facts = $facts; expect = $expect; next_key = $nextKey; disk_short_gb = $diskShort
    }
    ConvertTo-Json -InputObject $out -Depth 6
    return
}

# Human text, English.
$memText = "memory not read"
if ($null -ne $memGb) { $memText = "$memGb GB" }
$dot = [string][char]0x00B7  # the middle dot, kept out of the file so no encoding can mangle it
$line2 = "  $chipLabel $dot $memText $dot $osName"
if ($null -ne $diskFreeGb) { $line2 += ", $diskFreeGb GB free" }

switch ($tier) {
    "full" { $label = "full node"; $sentence = "This machine ($chipLabel, $memText, $osName) runs Ragon as a full node." }
    "entry" { $label = "entry node"; $sentence = "This machine ($chipLabel, $memText, $osName) runs Ragon as an entry node: the same speed per conversation as the 128 GB model, with fewer conversations at once." }
    default {
        $label = "client only"
        switch ($reasonKey) {
            "fc.reason.client_memory" { $sentence = "$memText is not enough to hold the model with room to work; this machine can use Ragon as a client of a node." }
            "fc.reason.client_memory_unknown" { $sentence = "The memory of this machine could not be read; for now it can use Ragon as a client of a node." }
            "fc.reason.client_chip_generation" { $sentence = "Ragon has not yet been checked on this chip generation ($chipLabel); for now it can use Ragon as a client of a node." }
            default { $sentence = "Ragon's model server does not run on this chip yet; this machine can use Ragon as a client of a node." }
        }
    }
}

Write-Output "Ragon fit check (release $($table.release))"
Write-Output $line2
Write-Output ""
Write-Output "  Tier: $label"
Write-Output "  $sentence"

if ($expect.Count -gt 0) {
    $date = $null
    foreach ($name in @("read_tps", "write_tps", "first_token_2k_s")) {
        $c = Get-Cell $row $name
        if ($c -and $c.kind -eq "M" -and $row.$name.source -match "(\d{4}-\d{2}-\d{2})") { $date = $Matches[1]; break }
    }
    Write-Output ""
    if ($date) { Write-Output "  What to expect (measured on the same chip and memory, $date):" }
    else { Write-Output "  What to expect (estimated from the same chip):" }
    $kinds = @{ M = "measured"; E = "estimated" }
    function Format-Kind($cell) { if ($cell) { return $kinds[[string]$cell.kind] } else { return "not measured yet" } }
    $r = Get-Cell $row "read_tps"
    if ($r) {
        $secs = [math]::Round(32000 / [double]$r.value)
        Write-Output ("    reading   about {0} tokens/s   (a 32,000-token prompt in about {1} s)   {2}" -f ([double]$r.value).ToString("N0", $inv), $secs, (Format-Kind $r))
    } else { Write-Output "    reading   not measured yet" }
    $w = Get-Cell $row "write_tps"
    if ($w) { Write-Output ("    writing   about {0} tokens/s   {1}" -f ([double]$w.value).ToString("N0", $inv), (Format-Kind $w)) }
    else { Write-Output "    writing   not measured yet" }
    $f = Get-Cell $row "first_token_2k_s"
    if ($f) { Write-Output ("    first word after a short question: about {0} s   {1}" -f ([double]$f.value).ToString("0.0", $inv), (Format-Kind $f)) }
    else { Write-Output "    first word after a short question: not measured yet" }
    $n = Get-Cell $row "conversations"
    if ($n) { Write-Output ("    conversations at once: about {0}   {1}" -f $n.value, (Format-Kind $n)) }
    else { Write-Output "    conversations at once: not measured yet" }
}

if ($diskShort -gt 0) {
    Write-Output ""
    Write-Output "  Free about $diskShort GB more disk space before installing the node."
}

Write-Output ""
if ($tier -eq "client") {
    Write-Output "  Next: install the client and use a node on your network:  $InstallCommand -Role client"
} else {
    Write-Output "  Next: install the node:  $InstallCommand -Role node"
}
