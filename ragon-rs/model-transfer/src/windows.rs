//! The job account owns the transfer. The service alone adopts into the Windows model store.
use crate::Source;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};

// Keep the checked directory name stable until the receiver finishes, including while
// the service is adopting it. A handle opened without FILE_SHARE_DELETE prevents rename.
fn pin_dir(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const READ_ATTRIBUTES: u32 = 0x80;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let handle = std::fs::OpenOptions::new()
        .access_mode(READ_ATTRIBUTES)
        .share_mode(3)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    let meta = handle.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other(
            "expected a plain model checkpoint directory",
        ));
    }
    Ok(handle)
}

fn checkpoint_acl(root: &Path, create: bool) -> io::Result<()> {
    let system =
        std::env::var_os("SystemRoot").filter(|root| std::path::Path::new(root).is_absolute()).ok_or_else(|| io::Error::other("missing SystemRoot"))?;
    let script = r#"
$ErrorActionPreference = 'Stop'
$sid = [Security.Principal.SecurityIdentifier]
$admins = 'S-1-5-32-544'
$system = 'S-1-5-18'
$service = [Security.Principal.NTAccount]::new('NT SERVICE','ragon-node').Translate($sid).Value
$job = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$allowed = @($admins,$system,$service,$job)
$path = $env:RAGON_MODEL_CHECKPOINT
if ($env:RAGON_MODEL_CREATE -eq '1') {
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true,$false)
    foreach ($id in $allowed) {
        $rule = [Security.AccessControl.FileSystemAccessRule]::new(
            [Security.Principal.SecurityIdentifier]::new($id),'FullControl','ContainerInherit,ObjectInherit','None','Allow')
        $acl.AddAccessRule($rule)
    }
    [IO.DirectoryInfo]::new($path).Create($acl)
} else {
    $acl = Get-Acl -LiteralPath $path
    if (-not $acl.AreAccessRulesProtected -or $acl.GetOwner($sid).Value -notin @($admins,$system,$job)) { exit 1 }
    $granted = @()
    foreach ($rule in $acl.GetAccessRules($true,$true,$sid)) {
        if ($rule.AccessControlType -ne 'Allow') { continue }
        $id = $rule.IdentityReference.Value
        if ($id -notin $allowed) { exit 1 }
        $modify = [Security.AccessControl.FileSystemRights]::Modify
        if (($rule.FileSystemRights -band $modify) -eq $modify -and
            [int]$rule.InheritanceFlags -eq 3 -and [int]$rule.PropagationFlags -eq 0) { $granted += $id }
    }
    foreach ($id in $allowed) { if ($id -notin $granted) { exit 1 } }
}
"#;
    let status =
        Command::new(Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NonInteractive", "-NoProfile", "-Command", script])
            .env("RAGON_MODEL_CHECKPOINT", root)
            .env("RAGON_MODEL_CREATE", if create { "1" } else { "0" })
            .stdin(Stdio::null())
            .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(
            "cannot establish the model checkpoint's private ACL",
        ))
    }
}

/// Create a new checkpoint with its protected ACL in the creation call. Existing
/// directories are inspected without changing their permissions or taking ownership.
pub fn open_checkpoint(jobs: &Path) -> io::Result<(std::fs::File, std::fs::File)> {
    let jobs_guard = pin_dir(jobs)?;
    let root = jobs.join("model-resume");
    if !root.try_exists()? {
        checkpoint_acl(&root, true)?;
    }
    let root_guard = pin_dir(&root)?;
    checkpoint_acl(&root, false)?;
    Ok((jobs_guard, root_guard))
}

pub fn adopt(source: &Source, key: &str, tag: &str) -> io::Result<()> {
    // Hand the reconstructed cache stream to this installation's original paired
    // receiver, as the same job account and key. It performs all G10's checks,
    // stages into its private inbox and waits for service adoption.
    let mut child = Command::new(std::env::current_exe()?)
        .args(["node", "serve-job", "--key", tag])
        .env(
            "SSH_ORIGINAL_COMMAND",
            format!("model-receive {key} {}", source.adoption_bytes()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let copied = source.adoption_archive(
        child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing adoption stream"))?,
    );
    if copied.is_err() {
        let _ = child.kill();
    }
    let exit = child.wait()?;
    copied?;
    if !exit.success() {
        return Err(io::Error::other("service did not adopt the staged copy"));
    }
    Ok(())
}
