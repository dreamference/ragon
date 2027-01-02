//! `ragon node request` on a node without Python, for tests/test_secondary_pairing_native.py:
//! `pairing_request [--join] [--ports <door>,<model>] <home> <node id> <host key> [<title>|<address>|<port>|<node>]...`.
//! An empty node id or host key is a machine without one.
//!
//! The person's answers come on standard input. What the launcher does to the authorized keys is
//! written to `<home>/steps`, one line for each step; a file `<home>/stop` is Ctrl-C. While there is a
//! file `<home>/key-gone`, the authorized keys hold no key of the primary.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ragon_remote_node::pairing_request::{Console, Flow, Primary, ThisNode};

struct Machine {
    home: PathBuf,
    id: String,
    host_key: String,
    primaries: Vec<Primary>,
}

impl Machine {
    fn step(&self, line: &str) -> Result<(), String> {
        let steps = std::fs::OpenOptions::new().create(true).append(true).open(self.home.join("steps"));
        steps.and_then(|mut steps| writeln!(steps, "{line}")).map_err(|error| error.to_string())
    }
}

impl ThisNode for Machine {
    fn enabled(&self) -> bool {
        true
    }
    fn terminal(&self) -> bool {
        true
    }
    fn home(&self) -> &Path {
        &self.home
    }
    fn node_id(&self) -> Option<String> {
        Some(self.id.clone()).filter(|id| !id.is_empty())
    }
    fn primaries(&self) -> Vec<Primary> {
        self.primaries.clone()
    }
    fn pinned_ca(&self, primary: &str) -> Option<Vec<u8>> {
        std::fs::read(self.home.join(".ragon").join("nodes").join(primary).join("ca.pem")).ok()
    }
    fn refresh_ca(&self, primary: &str, certificate: &[u8]) -> Result<(), String> {
        let path = self.home.join(".ragon").join("nodes").join(primary).join("ca.pem");
        let staging = path.with_extension("tmp");
        std::fs::write(&staging, certificate).and_then(|()| std::fs::rename(staging, path)).map_err(|error| error.to_string())
    }
    fn host_key(&self) -> Option<String> {
        Some(self.host_key.clone()).filter(|key| !key.is_empty())
    }
    fn no_ssh_server(&self) -> String {
        "No SSH server.".into()
    }
    fn key(&self) -> Option<(String, PathBuf)> {
        let private = self.home.join(".ssh").join("ragon-node_ed25519");
        Some((std::fs::read_to_string(private.with_extension("pub")).ok()?.trim().to_string(), private))
    }
    fn account(&self) -> String {
        "fixture".into()
    }
    fn overlay_name(&self) -> Option<String> {
        None
    }
    fn key_tag(&self, _key: &str) -> Result<String, String> {
        Ok("0123456789abcdef".into())
    }
    fn stage(&self, key: &str) -> Result<(), String> {
        self.step(&format!("stage {key}"))
    }
    fn promote(&self, key: &str) -> Result<(), String> {
        if self.home.join("key-gone").exists() {
            return Err("the primary's key is no longer staged here".into());
        }
        self.step(&format!("promote {key}"))
    }
    fn holds(&self, _key: &str) -> Result<bool, String> {
        Ok(!self.home.join("key-gone").exists())
    }
    fn lets_in(&self, _primary: &str) -> Result<bool, String> {
        Ok(!self.home.join("key-gone").exists())
    }
    fn unstage(&self, tag: &str) {
        self.step(&format!("unstage {tag}")).expect("the steps");
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let join = args.first().is_some_and(|first| first == "--join");
    args.drain(..usize::from(join));
    let mut ports = (1, 1); // Closed: 443 and 8000 may be this machine's own.
    if args.first().is_some_and(|first| first == "--ports") {
        let (door, model) = args[1].split_once(',').expect("<door>,<model>");
        ports = (door.parse().expect("a port"), model.parse().expect("a port"));
        args.drain(..2);
    }
    let [home, id, host_key, adverts @ ..] = &args[..] else { panic!("pairing_request <home> <node id> <host key> [advert]...") };
    let primaries = adverts
        .iter()
        .map(|advert| {
            let fields: Vec<&str> = advert.split('|').collect();
            let [title, address, port, node] = fields[..] else { panic!("title|address|port|node") };
            Primary { title: title.into(), address: address.into(), port: port.parse().expect("a port"), node: node.into() }
        })
        .collect();
    let machine = Machine { home: home.into(), id: id.clone(), host_key: host_key.clone(), primaries };
    let stop = Arc::new(AtomicBool::new(false));
    let (asked, pressed) = (machine.home.join("stop"), stop.clone());
    std::thread::spawn(move || {
        loop {
            if std::fs::remove_file(&asked).is_ok() {
                pressed.store(true, Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let console = Console { input: &mut std::io::stdin().lock(), out: &mut std::io::stdout(), stop };
    let flow = Flow::new(&machine, console).waiting(Duration::from_millis(100), Duration::from_secs(60)).at_ports(ports.0, ports.1);
    std::process::exit(if join { flow.joining() } else { flow }.run(false));
}
