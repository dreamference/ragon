# The Rust adapter supplies hex-encoded JSON in $setupInput. Its caller runs this
# script with Windows PowerShell, without profiles, from a protected installation.
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$bytes = [byte[]]::new($setupInput.Length / 2)
for ($i = 0; $i -lt $bytes.Length; $i++) {
    $bytes[$i] = [Convert]::ToByte($setupInput.Substring(2 * $i, 2), 16)
}
$request = ConvertFrom-Json -InputObject ([Text.Encoding]::UTF8.GetString($bytes))

# Windows PowerShell cannot marshal NLM's GUID results through IDispatch.
# Use the typed COM vtable for those two calls. Slots follow the Windows SDK's
# netlistmgr.idl through GetAdapterId and GetNetworkId.
if (-not ('Ragon.NetworkSetup.Ids' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace Ragon.NetworkSetup {
    [ComImport, Guid("DCB00005-570F-4A9B-8D69-199FDBA5723B")]
    [InterfaceType(ComInterfaceType.InterfaceIsDual)]
    interface INetworkConnection {
        [return: MarshalAs(UnmanagedType.Interface)] object GetNetwork();
        [return: MarshalAs(UnmanagedType.VariantBool)] bool IsConnectedToInternet();
        [return: MarshalAs(UnmanagedType.VariantBool)] bool IsConnected();
        int GetConnectivity();
        Guid GetConnectionId();
        Guid GetAdapterId();
    }

    [ComImport, Guid("DCB00002-570F-4A9B-8D69-199FDBA5723B")]
    [InterfaceType(ComInterfaceType.InterfaceIsDual)]
    interface INetwork {
        [return: MarshalAs(UnmanagedType.BStr)] string GetName();
        void SetName([MarshalAs(UnmanagedType.BStr)] string name);
        [return: MarshalAs(UnmanagedType.BStr)] string GetDescription();
        void SetDescription([MarshalAs(UnmanagedType.BStr)] string description);
        Guid GetNetworkId();
    }

    public static class Ids {
        public static string Adapter(object link) {
            return ((INetworkConnection)link).GetAdapterId().ToString("D");
        }

        public static string Network(object network) {
            return ((INetwork)network).GetNetworkId().ToString("D");
        }
    }
}
'@
}

# NLM identifies the Windows profile independently of the adapter GUID. A shared
# NLM network has one category for all its connections and cannot be changed here.
$nlmClass = [type]::GetTypeFromCLSID([guid]'DCB00C01-570F-4A9B-8D69-199FDBA5723B')
$nlm = [Activator]::CreateInstance($nlmClass)
function Get-SetupLinks {
    foreach ($link in $nlm.GetNetworkConnections()) {
        $network = $link.GetNetwork()
        [pscustomobject]@{
            Adapter = [Ragon.NetworkSetup.Ids]::Adapter($link)
            Network = [Ragon.NetworkSetup.Ids]::Network($network)
            Online = $link.IsConnected
            Profile = $network
        }
    }
}

$adapters = @(Get-NetAdapter -IncludeHidden)
$connections = @(Get-SetupLinks)

function Get-SetupConnection($link) {
    $byNetwork = @($connections | Where-Object Network -eq $link.Network)
    $byAdapter = @($connections | Where-Object Adapter -eq $link.Adapter)
    if (!$link.Online -or $byNetwork.Count -ne 1 -or $byAdapter.Count -ne 1) {
        return
    }
    $device = @($adapters | Where-Object { [guid]$_.InterfaceGuid -eq [guid]$link.Adapter })
    if ($device.Count -ne 1 -or $device[0].Status -ne 'Up' -or !$device[0].HardwareInterface) {
        return
    }
    $alias = [string]$device[0].Name
    if (!$alias -or $alias -match '[*?\[\]\x00\r\n]' -or @($adapters | Where-Object Name -eq $alias).Count -ne 1) {
        return
    }
    $interfaceType = [int]$device[0].InterfaceType
    if ($interfaceType -notin 6, 71) {
        return
    }
    [pscustomobject]@{
        adapter = $link.Adapter
        network = $link.Network
        alias = $alias
        name = [string]$link.Profile.GetName()
        wired = $interfaceType -eq 6
        category = [int]$link.Profile.GetCategory()
    }
}

if ($request.operation -eq 'List') {
    ConvertTo-Json -InputObject @(foreach ($link in $connections) { Get-SetupConnection $link }) -Compress
    return
}

$selected = @($connections | Where-Object { $_.Adapter -eq $request.adapter -and $_.Network -eq $request.network })
$observed = if ($selected.Count -eq 1) { Get-SetupConnection $selected[0] }
if ($null -eq $observed) {
    if ($request.operation -ne 'Read') {
        throw 'The selected Windows network connection is unavailable or ambiguous.'
    }
    'null'
    return
}

$profile = switch ($observed.category) {
    0 { 'Private' }
    1 { 'Private' }
    2 { 'Domain' }
    default { throw 'Unknown Windows network category.' }
}
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
$elevated = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)

function Test-ExactSetupRule($rule) {
    if ($rule.Direction -ne 'Inbound' -or $rule.Action -ne 'Allow' -or [string]$rule.Enabled -ne 'True' -or
        [string]$rule.Profile -ne $profile -or $rule.EdgeTraversalPolicy -ne 'Block' -or
        $rule.Description -cne 'Ragon network setup') {
        return $false
    }
    $port = $rule | Get-NetFirewallPortFilter
    $app = $rule | Get-NetFirewallApplicationFilter
    $addresses = $rule | Get-NetFirewallAddressFilter
    $interfaces = $rule | Get-NetFirewallInterfaceFilter
    $service = $rule | Get-NetFirewallServiceFilter
    return ([string]$port.Protocol -eq 'TCP' -and @($port.LocalPort).Count -eq 1 -and
        [string]$port.LocalPort -eq [string]$request.port -and [string]$port.RemotePort -eq 'Any' -and
        $app.Program -eq $request.program -and $app.Package -in $null, '', 'Any' -and
        [string]$addresses.LocalAddress -eq 'Any' -and [string]$addresses.RemoteAddress -eq 'LocalSubnet' -and
        @($interfaces.InterfaceAlias).Count -eq 1 -and [string]$interfaces.InterfaceAlias -eq $observed.alias -and
        $service.Service -eq 'Any')
}

# Read queries fail closed. An effective rule without a matching local rule is a
# collision, as is a local rule whose effective counterpart is absent or different.
$local = @(Get-NetFirewallRule -PolicyStore PersistentStore | Where-Object Name -eq $request.ruleName)
$active = @(Get-NetFirewallRule -PolicyStore ActiveStore -TracePolicyStore | Where-Object Name -eq $request.ruleName)
$state = if ($local.Count -eq 0 -and $active.Count -eq 0) {
    'absent'
} elseif ($local.Count -eq 1 -and $active.Count -eq 1 -and
    [string]$active[0].PolicyStoreSourceType -eq 'Local' -and
    (Test-ExactSetupRule $local[0]) -and (Test-ExactSetupRule $active[0])) {
    'exact'
} else {
    'conflict'
}

if ($request.operation -eq 'Read') {
    $observed | Add-Member -NotePropertyName rule -NotePropertyValue $state
    $observed | Add-Member -NotePropertyName elevated -NotePropertyValue $elevated
    ConvertTo-Json -InputObject $observed -Compress
    return
}

# Refresh the selected link after querying the firewall stores, immediately
# before the write. A reconnect can change which Windows profile owns the link.
$adapters = @(Get-NetAdapter -IncludeHidden)
$connections = @(Get-SetupLinks)
$selected = @($connections | Where-Object { $_.Adapter -eq $request.adapter -and $_.Network -eq $request.network })
$observed = if ($selected.Count -eq 1) { Get-SetupConnection $selected[0] }
if (!$elevated -or $null -eq $observed -or $observed.alias -cne $request.alias -or $observed.name -cne $request.name -or
    $observed.wired -ne $request.wired -or $observed.category -ne $request.category -or
    $state -eq 'conflict' -or ($state -eq 'exact') -ne $request.present) {
    throw 'Windows network or firewall state changed before setup could apply.'
}

switch ($request.operation) {
    'Private' {
        if ($observed.category -ne 0) { throw 'The selected profile is no longer Public.' }
        $selected[0].Profile.SetCategory(1) | Out-Null
    }
    'AddRule' {
        if ($observed.category -notin 1, 2 -or $state -ne 'absent') {
            throw 'The scope or firewall rule state no longer permits creation.'
        }
        New-NetFirewallRule -Name $request.ruleName -DisplayName $request.ruleName -Description 'Ragon network setup' `
            -PolicyStore PersistentStore -Enabled True -Direction Inbound -Action Allow -Protocol TCP `
            -LocalPort $request.port -Program $request.program -Profile $profile -InterfaceAlias $observed.alias `
            -RemoteAddress LocalSubnet -EdgeTraversalPolicy Block | Out-Null
    }
    default { throw 'Invalid Windows network setup operation.' }
}
'null'
