param([string]$Folder, [string]$FailedPath, [string]$Marker)
if ($Marker) {
    $handle = Join-Path $env:RUNNER_TEMP $(if ($env:RUNNER_ARCH -eq 'ARM64') {'handle64a.exe'} else {'handle64.exe'})
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $known = @{}
    $leaf = Split-Path $Folder -Leaf
    Set-Content -LiteralPath "$Marker.ready" -Value ready
    while (!(Test-Path -LiteralPath "$Marker.done") -and $clock.Elapsed.TotalSeconds -lt 240) {
        $at = [DateTime]::UtcNow.ToString("o")
        $phase = if (Test-Path -LiteralPath "$Marker.remove") {'remove'} else {'body'}
        $matches = @(& $handle -accepteula -nobanner $leaf)
        $all = @(Get-CimInstance Win32_Process)
        foreach ($p in $all) {
            if ($p.ProcessId -eq $PID -or $p.Name -like 'handle*.exe') { continue }
            if ($p.Name -eq 'ragon.exe' -or ($p.CommandLine -and $p.CommandLine.IndexOf($leaf, [StringComparison]::OrdinalIgnoreCase) -ge 0)) {
                $known[$p.ProcessId] = $p.CreationDate
            }
        }
        do {
            $count = $known.Count
            foreach ($p in $all) {
                if (!$known.ContainsKey($p.ProcessId) -and $known.ContainsKey($p.ParentProcessId) -and $p.CreationDate -ge $known[$p.ParentProcessId]) { $known[$p.ProcessId] = $p.CreationDate }
            }
        } while ($count -ne $known.Count)
        $live = @(foreach ($p in $all) {
            if ($known.ContainsKey($p.ProcessId) -and $known[$p.ProcessId] -eq $p.CreationDate) {
                "$($p.Name)($($p.ProcessId),parent=$($p.ParentProcessId),start=$($p.CreationDate.ToUniversalTime().ToString('o')))"
            }
        })
        Write-Output "WATCH $at phase=$phase root=$leaf live=$($live -join ' ') handles=$($matches -join ' | ')"
        Start-Sleep -Milliseconds 250
    }
    exit 0
}
$all = @(Get-CimInstance Win32_Process)
$selected = @{}
foreach ($p in $all) {
    if ($p.Name -match '^ragon.*\.exe$' -or ($p.ProcessId -ne $PID -and $p.CommandLine -and $p.CommandLine.IndexOf($Folder, [StringComparison]::OrdinalIgnoreCase) -ge 0)) {
        $selected[$p.ProcessId] = $true
    }
}
do {
    $count = $selected.Count
    foreach ($p in $all) {
        if ($selected.ContainsKey($p.ParentProcessId)) { $selected[$p.ProcessId] = $true }
    }
} while ($count -ne $selected.Count)
foreach ($p in $all) {
    if ($selected.ContainsKey($p.ProcessId)) {
        Write-Output "process pid=$($p.ProcessId) parent=$($p.ParentProcessId) start=$($p.CreationDate.ToUniversalTime().ToString('o')) name=$($p.Name)"
    }
}

# Handle can identify a current-directory handle even when Restart Manager cannot register a directory.
$handle = Join-Path $env:RUNNER_TEMP $(if ($env:RUNNER_ARCH -eq 'ARM64') {'handle64a.exe'} else {'handle64.exe'})
if (Test-Path $handle) { & $handle -accepteula -nobanner $Folder }

Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class FolderOwners {
    [StructLayout(LayoutKind.Sequential)] public struct Identity {
        public uint pid;
        public System.Runtime.InteropServices.ComTypes.FILETIME start;
    }
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] public struct Owner {
        public Identity id;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=256)] public string app;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=64)] public string service;
        public uint type, status, session;
        public int restartable;
    }
    [DllImport("rstrtmgr.dll", CharSet=CharSet.Unicode)] static extern int RmStartSession(out uint session, int flags, StringBuilder key);
    [DllImport("rstrtmgr.dll", CharSet=CharSet.Unicode)] static extern int RmRegisterResources(uint session, uint count, string[] paths, uint apps, IntPtr app, uint services, IntPtr service);
    [DllImport("rstrtmgr.dll")] static extern int RmGetList(uint session, out uint needed, ref uint available, [Out] Owner[] owners, ref uint reasons);
    [DllImport("rstrtmgr.dll")] static extern int RmEndSession(uint session);
    public static void Inspect(string path) {
        uint session;
        int rc = RmStartSession(out session, 0, new StringBuilder(33));
        if (rc != 0) { Console.WriteLine("Restart Manager start=" + rc); return; }
        try {
            rc = RmRegisterResources(session, 1, new[]{path}, 0, IntPtr.Zero, 0, IntPtr.Zero);
            uint needed, available=0, reasons=0;
            Owner[] owners=null;
            if (rc==0) {
                do {
                    rc=RmGetList(session,out needed,ref available,owners,ref reasons);
                    if (rc==234) { available=needed; owners=new Owner[needed]; }
                } while (rc==234);
            }
            Console.WriteLine("Restart Manager path={0} rc={1} count={2}",path,rc,available);
            if(rc==0) for(int i=0;i<available;i++) Console.WriteLine("Restart Manager pid={0} app={1}",owners[i].id.pid,owners[i].app);
        } finally { RmEndSession(session); }
    }
}
'@
@($FailedPath; $Folder; (Get-ChildItem -LiteralPath $Folder -Force -Recurse -ErrorAction SilentlyContinue).FullName) |
    Where-Object { $_ } | Sort-Object -Unique | ForEach-Object { [FolderOwners]::Inspect($_) }
