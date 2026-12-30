# est_minutes=40 needs=clean-install platform=windows scope=platform-specific
# Reinvoke on the same guest and RUN_EVIDENCE after each requested restart.
# RUN_TEST_INTERFACE names its only connected, Public wired interface.
# The guest must expose the supported graphics driver and an unset page file.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
function Blocked([string]$Why) {
    Write-Output "BLOCKED issue=4913 needs=$Why"
    exit 75
}
function Require([bool]$Condition, [string]$Why) {
    if (!$Condition) { throw $Why }
}
function Boot {
    (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime().ToString('o')
}
function Connection {
    @(Get-NetConnectionProfile | Where-Object InterfaceAlias -CEQ $env:RUN_TEST_INTERFACE)
}
function Rules {
    @(Get-NetFirewallRule -PolicyStore PersistentStore -Name 'Ragon-Node-ragon-node-TCP-Setup-*' -ErrorAction SilentlyContinue)
}
function PageFiles {
    $key = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management'
    @((Get-ItemProperty -LiteralPath $key -Name PagingFiles).PagingFiles)
}
function Graphics {
    $output = @(& $graphicsProbe read)
    $present = @($output -cmatch '^present_mib [0-9]+$')
    Require ($LASTEXITCODE -eq 0 -and $present.Count -eq 1) 'The graphics driver did not return one current setting'
    [int]($present[0].Split(' ')[1])
}
function Save-State {
    [IO.File]::WriteAllText("$journal.new", ($state | ConvertTo-Json -Depth 6))
    Move-Item -LiteralPath "$journal.new" -Destination $journal -Force
}
function Run-Installer([string]$Log, [string[]]$Arguments) {
    $null | & powershell.exe -NoProfile -NonInteractive -File $installer @Arguments > $Log
    Require ($LASTEXITCODE -eq 0) "Installer failed. See $(Split-Path -Leaf $Log)."
}
function PageFiles-Match($Expected) {
    ((PageFiles) -join "`n") -ceq (@($Expected) -join "`n")
}

if ([Environment]::OSVersion.Platform -ne 'Win32NT' -or $env:RUN_PLATFORM -cne 'windows') {
    Blocked 'native Windows'
}
if ($env:RUN_DISPOSABLE_WINDOWS -cne '1') { Blocked 'throwaway Windows guest attestation' }
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { Blocked 'administrator' }
if (!$env:RUN_KIT -or !$env:RUN_EVIDENCE -or !$env:RUN_TEST_INTERFACE) {
    Blocked 'RUN_KIT, persistent RUN_EVIDENCE and a wired RUN_TEST_INTERFACE'
}

$result = 'FAIL'
$ownsNode = $false
try {
    Require ($env:RUN_ISSUE -ceq '4913' -and $env:RUN_HEAD -cmatch '^[0-9a-f]{40}$') 'Invalid run issue or head'
    $kit = (Resolve-Path -LiteralPath $env:RUN_KIT).Path
    $manifest = Get-Content -LiteralPath (Join-Path $kit 'manifest.json') -Raw | ConvertFrom-Json
    Require ($manifest.head -ceq $env:RUN_HEAD -and $manifest.platform -ceq 'windows') 'Kit head or platform differs'
    Require ($manifest.version -cmatch '^[0-9]+(\.[0-9]+)+(-rc[0-9]+)?$') 'The kit must name its release version'
    $installer = Join-Path $kit 'install.ps1'
    $reference = Join-Path $kit 'bin\ragon.exe'
    if (!(Test-Path -LiteralPath $installer) -or !(Test-Path -LiteralPath $reference)) {
        Blocked 'offline node install assets and unpacked kit launcher'
    }
    $evidence = (New-Item -ItemType Directory -Force -Path $env:RUN_EVIDENCE).FullName
    $journal = Join-Path $evidence '4913-state.json'
    $graphicsProbe = Join-Path $evidence 'ragon-graphics-memory.exe'
    $node = Join-Path $env:SystemDrive 'Program Files\Ragon'
    $settings = Join-Path $env:SystemDrive 'Program Files\Ragon-Node-Settings'
    $launcher = Join-Path $node 'current\bin\ragon.exe'
    $install = @('-Role', 'node', '-Source', $kit, '-Version', $manifest.version, '-NoModel', '-NoSshd',
                 '-NoWeb', '-NoApp', '-NoPath', '-NoSandbox')
    $uninstall = @('-Role', 'node', '-Uninstall', '-RemoveData', '-NoSshd', '-HostSetup')
    if (!(Test-Path -LiteralPath $journal)) {
        $network = @(Connection)
        if ((Get-Service -Name 'ragon-node' -ErrorAction SilentlyContinue) -or
            (Test-Path -LiteralPath $node) -or (Test-Path -LiteralPath $settings) -or @(Rules).Count) {
            Blocked 'clean Windows node guest'
        }
        if ($network.Count -ne 1 -or $network[0].NetworkCategory -ne 'Public' -or
            @(Get-NetConnectionProfile).Count -ne 1) {
            Blocked 'one Public wired network on the disposable guest'
        }
        $ownsNode = $true
        Run-Installer (Join-Path $evidence 'install.log') $install
        Require ((Get-FileHash $launcher).Hash -ceq (Get-FileHash $reference).Hash) 'Installed launcher differs from kit'
        Copy-Item -LiteralPath (Join-Path $node 'current\engine\ragon-graphics-memory.exe') -Destination $graphicsProbe
        $plan = @(& $launcher server setup --plan)
        $plan | Set-Content -LiteralPath (Join-Path $evidence 'plan.log')
        if ($LASTEXITCODE -ne 3 -or ($plan -join "`n") -notmatch '(?m)^\s+graphics memory: .* now, .* after\.' -or
            ($plan -join "`n") -notmatch '(?m)^\s+page file: .* a fixed [0-9]+ MB after') {
            Run-Installer (Join-Path $evidence 'cleanup.log') $uninstall
            Remove-Item -LiteralPath $graphicsProbe
            Blocked 'supported graphics driver with both graphics memory and page file requiring setup'
        }
        Require (@(Connection)[0].NetworkCategory -eq 'Public' -and @(Rules).Count -eq 0) 'Unattended preview changed the network'
        $state = [pscustomobject]@{
            head = $env:RUN_HEAD; interface = $env:RUN_TEST_INTERFACE; boot = Boot; phase = 'applied'
            graphics = Graphics; page_files = @(PageFiles)
        }
        Save-State
        & $launcher server setup --yes > (Join-Path $evidence 'consent.log')
        Require ($LASTEXITCODE -eq 0) 'The single consent did not complete setup'
        Blocked 'post-setup restart on the same guest'
    }

    $state = Get-Content -LiteralPath $journal -Raw | ConvertFrom-Json
    Require ($state.head -ceq $env:RUN_HEAD -and $state.interface -ceq $env:RUN_TEST_INTERFACE) 'Run journal has different inputs'
    $ownsNode = $true
    if ((Boot) -ceq $state.boot) { Blocked 'requested restart on the same guest' }
    $network = @(Connection)
    Require ($network.Count -eq 1) 'The fixture network disappeared'
    if ($state.phase -ceq 'applied') {
        $report = Get-Content -LiteralPath (Join-Path $evidence 'consent.log') -Raw
        Require ([regex]::Matches($report, 'What this node needs of its computer:').Count -eq 1) 'Expected exactly one consent report'
        $memory = Get-Content -LiteralPath (Join-Path $settings 'memory.json') -Raw | ConvertFrom-Json
        $rule = @(Rules)
        Require ($memory.set.graphics_option_mib -and $memory.set.graphics_option_mib -ne $state.graphics -and
                 (Graphics) -eq $memory.set.graphics_option_mib) 'Graphics memory did not change to the requested value'
        Require (!(PageFiles-Match $state.page_files) -and (PageFiles-Match $memory.set.page_files)) 'Page file configuration did not change to the requested value'
        $allocated = (Get-CimInstance Win32_PageFileUsage | Measure-Object AllocatedBaseSize -Sum).Sum
        Require ($allocated -ge $memory.set.page_total_mib) 'The active page file is smaller than the reported total'
        Require ($network[0].NetworkCategory -eq 'Private' -and $rule.Count -eq 1) 'Expected a Private profile and exactly one new node rule'
        $port = $rule[0] | Get-NetFirewallPortFilter
        $interface = $rule[0] | Get-NetFirewallInterfaceFilter
        $address = $rule[0] | Get-NetFirewallAddressFilter
        $application = $rule[0] | Get-NetFirewallApplicationFilter
        Require ($rule[0].Enabled -eq 'True' -and $rule[0].Direction -eq 'Inbound' -and $rule[0].Action -eq 'Allow' -and
                 $rule[0].Profile -eq 'Private' -and $port.Protocol -eq 'TCP' -and $port.LocalPort -eq '8000' -and
                 $interface.InterfaceAlias -eq $env:RUN_TEST_INTERFACE -and $address.RemoteAddress -eq 'LocalSubnet' -and
                 $application.Program -like "$node\current\*") 'The new firewall rule has the wrong scope'
        $state.boot = Boot
        $state.phase = 'removed'
        Save-State
        Run-Installer (Join-Path $evidence 'uninstall.log') $uninstall
        Blocked 'post-uninstall restart on the same guest'
    }

    Require ($state.phase -ceq 'removed') 'Unexpected run journal phase'
    Require ($network[0].NetworkCategory -eq 'Public' -and @(Rules).Count -eq 0) 'Uninstall did not restore the network or firewall'
    Require ((Graphics) -eq $state.graphics -and (PageFiles-Match $state.page_files)) 'Uninstall did not restore graphics memory and the page file'
    Require (!(Get-ScheduledTask -TaskName 'Ragon network setup' -ErrorAction SilentlyContinue)) 'Uninstall left the network task'
    Require (!(Get-Service -Name 'ragon-node' -ErrorAction SilentlyContinue) -and
             !(Test-Path -LiteralPath $launcher)) 'Uninstall left the node service or launcher'
    Remove-Item -LiteralPath $graphicsProbe, $journal
    $result = 'PASS'
} catch {
    Write-Output "Proof failed: $_"
    if ($ownsNode -and (Test-Path -LiteralPath $launcher)) {
        try {
            Run-Installer (Join-Path $evidence 'cleanup.log') $uninstall
        } catch {
            Write-Output "Guest cleanup failed: $_"
        }
    }
}
Write-Output "RUN-RESULT issue=4913 result=$result platform=windows head=$env:RUN_HEAD needs=clean-install"
exit [int]($result -ne 'PASS')
