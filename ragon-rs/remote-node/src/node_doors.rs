//! The two ports of a node without Python (macOS, Windows) once it follows a primary (FRONTDOOR
//! R35, R36, R58): the link port, where only the primary's certificate is accepted, and the public
//! model port, which then serves this machine alone.
//!
//! The Linux node's gate does both (dreamference/vllm_server/model_gate_report.py and
//! model_gate_service.py). Here the engine itself listens on the network until the node is paired.
//! From then on it listens on loopback at [`ENGINE_PORT_OFFSET`], and [`NodeDoors`] takes over its
//! public port. The caller moves the engine ([`NodeDoors::engine_port`]) and calls
//! [`NodeDoors::follow`] every few seconds.

use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

pub use ragon_supervisor::firewall::{LINK_PORT_OFFSET, port_beside};
use ragon_supervisor::firewall::port_taken;
use ragon_supervisor::json::Value;
use rustls::{ServerConnection, Stream};
use socket2::{Domain, Protocol, Socket, Type};

use crate::cluster_certificate::directory;
use crate::cluster_port::NodePort;
use crate::link_report::{Identity, REPORT_PATH, Report, SEEN_HEADER};
use crate::node_http::{Request, Until, answer, copy, finish};
use crate::primary_only::{Places, object, own_machine, paired, primary, refusal, tell, turn};
use crate::served_model::renamed;

/// As dreamference/config/ports.py: the engine's port on loopback is the model port plus this, the
/// link port the model port plus [`LINK_PORT_OFFSET`].
pub const ENGINE_PORT_OFFSET: u16 = 10_000;
pub const MODEL_PATHS: [&str; 3] = ["/v1/responses", "/v1/chat/completions", "/v1/completions"];
const REQUEST: Duration = Duration::from_secs(10);
/// Not the time of a whole request: a long prompt with images over a slow network takes what it takes.
const SILENCE: Duration = Duration::from_secs(60);
const BODY_LIMIT: usize = 64 << 20;
const RETRY: &str = "Retry-After: 5\r\n";
/// Callers that are not known yet, or are refused, at one time. More are closed at once.
const UNKNOWN_CALLERS: usize = 128;
/// After a refused `accept` (no more files): a moment, not a busy loop.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Where the node listens and where its engine does.
#[derive(Clone, Copy, Debug)]
pub struct Ports {
    /// The address of the model port and of the link port; for every IPv4 address, every IPv6
    /// address too.
    pub address: IpAddr,
    pub model: u16,
    pub link: u16,
    /// The engine's own, on loopback, once the node is paired.
    pub engine: u16,
    /// Whether a caller, by its address and the one it called, is on this machine.
    pub own: fn(IpAddr, IpAddr) -> bool,
    /// How long the primary may be silent in the middle of a request.
    pub silence: Duration,
}

impl Ports {
    /// A node's, from its model port.
    pub fn of(model: u16) -> Ports {
        Ports {
            address: Ipv4Addr::UNSPECIFIED.into(),
            model,
            link: port_beside(model, LINK_PORT_OFFSET),
            engine: port_beside(model, ENGINE_PORT_OFFSET),
            own: own_machine,
            silence: SILENCE,
        }
    }
}

/// The notice of R58: what changed, and where the others go.
const CLOSED: &str = "cluster: this machine is a node of the cluster of {primary} now. Its model port {port} serves only \
    this machine and the primary; other machines use {primary}.";
const OPEN_AGAIN: &str = "cluster: this machine follows no primary now. Its model port {port} serves the network again.";

const UNREADABLE: &str = "cluster: this machine is a node of a cluster, but {reason}. It stays closed to other machines; \
    to pair it again, delete that file first.";

const UNTOLD: &str = "cluster: a web server that another account starts here does not learn whom this machine follows: {reason}";

type Say = Box<dyn Fn(&str) + Send>;

/// The node's two ports.
pub struct NodeDoors {
    home: PathBuf,
    ports: Ports,
    link: Arc<Link>,
    link_port: Vec<Listening>,
    model_port: Vec<Listening>,
    /// What was said last about each port, so that a fault that stays is said once.
    said: [String; 2],
    /// Why the pin could not be read, when that was said last.
    unread: String,
    /// Where the other accounts of this machine read whom the node serves alone.
    public: Option<Places>,
    /// Why that could not be written, when it was said last.
    unwritten: String,
    say: Say,
}

impl NodeDoors {
    /// The ports of the node of the account whose home is `home`; [`NodeDoors::follow`] opens them.
    pub fn new(home: &Path, ports: Ports, identity: Identity, say: Say) -> NodeDoors {
        let link = Link {
            port: NodePort::new(&directory(home)),
            report: Report::new(identity),
            engine: AtomicU16::new(ports.model),
            admitting: AtomicBool::new(true),
            silence: ports.silence,
        };
        NodeDoors { home: home.into(), ports, link: Arc::new(link), link_port: Vec::new(), model_port: Vec::new(), said: Default::default(), unread: String::new(), public: None, unwritten: String::new(), say }
    }

    /// Says in the service's `places`, from now on, whom the node serves alone
    /// ([`tell`]): for a node whose files no other account may read.
    pub fn told_in(mut self, places: Places) -> NodeDoors {
        self.public = Some(places);
        self.tell();
        self
    }

    fn tell(&mut self) {
        let Some(places) = &self.public else { return };
        let unwritten = {
            let _turn = turn();
            tell(&self.home, places).err().unwrap_or_default()
        };
        if unwritten != self.unwritten {
            if !unwritten.is_empty() {
                (self.say)(&UNTOLD.replace("{reason}", &unwritten));
            }
            self.unwritten = unwritten;
        }
    }

    /// Where the engine is to listen, on loopback; None while it serves the network itself.
    pub fn engine_port(&self) -> Option<u16> {
        paired(&self.home).map(|_| self.ports.engine)
    }

    /// Whether the node takes work now; the primary reads it in the report.
    pub fn admit(&self, admitting: bool) {
        self.link.admitting.store(admitting, Ordering::SeqCst);
    }

    /// Opens the link port while the node is paired, and the public model port while the
    /// engine is `moved` off it; closes them otherwise. Both are held before one of them serves:
    /// when another program has one, this call opens neither, and what served before goes on.
    pub fn follow(&mut self, moved: bool) {
        self.link.engine.store(if moved { self.ports.engine } else { self.ports.model }, Ordering::SeqCst);
        self.tell();
        let primary = primary(&self.home);
        let unread = primary.as_ref().and_then(|id| id.as_ref().err()).cloned().unwrap_or_default();
        if unread != self.unread {
            if !unread.is_empty() {
                (self.say)(&UNREADABLE.replace("{reason}", &unread));
            }
            self.unread = unread;
        }
        // Not by the certificate alone: the one of a primary whose pin is gone lets nobody in.
        if primary.is_none() {
            self.link_port.clear();
        }
        let link = (primary.is_some() && self.link_port.is_empty())
            .then(|| self.link.port.config().map_err(Fault::Other).and_then(|_| self.hold(self.ports.link)));
        let model = (moved && self.model_port.is_empty()).then(|| self.hold(self.ports.model));
        let taken = [&link, &model].iter().any(|held| matches!(held, Some(Err(Fault::Taken(_)))));
        let unless_taken = |held: Option<Held>| held.filter(|held| !taken || held.is_err());
        let (link, model) = (unless_taken(link), unless_taken(model));
        if let Some(held) = link {
            let link = self.link.clone();
            let opened = Self::open(held, move |stream, unknown| link.serve(&stream, unknown));
            let open = format!("cluster: the port for the primary is open: {}", self.ports.link);
            self.link_port = self.note(0, &open, self.ports.link, opened);
        }
        if !moved {
            if !std::mem::take(&mut self.model_port).is_empty() {
                self.said[1].clear();
                (self.say)(&OPEN_AGAIN.replace("{port}", &self.ports.model.to_string()));
            }
        } else if let Some(held) = model {
            let front = Front { home: self.home.clone(), engine: self.ports.engine, own: self.ports.own };
            let opened = Self::open(held, move |stream, unknown| front.serve(&stream, unknown));
            let primary = paired(&self.home).unwrap_or_default();
            let closed = CLOSED.replace("{primary}", &primary).replace("{port}", &self.ports.model.to_string());
            self.model_port = self.note(1, &closed, self.ports.model, opened);
        }
    }

    /// The listeners of a port, which nobody serves yet.
    fn hold(&self, port: u16) -> Held {
        listeners(self.ports.address, port).map_err(|error| match error.kind() {
            io::ErrorKind::AddrInUse => Fault::Taken(port_taken(port)),
            _ => Fault::Other(error.to_string()),
        })
    }

    fn open(held: Held, serve: impl Fn(TcpStream, Unknown) + Send + Sync + 'static) -> Result<Vec<Listening>, String> {
        let found = held.map_err(|(Fault::Taken(why) | Fault::Other(why))| why)?;
        let serve = Arc::new(serve);
        let opened: io::Result<_> = found.into_iter().map(|listener| Listening::open(listener, serve.clone())).collect();
        opened.map_err(|error| error.to_string())
    }

    fn note(&mut self, which: usize, open: &str, port: u16, opened: Result<Vec<Listening>, String>) -> Vec<Listening> {
        let line = match &opened {
            Ok(_) => open.to_string(),
            Err(error) => format!("cluster: port {port} did not open: {error}"),
        };
        if line != self.said[which] {
            (self.say)(&line);
            self.said[which] = line;
        }
        opened.unwrap_or_default()
    }
}

/// Why a port is not held: another program has it, or anything else.
enum Fault {
    Taken(String),
    Other(String),
}

type Held = Result<Vec<TcpListener>, Fault>;

/// One place among the callers that are not known yet; given back when it is dropped.
struct Unknown(Arc<AtomicUsize>);

impl Unknown {
    fn take(count: &Arc<AtomicUsize>) -> Option<Unknown> {
        let place = Unknown(count.clone());
        (count.fetch_add(1, Ordering::SeqCst) < UNKNOWN_CALLERS).then_some(place)
    }
}

impl Drop for Unknown {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The listeners of a port. A primary may know this machine by an IPv6 address, so one of every IPv4
/// address gets a twin for IPv6 callers alone, where the machine has IPv6.
fn listeners(address: IpAddr, port: u16) -> io::Result<Vec<TcpListener>> {
    let mut found = vec![TcpListener::bind((address, port))?];
    if address == IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
        match ipv6_only(port) {
            Ok(twin) => found.push(twin),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => return Err(error),
            Err(_) => {}
        }
    }
    Ok(found)
}

fn ipv6_only(port: u16) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(true)?;
    #[cfg(unix)] // as `TcpListener::bind` does
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
    socket.listen(128)?;
    Ok(socket.into())
}

/// An open listener; dropping it closes it. Connections that run go on to their end.
struct Listening {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Listening {
    fn open(listener: TcpListener, serve: Arc<impl Fn(TcpStream, Unknown) + Send + Sync + 'static>) -> io::Result<Listening> {
        let address = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stopped, serve, unknown) = (stop.clone(), serve, Arc::new(AtomicUsize::new(0)));
        let accept = move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(stream) = stream else {
                    std::thread::sleep(ACCEPT_PAUSE);
                    continue;
                };
                let Some(place) = Unknown::take(&unknown) else { continue };
                let serve = serve.clone();
                // A thread that does not start drops the connection.
                let _ = std::thread::Builder::new().name("node-door".into()).spawn(move || serve(stream, place));
            }
        };
        let thread = std::thread::Builder::new().name("node-doors".into()).spawn(accept)?;
        Ok(Listening { address, stop, thread: Some(thread) })
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // `accept` waits for a caller: this is the last one.
        let ip = match self.address.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
            IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
            ip => ip,
        };
        let woken = TcpStream::connect_timeout(&SocketAddr::new(ip, self.address.port()), REQUEST);
        if let (Ok(_), Some(thread)) = (woken, self.thread.take()) {
            let _ = thread.join();
        }
    }
}

fn engine_stream(port: u16) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), REQUEST)?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

fn error_body(message: &str, code: &str) -> Value {
    object([("error", object([("message", Value::str(message)), ("code", Value::str(code))]))])
}

/// The public model port of a paired node.
struct Front {
    home: PathBuf,
    engine: u16,
    own: fn(IpAddr, IpAddr) -> bool,
}

impl Front {
    fn serve(&self, stream: &TcpStream, unknown: Unknown) {
        let _ = stream.set_nodelay(true);
        let own = match (stream.peer_addr(), stream.local_addr()) {
            (Ok(peer), Ok(local)) => (self.own)(peer.ip(), local.ip()),
            _ => return,
        };
        // Read again for each caller: the node may have left its primary a moment ago.
        match paired(&self.home) {
            Some(primary) if !own => refuse(stream, &primary),
            _ => {
                drop(unknown);
                self.relay(stream);
            }
        }
    }

    /// Passes the connection on to the engine as it is, both ways, until both have ended.
    fn relay(&self, stream: &TcpStream) {
        let Ok(engine) = engine_stream(self.engine) else { return };
        let one_way = |mut from: &TcpStream, mut to: &TcpStream| {
            if copy(&mut from, &mut to) {
                let _ = to.shutdown(Shutdown::Write);
            } else {
                let _ = to.shutdown(Shutdown::Both);
                let _ = from.shutdown(Shutdown::Both);
            }
        };
        std::thread::scope(|scope| {
            scope.spawn(|| one_way(stream, &engine));
            one_way(&engine, stream);
        });
    }
}

/// Tells another machine whom to ask instead.
fn refuse(stream: &TcpStream, primary: &str) {
    let mut link = Until::after(stream, REQUEST);
    let Ok(request) = Request::read(&mut link) else { return };
    let mut reply = answer("403 Forbidden", &refusal(primary), "");
    if request.method == "HEAD"
        && let Some(end) = reply.windows(4).position(|window| window == b"\r\n\r\n")
    {
        reply.truncate(end + 4);
    }
    if link.write_all(&reply).is_ok() {
        finish(stream);
    }
}

/// What the link port answers with.
struct Link {
    port: NodePort,
    report: Report,
    engine: AtomicU16,
    admitting: AtomicBool,
    silence: Duration,
}

impl Link {
    fn serve(&self, stream: &TcpStream, unknown: Unknown) {
        let _ = stream.set_nodelay(true);
        // No certificate, or none that can be used: never a reason to speak without TLS.
        let Ok(mut link) = self.port.config().and_then(|config| ServerConnection::new(config).map_err(|error| error.to_string())) else { return };
        let mut early = Until::after(stream, REQUEST);
        while link.is_handshaking() {
            if link.complete_io(&mut early).is_err() {
                return;
            }
        }
        // From here on it is the primary.
        drop(unknown);
        if self.request(&mut link, stream).is_ok() {
            link.send_close_notify();
            let _ = link.complete_io(&mut Until::after(stream, REQUEST));
            finish(stream);
        } else {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn request(&self, link: &mut ServerConnection, stream: &TcpStream) -> io::Result<()> {
        let mut early = Until::after(stream, REQUEST);
        let mut request = Request::read(&mut Stream::new(link, &mut early))?;
        let reply = match (request.method.as_str(), request.path.as_str()) {
            ("POST", path) if MODEL_PATHS.contains(&path) => match self.body(&mut request, link, stream)? {
                Ok(body) => return self.run(&request, &body, link, stream),
                Err(reply) => reply,
            },
            ("GET", REPORT_PATH) => {
                let seen = request.header(SEEN_HEADER).unwrap_or_default();
                let admitting = self.admitting.load(Ordering::SeqCst);
                answer("200 OK", &self.report.read(self.engine.load(Ordering::SeqCst), admitting, seen), "")
            }
            _ => answer("404 Not Found", &error_body("Not found.", "not_found"), ""),
        };
        Stream::new(link, &mut Until::after(stream, REQUEST)).write_all(&reply)
    }

    /// The body of a request to run, or the answer that refuses it.
    fn body(&self, request: &mut Request, link: &mut ServerConnection, stream: &TcpStream) -> io::Result<Result<Vec<u8>, Vec<u8>>> {
        let Some(length) = request.length() else {
            return Ok(Err(answer("411 Length Required", &error_body("The request names no length.", "length_required"), "")));
        };
        if length > BODY_LIMIT {
            return Ok(Err(answer("413 Too Large", &error_body("The request is too large.", "request_too_large"), "")));
        }
        let body = request.body(&mut Stream::new(link, &mut Until::silent_for(stream, self.silence)), length)?;
        if !self.admitting.load(Ordering::SeqCst) {
            return Ok(Err(answer("503 Held", &error_body("This node takes no work while it runs on battery.", "node_held"), RETRY)));
        }
        Ok(Ok(body))
    }

    /// Runs a request on the engine until its end, or until the primary leaves.
    fn run(&self, request: &Request, body: &[u8], link: &mut ServerConnection, stream: &TcpStream) -> io::Result<()> {
        let port = self.engine.load(Ordering::SeqCst);
        let renamed = renamed(body, &self.report.served(port));
        let body = renamed.as_deref().unwrap_or(body);
        let sent = engine_stream(port).and_then(|mut engine| {
            engine.write_all(&request.head_for_engine(body.len()))?;
            engine.write_all(body)?;
            Ok(engine)
        });
        let Ok(engine) = sent else {
            let reply = answer("502 Bad Gateway", &error_body("The model server of this node does not answer.", "bad_gateway"), "");
            return Stream::new(link, &mut Until::after(stream, REQUEST)).write_all(&reply);
        };
        // An answer may think for minutes, so it has no end of its own.
        stream.set_read_timeout(None)?;
        stream.set_write_timeout(None)?;
        std::thread::scope(|scope| {
            // The primary sends nothing after its request, so whatever comes means that it leaves.
            // Then the engine's connection ends too, and the engine stops: its client left.
            scope.spawn(|| {
                let _ = stream.peek(&mut [0u8; 1]);
                let _ = engine.shutdown(Shutdown::Both);
            });
            let mut socket = stream;
            let whole = copy(&mut (&engine), &mut Stream::new(link, &mut socket));
            if whole {
                link.send_close_notify();
                let _ = link.complete_io(&mut Until::after(stream, REQUEST));
            }
            // Wakes the thread above when the answer ended first.
            finish(stream);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ports_are_those_of_the_linux_node() {
        let ports = Ports::of(8000);
        assert_eq!((ports.model, ports.engine, ports.link), (8000, 18000, 18200));
        assert_eq!(Ports::of(60000).link, 49800);
    }
}
