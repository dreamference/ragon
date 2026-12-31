param(
    [Parameter(Mandatory = $true)][string]$SetupScript,
    [switch]$RequirePass
)

$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSEdition -ne 'Desktop' -or
    $PSVersionTable.PSVersion.Major -ne 5 -or $PSVersionTable.PSVersion.Minor -ne 1) {
    throw 'This test requires Windows PowerShell 5.1.'
}

# Match the adapter's hexadecimal request. List returns before any host mutation.
$request = [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes('{"operation":"List"}')).Replace('-', '')
$expectedFailure = !$RequirePass # Strict xfail for bug #6624.
$source = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $SetupScript).Path)
$script = [scriptblock]::Create("`$setupInput = '$request'`n$source")
try {
    $json = & $script
} catch {
    if ($expectedFailure -and $_.Exception -is [ArgumentException] -and
        $_.ScriptStackTrace -match 'Get-SetupLinks' -and
        $_.Exception.Message -like '*Value does not fall within the expected range*') {
        Write-Output 'XFAIL #6624: Windows PowerShell could not read an NLM GUID.'
        exit 0
    }
    throw
}

if ($json -notmatch '^\[') { throw 'List did not return a JSON array.' }
$connections = ConvertFrom-Json -InputObject $json
if ($connections.Count -eq 0) { throw 'The fixture needs an eligible connected hardware adapter.' }
foreach ($connection in $connections) {
    if ([guid]::ParseExact($connection.adapter, 'D') -eq [guid]::Empty -or
        [guid]::ParseExact($connection.network, 'D') -eq [guid]::Empty) {
        throw 'List returned an empty adapter or network GUID.'
    }
}
if ($expectedFailure) { throw 'XPASS #6624: remove the strict expected failure.' }
Write-Output 'PASS #6624: List returned connected hardware with adapter and network GUIDs.'
