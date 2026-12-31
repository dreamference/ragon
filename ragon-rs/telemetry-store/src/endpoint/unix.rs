//! `<component>.sock`, mode 0600, in a folder of mode 0700. The kernel says who is at the other end.

use crate::Config;
use std::fs::{self, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};

const ROOT: u32 = 0;
/// The one component that may be another account: a Linux node starts the engine's container without
/// `--user`. Root reads every file of this account anyway, so letting it in gives it nothing more.
const RUNS_AS_ROOT: &str = "engine";

/// Whether a peer of this account may write to the component's endpoint. One that the kernel does not
/// name may not, and root only on Linux, whatever the store was told.
pub fn peer_allowed(
    store_uid: u32,
    peer_uid: Option<u32>,
    component: &str,
    engine_peer_root: bool,
) -> bool {
    peer_uid.is_some_and(|uid| {
        let root_writes = cfg!(target_os = "linux") && engine_peer_root;
        uid == store_uid || (root_writes && component == RUNS_AS_ROOT && uid == ROOT)
    })
}

/// A socket that listens. Dropping it removes the socket, if it is still the one made here.
pub(crate) struct Endpoint {
    pub(crate) component: &'static str,
    listener: UnixListener,
    path: PathBuf,
    made: (u64, u64),
    store_uid: u32,
    engine_peer_root: bool,
}

impl Endpoint {
    /// The caller holds the folder's lock, and the folder is this account's own.
    pub(crate) fn bind(config: &Config, component: &'static str) -> io::Result<Endpoint> {
        let path = config.dir.join(format!("{component}.sock"));
        let said = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
        remove_dead(&path).map_err(said)?;
        let listener = UnixListener::bind(&path).map_err(said)?;
        let found = fs::symlink_metadata(&path).map_err(said)?;
        let endpoint = Endpoint {
            component,
            listener,
            path: path.clone(),
            made: (found.dev(), found.ino()),
            store_uid: found.uid(),
            engine_peer_root: config.engine_peer_root,
        };
        fs::set_permissions(&path, Permissions::from_mode(0o600)).map_err(said)?;
        Ok(endpoint)
    }

    /// The next peer; `None` for one that may not write here.
    pub(crate) async fn accept(&mut self) -> io::Result<Option<Conn>> {
        let (stream, _) = self.listener.accept().await?;
        let peer = peer_uid(&stream);
        let allowed = peer_allowed(self.store_uid, peer, self.component, self.engine_peer_root);
        Ok(allowed.then_some(Conn(stream)))
    }
}

#[cfg(target_vendor = "apple")]
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;

    // The UID remains available after close, even when a peer PID lookup fails.
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the stream owns the fd and both output pointers are writable.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    (result == 0).then_some(uid)
}

#[cfg(not(target_vendor = "apple"))]
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    stream.peer_cred().ok().map(|peer| peer.uid())
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        let found = fs::symlink_metadata(&self.path);
        if found.is_ok_and(|found| (found.dev(), found.ino()) == self.made) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes the socket of a store that was ended by force. Anything else in the place is not ours and stays.
fn remove_dead(path: &Path) -> io::Result<()> {
    let found = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        found => found?,
    };
    // A datagram socket never gets into the queue of a stream listener, so a live one sees nothing of it.
    let dead = found.file_type().is_socket()
        && UnixDatagram::unbound()?
            .connect(path)
            .is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused);
    if dead {
        fs::remove_file(path)
    } else {
        Err(io::Error::new(
            ErrorKind::AddrInUse,
            "in use by a file or a socket that is not this store's",
        ))
    }
}

pub(crate) struct Conn(UnixStream);

impl Conn {
    /// Reads what is there, or waits for it. Giving up the wait loses nothing.
    pub(crate) async fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer).await
    }
}
