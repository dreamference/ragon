# The second reading and the scheduled task of `ragon server setup` on Windows (host_setup_windows.rs).
# As in network_setup_windows.ps1, $setupInput holds the request and the caller runs this with Windows
# PowerShell, without profiles. A network is found here also while it is not connected.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$bytes = [byte[]]::new($setupInput.Length / 2)
for ($i = 0; $i -lt $bytes.Length; $i++) {
    $bytes[$i] = [Convert]::ToByte($setupInput.Substring(2 * $i, 2), 16)
}
$request = ConvertFrom-Json -InputObject ([Text.Encoding]::UTF8.GetString($bytes))

function Get-SetupNetwork {
    $nlm = [Activator]::CreateInstance([type]::GetTypeFromCLSID([guid]'DCB00C01-570F-4A9B-8D69-199FDBA5723B'))
    # 3: the connected and the known networks.
    foreach ($network in $nlm.GetNetworks(3)) {
        if ([guid]$network.GetNetworkId() -eq [guid]$request.network) { return $network }
    }
}

# What the rule allows, in the words of the record; with "changed: " before them when a value that is
# not in the words is no longer the one Ragon gave it.
function Get-SetupRule {
    $rules = @(Get-NetFirewallRule -PolicyStore PersistentStore | Where-Object Name -eq $request.ruleName)
    if ($rules.Count -eq 0) { return 'none' }
    if ($rules.Count -ne 1) { throw 'Several firewall rules have the name.' }
    $rule = $rules[0]
    $port = $rule | Get-NetFirewallPortFilter
    $app = $rule | Get-NetFirewallApplicationFilter
    $addresses = $rule | Get-NetFirewallAddressFilter
    $interfaces = $rule | Get-NetFirewallInterfaceFilter
    $service = $rule | Get-NetFirewallServiceFilter
    $words = "$($port.Protocol) $(@($port.LocalPort) -join ',') for $($app.Program) on $(@($interfaces.InterfaceAlias) -join ',') ($($rule.Profile))"
    $own = $rule.Direction -eq 'Inbound' -and $rule.Action -eq 'Allow' -and [string]$rule.Enabled -eq 'True' -and
        $rule.EdgeTraversalPolicy -eq 'Block' -and $rule.Description -ceq 'Ragon network setup' -and
        [string]$port.RemotePort -eq 'Any' -and $app.Package -in $null, '', 'Any' -and
        [string]$addresses.LocalAddress -eq 'Any' -and [string]$addresses.RemoteAddress -eq 'LocalSubnet' -and
        $service.Service -eq 'Any'
    if ($own) { return $words }
    return "changed: $words"
}

function Get-SetupTask {
    $tasks = @(Get-ScheduledTask | Where-Object { $_.TaskPath -eq '\' -and $_.TaskName -eq $request.task })
    if ($tasks.Count -eq 0) { return 'off' }
    $actions = @($tasks[0].Actions)
    if ($actions.Count -eq 1 -and $actions[0].Execute -eq $request.program -and
        $actions[0].Arguments -ceq $request.arguments -and [string]$tasks[0].State -ne 'Disabled') { return 'on' }
    return 'changed'
}

switch ($request.operation) {
    'Network' {
        $network = Get-SetupNetwork
        $answer = if ($network) { @('Public', 'Private', 'Domain')[[int]$network.GetCategory()] }
    }
    'Rule' { $answer = Get-SetupRule }
    'Task' { $answer = Get-SetupTask }
    'TaskOn' {
        if ((Get-SetupTask) -ne 'off') { throw 'A scheduled task has the name already.' }
        Register-ScheduledTask -TaskPath '\' -TaskName $request.task -Xml $request.xml | Out-Null
        $answer = Get-SetupTask
    }
    default { throw 'Invalid Windows setup operation.' }
}
if ($null -eq $answer) { 'null' } else { ConvertTo-Json -InputObject ([string]$answer) -Compress }
