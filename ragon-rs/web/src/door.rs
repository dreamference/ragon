//! The web server's end of the primary's door (specs/DREAMFERENCE_FRONTDOOR.md §2.2, R9, R12).
//!
//! The door (`dreamference/node/cluster_door.py`) ends HTTPS on port 443 and passes a connection
//! on through this Unix socket, which only this user can open. The first line says who the client
//! is, so the router sees that client as if it had connected here over HTTPS:
//!
//! `RAGON-DOOR/1 <client> <port> <own address> <port> <authority's SHA-256>\r\n`
//!
//! Over loopback TCP every client on the network would look like a browser on this machine.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::serve::{IncomingStream, Listener};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

use crate::tls::Peer;

/// The socket under the home directory (`cluster_door.py`'s `WEB_SOCKET`).
pub const SOCKET: &str = ".local/state/dreamference/door/web.sock";
const GREETING: &str = "RAGON-DOOR/1";
const GREETING_LIMIT: u64 = 256;
const GREETING_TIMEOUT: Duration = Duration::from_secs(10);
const FINGERPRINT_LEN: usize = 64;
/// Connections greeted but not yet taken by the server.
const BACKLOG: usize = 64;
const SETTINGS: &str = ".config/dreamference/node-advertise.json";
const DEFAULT_NAME: &str = "ragon";
const MAX_LABEL: usize = 63;

/// The cluster's name on the network, for example `ragon.local`, read as `ClusterName.host()`
/// (dreamference/node/cluster_name.py) reads it. Asked again for each request at the door, so a
/// changed name needs no restart here.
pub fn cluster_host(home: &Path) -> String {
    let label = std::fs::read(home.join(SETTINGS))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|settings| settings.get("cluster_name")?.as_str().map(str::to_string))
        .filter(|label| usable(label))
        .unwrap_or_else(|| DEFAULT_NAME.to_string());
    format!("{label}.local")
}

fn usable(label: &str) -> bool {
    (1..=MAX_LABEL).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.bytes().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Listens at `path` for the door, in place of a socket nothing serves any more.
pub fn listen(path: &Path) -> io::Result<UnixListener> {
    if let Some(folder) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    }
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AddrInUse, "another ragon web already serves the door"));
    }
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// The socket's path under `home`.
pub fn socket_path(home: &Path) -> PathBuf {
    home.join(SOCKET)
}

/// Who the door says is there; `None` when the line is not the door's.
fn parse(line: &[u8]) -> Option<Peer> {
    let line = std::str::from_utf8(line).ok()?.strip_suffix("\r\n")?;
    let words: Vec<&str> = line.split(' ').collect();
    let [word, client, client_port, own, own_port, authority] = words[..] else { return None };
    let address = |ip: &str, port: &str| Some(SocketAddr::new(ip.parse::<IpAddr>().ok()?, port.parse().ok()?));
    if word != GREETING || authority.len() != FINGERPRINT_LEN || !authority.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(Peer { address: address(client, client_port)?, interface: Some(address(own, own_port)?), tls: true })
}

/// The connection behind its first line; `None` if that is not the door's or does not come.
async fn greet(stream: UnixStream) -> Option<(BufReader<UnixStream>, Peer)> {
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    let mut first = (&mut stream).take(GREETING_LIMIT);
    tokio::time::timeout(GREETING_TIMEOUT, first.read_until(b'\n', &mut line)).await.ok()?.ok()?;
    parse(&line).map(|peer| (stream, peer))
}

/// A listener that hands the server each connection once the door has said who it is from.
pub struct DoorListener {
    ready: mpsc::Receiver<(BufReader<UnixStream>, Peer)>,
    accepting: tokio::task::JoinHandle<()>,
}

impl DoorListener {
    pub fn new(listener: UnixListener) -> Self {
        let (greeted, ready) = mpsc::channel(BACKLOG);
        let accepting = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    // Out of descriptors: as axum does.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                };
                let greeted = greeted.clone();
                tokio::spawn(async move {
                    if let Some(connection) = greet(stream).await {
                        let _ = greeted.send(connection).await;
                    }
                });
            }
        });
        Self { ready, accepting }
    }
}

impl Drop for DoorListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

impl Listener for DoorListener {
    type Io = BufReader<UnixStream>;
    type Addr = Peer;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(connection) => connection,
            // The accept loop never ends while the listener lives.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

impl axum::extract::connect_info::Connected<IncomingStream<'_, DoorListener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, DoorListener>) -> Self {
        *stream.remote_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(client: &str) -> String {
        format!("{GREETING} {client} 51000 192.168.1.2 443 {}\r\n", "ab".repeat(32))
    }

    #[test]
    fn the_first_line_names_the_client_and_nothing_else_is_taken() {
        let peer = parse(line("192.168.1.9").as_bytes()).unwrap();
        assert_eq!(peer.address, "192.168.1.9:51000".parse().unwrap());
        assert_eq!(peer.interface, Some("192.168.1.2:443".parse().unwrap()));
        assert!(peer.tls);
        assert!(parse(line("fd00::9").as_bytes()).unwrap().address.is_ipv6());
        for bad in ["GET / HTTP/1.1\r\n".to_string(), line("evil"), line("192.168.1.9").replace("/1 ", "/2 "), line("::1").replace("ab", "zz"), line("::1").replace("\r\n", "")] {
            assert!(parse(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_clusters_name_is_ragon_until_an_admin_chooses_another() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(cluster_host(home.path()), "ragon.local");
        let settings = home.path().join(SETTINGS);
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        for (written, host) in [("office-2", "office-2.local"), ("Bad name", "ragon.local"), ("-x", "ragon.local"), ("", "ragon.local")] {
            std::fs::write(&settings, serde_json::json!({ "cluster_name": written }).to_string()).unwrap();
            assert_eq!(cluster_host(home.path()), host);
        }
    }

    #[tokio::test]
    async fn the_socket_is_private_and_a_served_one_is_not_taken() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("door/web.sock");
        let first = listen(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(listen(&path).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        drop(first);
        // A process another test starts holds a copy of the socket until it runs its program.
        let again = (0..100).find_map(|_| {
            listen(&path).inspect_err(|_| std::thread::sleep(Duration::from_millis(50))).ok()
        });
        assert!(again.is_some(), "a socket nothing serves any more is replaced");
    }
}
