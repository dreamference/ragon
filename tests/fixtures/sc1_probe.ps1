# Execute the production functions with scheduler, event log and WSL stand-ins.
param([string]$Source, [string]$Temporary)
$ErrorActionPreference = 'Stop'
$Files = Get-ChildItem -LiteralPath $Source -Filter '*.ps1'
foreach ($File in $Files) {
    $Errors_ = $null
    $Ast = [Management.Automation.Language.Parser]::ParseFile($File.FullName, [ref]$null, [ref]$Errors_)
    if ($Errors_.Count) { throw "$($File.Name): $($Errors_[0].Message)" }
    if ($File.Name -eq 'sc1-owner.ps1') { continue }
    foreach ($F in $Ast.EndBlock.Statements) {
        if ($F -is [Management.Automation.Language.FunctionDefinitionAst]) { . ([scriptblock]::Create($F.Extent.Text)) }
    }
}
$Cases = 0
function Refuses([string]$Reason, [scriptblock]$Action) {
    $script:Writes = 0
    try { & $Action | Out-Null } catch {
        if ($_.Exception.Message -notmatch $Reason) { throw }
        if ($Writes) { throw 'mutation before refusal' }
        $script:Cases++; return
    }
    throw "expected refusal: $Reason"
}
$AllVariants = @{svc=@{Kind='service'; Account='probe'}; task=@{Kind='task'; Account='probe'; Logon='Password'}}
$TaskPath = '\RagonSc1\'; $Host_ = 'probe.exe'; $Sid = 'S-1-5-21-99'
function Sid-Of($Account) { if ($Account -eq 'probe') { $Sid } else { 'other' } }
function Owned-Extra { $Sid }; function Owned { $true }; function Stop-Service { $script:Writes++ }
function Stop-ScheduledTask { $script:Writes++ }; function Start-ScheduledTask { $script:Writes++ }
$S = @{PathName='"probe.exe" service svc';StartName='probe'}
function Get-CimInstance { $S }; function Task-Object { $Task }
$A = @{CimClass=@{CimClassName='MSFT_TaskExecAction'};Execute=$Host_;Arguments='run task'}
$P = @{UserId='probe'; LogonType='Password'; RunLevel='Limited'}
$Trigger = @{Enabled=$true;CimClass=@{CimClassName='MSFT_TaskBootTrigger'}}
$Task = @{Principal=$P; Actions=@($A);Triggers=@($Trigger);Settings=@{Enabled=$true}}
if (-not (Variant-Verified svc) -or -not (Variant-Verified task)) { throw 'expected matching registrations' }
$S.PathName = '"other.exe" "probe.exe" service svc'; Refuses 'foreign service command' { Stop-Variant svc }
$S.PathName = '"probe.exe" service svc'; $S.StartName = 'other'; Refuses 'foreign service principal' { Start-Variant svc }
$Task.Actions = @($A,$A); Refuses 'foreign task action' { Start-Variant task }; $Task.Actions = @($A)
$A.Arguments = 'run task extra'; Refuses 'foreign task action' { Stop-Variant task }; $A.Arguments = 'run task'
$A.Execute = 'other.exe'; Refuses 'foreign task action' { Stop-Variant task }; $A.Execute = $Host_
$Trigger.Enabled=$false; Refuses 'startup trigger' { Start-Variant task }; $Trigger.Enabled=$true
foreach ($Field in 'UserId','LogonType','RunLevel') {
    $Original=$P[$Field]; $P[$Field]='other'; Refuses 'foreign task principal' { Stop-Variant task }; $P[$Field]=$Original
}
$F = [pscustomobject]@{Path='\RagonSc1'}
$F | Add-Member ScriptMethod CreateFolder { [pscustomobject]@{Path=($this.Path + '\' + $args[0])} }
$Root = New-Object psobject; $Root | Add-Member ScriptMethod CreateFolder { if ($Race) { throw 'already exists' }; $F }
$Service = New-Object psobject; $Service | Add-Member ScriptMethod GetFolder {
    if ($args[0] -eq '\') { return $Root }
    if ($Denied) { throw 'access denied' }; throw [IO.FileNotFoundException]::new()
}
function Own { $script:Writes++ }
$Denied=$true; Refuses 'access denied' { Ensure-TaskFolder $Service }; $Denied=$false
$Race=$true; Refuses 'already exists' { Ensure-TaskFolder $Service }; $Race=$false
Ensure-TaskFolder $Service; if ($Writes -ne 1) { throw 'successful creation must record exactly once' }
& {
    function Owned-Extra { 'owner-' + ('a' * 32) }
    $Foreign = New-Object psobject; $Foreign | Add-Member ScriptMethod GetFolders { @() }
    $Foreign | Add-Member ScriptMethod DeleteFolder { $script:Writes++ }
    function Probe-TaskFolder { $Foreign }
    Refuses 'ownership changed' { Remove-OwnedTaskFolder $Service }
}
$Boot=[datetime]::UtcNow.AddMinutes(-3); $Launch=$Boot.AddMinutes(1); $Now=$Boot.AddMinutes(3)
$Policy='1'
$Shell = (Get-Process -Id $PID).Path
$Native = Invoke-BoundedNative $Shell @('-NoProfile','-Command',"'hello'") 16
if ($Native.Code -ne 0 -or $Native.Lines[0] -ne 'hello') { throw 'native capture failed' }
Refuses 'output exceeds limit' { Invoke-BoundedNative $Shell @('-NoProfile','-Command',"'x'*256") 64 }
$UserCount='0'; $AuditExit=0
function Invoke-BoundedNative($File,$Arguments) {
    if ($Arguments -contains 'audit-user-count') { return @{Code=$AuditExit;Lines=@($UserCount)} }
    @{Code=0;Lines=@('Machine,Subcategory GUID,Setting Value', "standin,{0CCE9215-69AE-11D9-BED3-505054503030},$Policy")} }
$Anchor=@{Id=4608;ProviderName='Microsoft-Windows-Security-Auditing';TimeCreated=$Boot}
$Events=@($Anchor); function Get-WinEvent($FilterHashtable) { $Events | Where-Object { $FilterHashtable.Id -contains $_.Id } }; Boot-History $Boot $Launch $Now
$Logon=@{Id=4624;ProviderName=$Anchor.ProviderName;TimeCreated=$Launch.AddSeconds(-1);Properties=(@($null)*8 + @{Value=10})}
$Events=@($Anchor,$Logon); Refuses 'interactive' { Boot-History $Boot $Launch $Now }
$Events=@(); Refuses 'anchor' { Boot-History $Boot $Launch $Now }
$Events=@($Anchor)*4097; Refuses 'exceeds limit' { Boot-History $Boot $Launch $Now }
$Events=@($Anchor,@{Id=4719}); Refuses 'interrupted' { Boot-History $Boot $Launch $Now }
$Events=@($Anchor,@{Id=4912}); Refuses 'interrupted' { Boot-History $Boot $Launch $Now }
$Events=@($Anchor); $UserCount='1'; Refuses 'per-user audit coverage' { Boot-History $Boot $Launch $Now }; $UserCount='0'
$AuditExit=1; Refuses 'per-user audit coverage' { Boot-History $Boot $Launch $Now }; $AuditExit=0
$Events=@($Anchor); $Policy='0'; Refuses 'auditing unverified' { Boot-History $Boot $Launch $Now }
$File=Join-Path $Temporary 'limited.txt'; [IO.File]::WriteAllText($File,'12345')
Refuses 'oversized' { Read-Lines $File 4 }; if ((Read-Lines $File 5) -ne '12345') { throw 'exact byte limit' }
$Guid='{11111111-2222-3333-4444-555555555555}'
$Key=@{PSPath='registry-key';PSChildName=$Guid}; $Info=@{BasePath='C:\owned';DistributionName='SC1-task';Version=2}
function Get-Item { if ($Missing) { throw 'hive unavailable' }; @{Attributes=if ($Redirected) { [IO.FileAttributes]::ReparsePoint } else { [IO.FileAttributes]::Normal }} }; function Test-Path { $true }
function Get-ItemProperty { $Info }; function Get-ChildItem { $Entries }; $Entries=@($Key)
if ((Find-Registration $Sid 'SC1-task' 'C:\owned') -ne $Guid) { throw 'matching registration missed' }
$Info.BasePath='C:\changed'; Refuses 'foreign WSL' { Find-Registration $Sid 'SC1-task' 'C:\owned' }; $Info.BasePath='C:\owned'
$Entries=@($Key,$Key); Refuses 'ambiguous' { Find-Registration $Sid 'SC1-task' 'C:\owned' }
$Entries=@($Key)*257; Refuses 'exceeds limit' { Find-Registration $Sid 'SC1-task' 'C:\owned' }; $Entries=@($Key)
$Missing=$true; Refuses 'hive unavailable' { Find-Registration $Sid 'SC1-task' 'C:\owned' }; $Missing=$false
function Current-Sid { $Owner }; $Owner=$Sid; function wsl.exe { $script:Writes++; $global:LASTEXITCODE=0 }
$Operation='Unregister'; $Directory=$Info.BasePath; $Name='SC1-task'; $Registration=$Guid
$Owner='S-1-5-21-98'; Refuses 'another account' { Invoke-DistroOperation }; $Owner=$Sid
$Info.DistributionName='elsewhere'; Refuses 'another distribution' { Invoke-DistroOperation }; $Info.DistributionName=$Name
$Registration='{aaaaaaaa-2222-3333-4444-555555555555}'; Refuses 'registration changed' { Invoke-DistroOperation }
$Registration=''; Refuses 'missing recorded' { Invoke-DistroOperation }; $Registration=$Guid
$Redirected=$true; Refuses 'redirected WSL' { Invoke-DistroOperation }; $Redirected=$false
Invoke-DistroOperation; if ($Writes -ne 1) { throw 'expected one verified unregister' }
& {
    $Base=$Temporary; $Dir=Join-Path $Base 'task'; [void][IO.Directory]::CreateDirectory($Dir)
    $Payload='wsl'; $Variants=@('task'); $Now=[datetime]::UtcNow
    $Boot=$Now.AddMinutes(-3); $T=$Boot.AddSeconds(15); $Arm=$Boot.AddMinutes(-10).Ticks
    function Get-CimInstance { @{LastBootUpTime=$Boot} }
    function Test-Path($Path) { [IO.File]::Exists($Path) }
    function Owned-Extra { $Arm }; function Variant-Sid { $Sid }
    function Confirm-Distro {}; function Show-Variant {}; function Variant-Verified { $true }
    function Distro-Verified { $Registered }; function Boot-History { if ($Gap) { throw 'audit gap' } }
    function Stamp($Time) { $Time.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ') }
    $Registered=$true; $Gap=$false
    $Identity=@("time=$(Stamp $T)",'variant=task','how=task','user=probe',"sid=$Sid",'session=0','interactive=False','admin=False')
    $IdFile=Join-Path $Dir 'identity.txt'; $Hb=Join-Path $Dir 'heartbeat.txt'; $Log=Join-Path $Dir 'payload.log'
    [IO.File]::WriteAllLines($IdFile,$Identity)
    $Beat="$(Stamp $Now) uptime_s=150 payload=alive pid=1 stopped=False"; [IO.File]::WriteAllText($Hb,$Beat)
    $Samples=@("$(Stamp ($Now.AddSeconds(-30))) [out] distro-alive uptime_s=100.50 kernel=WSL2", "$(Stamp $Now) [out] distro-alive uptime_s=130.50 kernel=WSL2")
    [IO.File]::WriteAllLines($Log,$Samples)
    function Verdict([string]$Expected) {
        $Output_ = @(Phase-AfterBoot)
        if ($Output_.Count -ne 1 -or $Output_[0] -notmatch " VERDICT task $Expected ") { throw "wanted $Expected; got $Output_" }
        if ($Expected -ne 'PASS') { $script:Cases++ }
    }
    Verdict PASS
    foreach ($Field in 'sid','session','interactive','admin','user','variant','how') {
        [IO.File]::WriteAllLines($IdFile,@($Identity -replace "^$Field=.*", "$Field=invalid")); Verdict FAIL
    }
    [IO.File]::WriteAllLines($IdFile,($Identity + 'sid=duplicate')); Verdict FAIL
    [IO.File]::WriteAllLines($IdFile,$Identity)
    [IO.File]::WriteAllText($Hb,$Beat.Replace('payload=alive pid=1','payload=exited code=0')); Verdict FAIL
    [IO.File]::WriteAllText($Hb,$Beat.Replace((Stamp $Now),(Stamp $Boot))); Verdict FAIL
    [IO.File]::WriteAllText($Hb,$Beat.Replace((Stamp $Now),(Stamp $Now.AddMinutes(2)))); Verdict FAIL
    [IO.File]::WriteAllText($Hb,$Beat)
    [IO.File]::WriteAllLines($Log,@($Samples[0],$Samples[1].Replace('130.50','20.00'))); Verdict FAIL
    [IO.File]::WriteAllLines($Log,@($Samples[1],$Samples[0])); Verdict FAIL
    [IO.File]::WriteAllLines($Log,@($Samples[0],$Samples[1].Replace('[out]','[err]'))); Verdict FAIL
    [IO.File]::WriteAllText($Log,('x'*1048577)); Verdict UNKNOWN
    [IO.File]::WriteAllLines($Log,($Samples + "$(Stamp $Now) [host] evidence limit exceeded")); Verdict UNKNOWN
    [IO.File]::WriteAllLines($Log,$Samples)
    $Registered=$false; Verdict FAIL; $Registered=$true
    $Gap=$true; Verdict UNKNOWN; $Gap=$false
    $Arm=$Now.Ticks; Verdict UNKNOWN
}
& {
    $Ledger=Join-Path $Temporary 'ledger'; Save-Ledger @('service|a|x'); Save-Ledger @('task|b|y')
    if ((Read-Lines $Ledger) -ne 'task|b|y') { throw 'atomic ledger replacement' }
    Refuses 'ledger exceeds limit' { Save-Ledger @('x'*16385) }
    if ((Read-Lines $Ledger) -ne 'task|b|y') { throw 'ledger altered on refusal' }; Save-Ledger @()
    $Data=[IO.MemoryStream]::new([byte[]](1,2,3,4,5)); $Sink=[IO.MemoryStream]::new()
    Refuses 'download exceeds limit' { Copy-Bounded $Data $Sink 4 }
    if ($Sink.Length) { throw 'oversized chunk written' }; $Data.Dispose(); $Sink.Dispose()
}
& {
    $Ev=Join-Path $Temporary 'evidence'; $Out=Join-Path $Ev 'preview'; [void][IO.Directory]::CreateDirectory($Out)
    $DryRun=$true; $Stamp='test'; $Baseline=Join-Path $Ev '1-snapshot-before.txt'; [IO.File]::WriteAllText($Baseline,'original')
    $ScriptPath=[IO.Path]::Combine($Source,'sc1-owner.ps1')
    $Ast=[Management.Automation.Language.Parser]::ParseFile((Convert-Path $ScriptPath),[ref]$null,[ref]$null)
    $F=$Ast.EndBlock.Statements | Where-Object Name -eq 'Evidence-File'
    . ([scriptblock]::Create($F.Extent.Text))
    $Preview=Evidence-File '1-snapshot-before'; [IO.File]::WriteAllText($Preview,'preview')
    Refuses 'exist' { Evidence-File '1-snapshot-before' }
    if ([IO.File]::ReadAllText($Baseline) -ne 'original' -or [IO.File]::ReadAllText($Preview) -ne 'preview') { throw 'preview overwrote evidence' }
}
"$Cases negative cases passed"
