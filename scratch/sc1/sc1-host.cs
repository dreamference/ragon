// SC1 probe host (specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md, W4 and row SC1).
//
// A stand-in for the RagonNode service's distribution start: it runs as a Windows service
// ("service <variant>") or as a scheduled task's program ("run <variant>"), records who it runs
// as, then runs <base>\<variant>\payload.cmd under that identity with its output logged, and
// writes a heartbeat every 10 s until it is stopped. The payload is a stand-in loop for the
// rehearsal and the WSL start and keep-alive for the real probe (sc1-probe.ps1 writes both).
// "rights add|remove <account> <right>" grants or removes an LSA logon right for the probe's
// local accounts. C# 5, built on the box by the .NET Framework's csc.exe; no other dependency.
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.ServiceProcess;
using System.Text;
using System.Threading;
using Microsoft.Win32;

public static class Sc1Host
{
    public static readonly string Base = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "RagonSc1");

    [DllImport("advapi32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.U1)]
    private static extern bool AuditEnumeratePerUserPolicy(out IntPtr policies);
    [DllImport("advapi32.dll")]
    private static extern void AuditFree(IntPtr buffer);

    private static int PerUserPolicyCount()
    {
        IntPtr policies;
        if (!AuditEnumeratePerUserPolicy(out policies) || policies == IntPtr.Zero) return 1;
        try
        {
            // POLICY_AUDIT_SID_ARRAY starts with a ULONG UsersCount. No SID list is needed.
            Console.WriteLine(Marshal.ReadInt32(policies));
            return 0;
        }
        finally { AuditFree(policies); }
    }

    public static int Main(string[] args)
    {
        if (args.Length == 1 && args[0] == "audit-user-count") return PerUserPolicyCount();
        if (args.Length >= 2 && args[0] == "service")
        {
            ServiceBase.Run(new Sc1Service(args[1]));
            return 0;
        }
        if (args.Length >= 2 && args[0] == "run")
        {
            Runner r = new Runner(args[1], "task");
            r.Start();
            r.Wait();
            return 0;
        }
        if (args.Length == 4 && args[0] == "rights")
        {
            return Lsa.Change(args[1] == "add", args[2], args[3]);
        }
        Console.Error.WriteLine("usage: sc1-host audit-user-count | service|run <variant> | rights add|remove <account> <right>");
        return 2;
    }

    public static string Now()
    {
        return DateTime.UtcNow.ToString("yyyy-MM-ddTHH:mm:ss'Z'");
    }
}

public class Sc1Service : ServiceBase
{
    private readonly Runner runner;

    public Sc1Service(string variant)
    {
        ServiceName = "RagonSc1-" + variant;
        CanStop = true;
        CanShutdown = true;
        runner = new Runner(variant, "service");
    }

    protected override void OnStart(string[] args) { runner.Start(); }
    protected override void OnStop() { runner.Stop("service stop"); }
    protected override void OnShutdown() { runner.Stop("system shutdown"); }
}

public class Runner
{
    private readonly string variant;
    private readonly string how;
    private readonly string dir;
    private readonly ManualResetEvent stopped = new ManualResetEvent(false);
    private readonly object logLock = new object();
    private Process payload;
    private Thread beat;

    public Runner(string variant, string how)
    {
        this.variant = variant;
        this.how = how;
        dir = Path.Combine(Sc1Host.Base, variant);
    }

    [DllImport("kernel32.dll")]
    private static extern ulong GetTickCount64();

    public void Start()
    {
        Directory.CreateDirectory(dir);
        File.WriteAllText(Path.Combine(dir, "identity.txt"), Identity(), Encoding.UTF8);
        Log("host", "start as " + how + ", host pid " + Process.GetCurrentProcess().Id);
        string cmd = Path.Combine(dir, "payload.cmd");
        if (File.Exists(cmd))
        {
            ProcessStartInfo psi = new ProcessStartInfo("cmd.exe", "/d /c \"" + cmd + "\"");
            psi.UseShellExecute = false;
            psi.CreateNoWindow = true;
            psi.WorkingDirectory = dir;
            psi.RedirectStandardOutput = true;
            psi.RedirectStandardError = true;
            psi.EnvironmentVariables["WSL_UTF8"] = "1";
            psi.StandardOutputEncoding = Encoding.UTF8;
            psi.StandardErrorEncoding = Encoding.UTF8;
            try
            {
                payload = new Process();
                payload.StartInfo = psi;
                payload.Start();
                Drain(payload.StandardOutput, "out");
                Drain(payload.StandardError, "err");
                Log("host", "payload pid " + payload.Id);
            }
            catch (Exception ex)
            {
                Log("host", "payload failed to start: " + ex.Message);
                payload = null;
            }
        }
        else
        {
            Log("host", "no payload.cmd");
        }
        beat = new Thread(Beat);
        beat.IsBackground = true;
        beat.Start();
    }

    public void Wait() { stopped.WaitOne(); }

    public void Stop(string why)
    {
        Log("host", "stop: " + why);
        string stop = Path.Combine(dir, "stop.cmd");
        if (File.Exists(stop)) RunQuiet("cmd.exe", "/d /c \"" + stop + "\"", 60000);
        if (payload != null && !payload.HasExited)
        {
            RunQuiet("taskkill.exe", "/T /F /PID " + payload.Id, 20000);
        }
        stopped.Set();
        WriteBeat();
    }

    private void Beat()
    {
        while (!stopped.WaitOne(0))
        {
            WriteBeat();
            stopped.WaitOne(10000);
        }
    }

    private void WriteBeat()
    {
        string state;
        if (payload == null) state = "payload=none";
        else if (payload.HasExited) state = "payload=exited code=" + payload.ExitCode;
        else state = "payload=alive pid=" + payload.Id;
        string line = Sc1Host.Now() + " uptime_s=" + (GetTickCount64() / 1000) + " " + state +
            " stopped=" + stopped.WaitOne(0) + "\r\n";
        try { File.WriteAllText(Path.Combine(dir, "heartbeat.txt"), line, Encoding.UTF8); } catch (IOException) { }
    }

    private void RunQuiet(string file, string args, int ms)
    {
        try
        {
            ProcessStartInfo psi = new ProcessStartInfo(file, args);
            psi.UseShellExecute = false;
            psi.CreateNoWindow = true;
            psi.EnvironmentVariables["WSL_UTF8"] = "1";
            using (Process p = Process.Start(psi))
            {
                if (!p.WaitForExit(ms)) { p.Kill(); throw new System.TimeoutException(); }
                Log("host", file + " exit " + p.ExitCode);
            }
        }
        catch (Exception ex) { Log("host", file + " failed: " + ex.Message); }
    }

    private const int LogLimit = 1024 * 1024;
    private bool logFull;

    private void Drain(StreamReader reader, string stream)
    {
        Thread thread = new Thread(delegate() {
            char[] buffer = new char[1024];
            StringBuilder line = new StringBuilder();
            try
            {
                int n;
                while ((n = reader.Read(buffer, 0, buffer.Length)) != 0)
                {
                    for (int i = 0; i < n; i++)
                    {
                        if (buffer[i] == '\n') { Log(stream, line.ToString().TrimEnd('\r')); line.Clear(); }
                        else if (line.Length < 4096) { line.Append(buffer[i]); }
                        else { Log("host", "evidence limit exceeded"); return; }
                    }
                }
                if (line.Length != 0) Log(stream, line.ToString());
            }
            catch (IOException) { Log("host", "evidence limit exceeded"); }
            finally { reader.Dispose(); }
        });
        thread.IsBackground = true;
        thread.Start();
    }

    private void Log(string stream, string text)
    {
        lock (logLock)
        {
            try
            {
                if (logFull) return;
                string path = Path.Combine(dir, "payload.log");
                string record = Sc1Host.Now() + " [" + stream + "] " + text.Replace("\0", "") + "\r\n";
                long size = new FileInfo(path).Length;
                if (size + Encoding.UTF8.GetByteCount(record) + 128 > LogLimit || (stream == "host" && text == "evidence limit exceeded"))
                {
                    record = Sc1Host.Now() + " [host] evidence limit exceeded\r\n";
                    logFull = true;
                }
                if (size < LogLimit) File.AppendAllText(path, record, Encoding.UTF8);
            }
            catch (IOException) { }
        }
    }

    private string Identity()
    {
        StringBuilder b = new StringBuilder();
        WindowsIdentity id = WindowsIdentity.GetCurrent();
        b.AppendLine("time=" + Sc1Host.Now());
        b.AppendLine("how=" + how);
        b.AppendLine("variant=" + variant);
        b.AppendLine("user=" + id.Name);
        b.AppendLine("sid=" + id.User);
        b.AppendLine("session=" + Process.GetCurrentProcess().SessionId);
        b.AppendLine("interactive=" + Environment.UserInteractive);
        b.AppendLine("admin=" + new WindowsPrincipal(id).IsInRole(WindowsBuiltInRole.Administrator));
        b.AppendLine("uptime_s=" + (GetTickCount64() / 1000));
        b.AppendLine("USERPROFILE=" + Environment.GetEnvironmentVariable("USERPROFILE"));
        b.AppendLine("LOCALAPPDATA=" + Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData));
        string hkcu;
        try
        {
            using (RegistryKey k = Registry.CurrentUser.CreateSubKey(@"Software\RagonSc1Probe"))
            {
                k.SetValue("probe", Sc1Host.Now());
            }
            Registry.CurrentUser.DeleteSubKeyTree(@"Software\RagonSc1Probe");
            hkcu = "writable";
        }
        catch (Exception ex) { hkcu = "failed: " + ex.Message; }
        b.AppendLine("hkcu=" + hkcu);
        return b.ToString();
    }
}

// LsaAddAccountRights / LsaRemoveAccountRights for one account and one right.
public static class Lsa
{
    [StructLayout(LayoutKind.Sequential)]
    private struct LSA_UNICODE_STRING { public ushort Length; public ushort MaximumLength; public IntPtr Buffer; }

    [StructLayout(LayoutKind.Sequential)]
    private struct LSA_OBJECT_ATTRIBUTES
    {
        public int Length; public IntPtr RootDirectory; public IntPtr ObjectName; public uint Attributes;
        public IntPtr SecurityDescriptor; public IntPtr SecurityQualityOfService;
    }

    [DllImport("advapi32.dll")] private static extern uint LsaOpenPolicy(IntPtr system, ref LSA_OBJECT_ATTRIBUTES attrs, uint access, out IntPtr handle);
    [DllImport("advapi32.dll")] private static extern uint LsaAddAccountRights(IntPtr handle, byte[] sid, LSA_UNICODE_STRING[] rights, uint count);
    [DllImport("advapi32.dll")] private static extern uint LsaRemoveAccountRights(IntPtr handle, byte[] sid, bool all, LSA_UNICODE_STRING[] rights, uint count);
    [DllImport("advapi32.dll")] private static extern uint LsaClose(IntPtr handle);
    [DllImport("advapi32.dll")] private static extern int LsaNtStatusToWinError(uint status);

    public static int Change(bool add, string account, string right)
    {
        SecurityIdentifier sid = account.StartsWith("S-1-", StringComparison.OrdinalIgnoreCase)
            ? new SecurityIdentifier(account)
            : (SecurityIdentifier)new NTAccount(account).Translate(typeof(SecurityIdentifier));
        byte[] bytes = new byte[sid.BinaryLength];
        sid.GetBinaryForm(bytes, 0);
        LSA_OBJECT_ATTRIBUTES attrs = new LSA_OBJECT_ATTRIBUTES();
        IntPtr handle;
        uint st = LsaOpenPolicy(IntPtr.Zero, ref attrs, 0x00000800 | 0x00000010, out handle); // CREATE_ACCOUNT | LOOKUP_NAMES
        if (st != 0) { Console.Error.WriteLine("LsaOpenPolicy: " + new Win32Exception(LsaNtStatusToWinError(st)).Message); return 1; }
        LSA_UNICODE_STRING[] r = new LSA_UNICODE_STRING[1];
        r[0].Buffer = Marshal.StringToHGlobalUni(right);
        r[0].Length = (ushort)(right.Length * 2);
        r[0].MaximumLength = (ushort)(right.Length * 2 + 2);
        try
        {
            st = add ? LsaAddAccountRights(handle, bytes, r, 1) : LsaRemoveAccountRights(handle, bytes, false, r, 1);
        }
        finally { Marshal.FreeHGlobal(r[0].Buffer); LsaClose(handle); }
        int err = LsaNtStatusToWinError(st);
        if (st != 0 && err != 2) { Console.Error.WriteLine("rights: " + new Win32Exception(err).Message); return 1; }
        Console.WriteLine((add ? "granted " : "removed ") + right);
        return 0;
    }
}
