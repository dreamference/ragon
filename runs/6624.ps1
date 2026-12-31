param(
    [Parameter(Mandatory = $true)][string]$SetupScript
)

$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSEdition -ne 'Desktop' -or
    $PSVersionTable.PSVersion.Major -ne 5 -or $PSVersionTable.PSVersion.Minor -ne 1) {
    throw 'This test requires Windows PowerShell 5.1.'
}

# Match the adapter's hexadecimal request. List returns before any host mutation.
$request = [BitConverter]::ToString([Text.Encoding]::UTF8.GetBytes('{"operation":"List"}')).Replace('-', '')
$source = [IO.File]::ReadAllText((Resolve-Path -LiteralPath $SetupScript).Path)
$script = [scriptblock]::Create("`$setupInput = '$request'`n$source")
$json = & $script

if ($json -notmatch '^\[') { throw 'List did not return a JSON array.' }
$connections = ConvertFrom-Json -InputObject $json
if ($connections.Count -eq 0) { throw 'The fixture needs an eligible connected hardware adapter.' }
foreach ($connection in $connections) {
    if ([guid]::ParseExact($connection.adapter, 'D') -eq [guid]::Empty -or
        [guid]::ParseExact($connection.network, 'D') -eq [guid]::Empty) {
        throw 'List returned an empty adapter or network GUID.'
    }
}
Write-Output 'PASS #6624: List returned connected hardware with adapter and network GUIDs.'
