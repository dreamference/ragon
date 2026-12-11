# Shared by the elevated probe and its read-only checks.
function Read-Lines([string]$Path, [int]$Limit = 1048576) {
    $Stream = [IO.File]::Open($Path, 'Open', 'Read', 'ReadWrite')
    try {
        if ($Stream.Length -gt $Limit) { throw "oversized evidence: $Path" }
        $Bytes = New-Object byte[] ($Limit + 1)
        $Count = 0
        do {
            $N = $Stream.Read($Bytes, $Count, $Bytes.Length - $Count)
            $Count += $N
            if ($Count -gt $Limit) { throw "oversized evidence: $Path" }
        } while ($N -gt 0)
        $Memory = New-Object IO.MemoryStream(,$Bytes)
        $Reader = New-Object IO.StreamReader($Memory)
        try {
            $Memory.SetLength($Count)
            $Lines = 0
            while (-not $Reader.EndOfStream) {
                if (++$Lines -gt 8192) { throw "too many evidence lines: $Path" }
                $Reader.ReadLine()
            }
        } finally { $Reader.Dispose() }
    } finally { $Stream.Dispose() }
}

function Scheduler {
    $Service = New-Object -ComObject Schedule.Service
    $Service.Connect()
    $Service
}

function Probe-TaskFolder($Service) {
    try { $Service.GetFolder($TaskPath.TrimEnd('\')) }
    catch {
        if ($_.Exception.GetBaseException().HResult -ne -2147024894) { throw }
    }
}

function Ensure-TaskFolder($Service) {
    $Folder = Probe-TaskFolder $Service
    if ($Folder) {
        if (-not (Owned "taskfolder" $TaskPath)) { throw "task folder exists without ownership" }
        return
    }
    # CreateFolder fails with ERROR_ALREADY_EXISTS if another creator won.
    $Folder = $Service.GetFolder('\').CreateFolder($TaskPath.Trim('\'))
    if ($Folder.Path -ne $TaskPath.TrimEnd('\')) { throw "task folder creation unverified" }
    $Marker = 'owner-' + [Guid]::NewGuid().ToString('N')
    $Child = $Folder.CreateFolder($Marker)
    if ($Child.Path -ne "$($Folder.Path)\$Marker") { throw 'folder marker creation unverified' }
    Own "taskfolder" $TaskPath $Marker
}

# Task Scheduler has no folder ID. A marker detects deletion and recreation at the same path.
function Remove-OwnedTaskFolder($Service) {
    $Marker = Owned-Extra 'taskfolder' $TaskPath
    if ($Marker -notmatch '^owner-[0-9a-f]{32}$') { throw 'missing task folder marker' }
    $Folder = Probe-TaskFolder $Service
    if (-not $Folder) { throw 'owned task folder is missing' }
    $Children = $Folder.GetFolders(0)
    if ($Children.Count -ne 1 -or $Children.Item(1).Name -ne $Marker) { throw 'task folder contents or ownership changed' }
    $Child = $Children.Item(1)
    if ($Folder.GetTasks(1).Count -or $Child.GetTasks(1).Count -or $Child.GetFolders(0).Count) { throw 'task folder still in use' }
    $Folder.DeleteFolder($Marker, 0)
    $Service.GetFolder('\').DeleteFolder($TaskPath.Trim('\'), 0)
    Disown 'taskfolder' $TaskPath
}

function Task-Object([string]$Name) {
    Get-CimInstance -Namespace 'root/Microsoft/Windows/TaskScheduler' -ClassName MSFT_ScheduledTask -Filter "TaskName='$Name'" -ErrorAction Stop |
        Where-Object { $_.TaskPath -eq $TaskPath } | Select-Object -First 2
}

function Assert-TaskAction($Task, [string]$Exe, [string]$Arguments, [string]$UserSid, [string]$Logon, [string]$Level) {
    $Actions = @($Task.Actions)
    if ($Actions.Count -ne 1 -or $Actions[0].CimClass.CimClassName -ne 'MSFT_TaskExecAction' -or
        $Actions[0].Execute -ne $Exe -or $Actions[0].Arguments -cne $Arguments -or $Actions[0].WorkingDirectory) {
        throw "foreign task action"
    }
    $Logons = @{Password=1; S4U=2; ServiceAccount=5}
    $Levels = @{Limited=0; Highest=1}
    if (-not $UserSid -or (Sid-Of $Task.Principal.UserId) -ne $UserSid -or $Task.Principal.GroupId -or
        [string]$Task.Principal.LogonType -notin $Logon,([string]$Logons[$Logon]) -or
        [string]$Task.Principal.RunLevel -notin $Level,([string]$Levels[$Level])) { throw "foreign task principal" }
}

# Use TASK_CREATE only. Register-ScheduledTask -Force can replace a task created since preflight.
function Register-Exclusive($Definition, [string]$Name, [string]$User, $Password, [int]$Logon) {
    $Service = Scheduler
    $Task = $Service.NewTask(0)
    $Task.Principal.UserId = $User
    $Task.Principal.LogonType = $Logon
    $Task.Principal.RunLevel = [int]($Definition.Principal.RunLevel -eq 'Highest' -or [string]$Definition.Principal.RunLevel -eq '1')
    $Action = $Task.Actions.Create(0) # TASK_ACTION_EXEC
    $Action.Path = $Definition.Actions[0].Execute
    $Action.Arguments = $Definition.Actions[0].Arguments
    if ($Definition.Triggers) { [void]$Task.Triggers.Create(8) } # TASK_TRIGGER_BOOT
    $Task.Settings.ExecutionTimeLimit = 'PT0S'
    $Task.Settings.DisallowStartIfOnBatteries = $false
    $Task.Settings.StopIfGoingOnBatteries = $false
    $Folder = $Service.GetFolder($TaskPath.TrimEnd('\'))
    [void]$Folder.RegisterTaskDefinition($Name, $Task, 2, $User, $Password, $Logon, $null)
}

function Boot-History([datetime]$Boot, [datetime]$Launch, [datetime]$Now) {
    # Audit coverage must extend from this boot through inspection. 4719 is emitted
    # independently of audit policy. Missing boot anchor, loss or changed policy is unknown.
    if ($Launch -le $Boot -or $Launch -gt $Now) { throw "launch outside this boot" }
    $Logon = '{0CCE9215-69AE-11D9-BED3-505054503030}'
    $Audit = Invoke-BoundedNative 'auditpol.exe' @('/get',"/subcategory:$Logon",'/r') 4096
    $Rows = $Audit.Lines
    if ($Audit.Code -ne 0 -or $Rows.Count -ne 2) { throw "logon audit policy unavailable" }
    $Policy = $Rows | ConvertFrom-Csv
    $Fields = @($Policy.PSObject.Properties.Value)
    if ($Fields -notcontains $Logon -or $Fields[-1] -notin '1','3') { throw "successful logon auditing unverified" }
    $Users = Invoke-BoundedNative $Host_ @('audit-user-count') 64
    if ($Users.Code -ne 0 -or $Users.Lines.Count -ne 1 -or $Users.Lines[0] -cne '0') { throw 'per-user audit coverage unverified' }
    # Include changes through the policy reads, even if inspection took several seconds.
    $Filter = @{LogName='Security'; Id=4608,4624,4719,4912,1100,1101,1102,1104,1108,4612; StartTime=$Boot; EndTime=[DateTime]::UtcNow}
    $Events = @(Get-WinEvent -FilterHashtable $Filter -MaxEvents 4097 -ErrorAction Stop)
    if ($Events.Count -gt 4096) { throw "security history exceeds limit" }
    $Anchors = 0
    foreach ($E in $Events) {
        if ($E.Id -notin 4608,4624 -or $E.ProviderName -ne 'Microsoft-Windows-Security-Auditing') { throw "security history interrupted" }
        if ($E.Id -eq 4608) {
            if ($E.TimeCreated.ToUniversalTime() -gt $Launch) { throw "late startup anchor" }
            $Anchors++
        } elseif ($E.TimeCreated.ToUniversalTime() -lt $Launch.AddSeconds(1)) {
            # Include the entire launch second (the host truncates timestamps to seconds).
            $Type = $E.Properties[8].Value
            if ($Type -notin '0','3','4','5','8','9') { throw "interactive or unknown logon before launch" }
        }
    }
    if ($Anchors -ne 1) { throw "missing or ambiguous startup anchor" }
}

function Copy-Bounded($InputStream, $OutputStream, [int]$Limit) {
    $Buffer = New-Object byte[] 16384
    $Count = 0
    while (($N = $InputStream.Read($Buffer, 0, $Buffer.Length)) -gt 0) {
        if ($N -gt $Limit - $Count) { throw 'download exceeds limit' }
        $OutputStream.Write($Buffer, 0, $N)
        $Count += $N
    }
}

function Fetch-Rootfs {
    $Temp = "$Rootfs.$([guid]::NewGuid().ToString('N')).part"
    $OutputStream = [IO.File]::Open($Temp, 'CreateNew', 'Write', 'None')
    try {
        try {
            $Request = [Net.WebRequest]::Create($RootfsUrl)
            $Request.Timeout = 30000
            $Request.ReadWriteTimeout = 30000
            $Response = $Request.GetResponse()
            try {
                if ($Response.ContentLength -gt 32MB) { throw 'download exceeds limit' }
                Copy-Bounded $Response.GetResponseStream() $OutputStream 32MB
            } finally { $Response.Close() }
        } finally { $OutputStream.Dispose() }
        if ((Get-FileHash -LiteralPath $Temp -Algorithm SHA256).Hash -ne $RootfsSha) { throw 'rootfs digest mismatch' }
        [IO.File]::Move($Temp, $Rootfs)
    } finally { [IO.File]::Delete($Temp) }
}

# Windows PowerShell 5.1 lacks ProcessStartInfo.ArgumentList. Quote each argument,
# including backslashes before embedded quotes and before its closing quote.
function Invoke-BoundedNative([string]$File, [string[]]$Arguments, [int]$Limit = 1048576) {
    $Info = New-Object Diagnostics.ProcessStartInfo
    $Info.FileName = $File
    $Info.Arguments = ($Arguments | ForEach-Object { '"' + ($_ -replace '(\\*)"','$1$1\"' -replace '(\\+)$','$1$1') + '"' }) -join ' '
    $Info.UseShellExecute = $false
    $Info.RedirectStandardOutput = $true
    $Info.RedirectStandardError = $true
    $Info.EnvironmentVariables['WSL_UTF8'] = '1'
    $Process = [Diagnostics.Process]::Start($Info)
    try {
        $Text = @( (New-Object Text.StringBuilder), (New-Object Text.StringBuilder) )
        $Readers = @($Process.StandardOutput, $Process.StandardError)
        $Buffers = @( (New-Object 'char[]' 2048), (New-Object 'char[]' 2048) )
        $Pending = @{}
        for ($I = 0; $I -lt 2; $I++) { $Pending[$I] = $Readers[$I].ReadAsync($Buffers[$I], 0, 2048) }
        $Timer = [Diagnostics.Stopwatch]::StartNew()
        $Count = 0
        while ($Pending.Count) {
            $Keys = @($Pending.Keys)
            $Tasks = [Threading.Tasks.Task[]]@($Keys | ForEach-Object { $Pending[$_] })
            $Remaining = [int][Math]::Max(0, 600000 - $Timer.ElapsedMilliseconds)
            $Ready = [Threading.Tasks.Task]::WaitAny($Tasks, $Remaining)
            if ($Ready -lt 0) { throw 'native command timed out' }
            $I = $Keys[$Ready]; $N = $Pending[$I].Result
            if ($N -eq 0) { $Pending.Remove($I); continue }
            $Count += $N
            if ($Count -gt $Limit) { throw 'native output exceeds limit' }
            [void]$Text[$I].Append($Buffers[$I], 0, $N)
            $Pending[$I] = $Readers[$I].ReadAsync($Buffers[$I], 0, 2048)
        }
        if (-not $Process.WaitForExit([int][Math]::Max(0, 600000 - $Timer.ElapsedMilliseconds))) { throw 'native command timed out' }
        $Output_ = ($Text[0].ToString() + "`n" + $Text[1].ToString()).Replace("`0", '')
        $Lines = @($Output_ -split '\r?\n', 8194 | Where-Object { $_.Trim() })
        if ($Lines.Count -gt 8192 -or ($Lines -match "`n")) { throw 'native output exceeds line limit' }
        @{ Code=$Process.ExitCode; Lines=$Lines }
    } finally {
        try { if (-not $Process.HasExited) { $Process.Kill() } } finally { $Process.Dispose() }
    }
}

function Expected-Refusal($Failure) {
    # Access denied, account-to-SID mapping failure, logon type not granted.
    $Failure.Exception.GetBaseException().HResult -in -2147024891,-2147023564,-2147023511
}

function Limit-Inventory {
    [CmdletBinding()]param([Parameter(ValueFromPipeline)]$Item)
    begin { $Count = 0 }
    process {
        if (++$Count -gt 4096) { throw 'snapshot inventory exceeds limit' }
        $Item
    }
}
