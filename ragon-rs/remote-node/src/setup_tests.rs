use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::*;
use crate::control_plane::SETUP_PAT_ENV;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Running {
    Supervised,
    First,
}

/// A control plane as far as the stage sees it: whether it runs and how, whether its store has an
/// owner, the tokens it accepts, and every call in order.
#[derive(Default)]
struct World {
    running: Option<Running>,
    owner: bool,
    valid: Vec<String>,
    made: usize,
    mute: bool,
    fail_renewal: bool,
    calls: Vec<String>,
}

type Shared = Rc<RefCell<World>>;

struct Api(Shared);

impl Transport for Api {
    fn request(&mut self, method: &str, path: &str, _body: Option<&str>, token: Option<&str>) -> (u16, String) {
        let mut w = self.0.borrow_mut();
        if w.running.is_none() || w.mute {
            return (0, String::new());
        }
        w.calls.push(format!("{method} {path}"));
        let authorised = token.is_some_and(|t| w.valid.iter().any(|v| v == t));
        match (method, path) {
            ("GET", "/api/instance") => (200, format!("{{\"setup_required\":{}}}", !w.owner)),
            ("POST", "/api/setup") if w.owner => (412, "{}".into()),
            ("POST", "/api/setup") if w.running == Some(Running::First) => {
                w.owner = true;
                w.valid.push("day-token-secret".into());
                (200, "{\"personal_access_token\":\"day-token-secret\",\"user_id\":\"u1\"}".into())
            }
            ("POST", "/api/setup") => {
                w.owner = true;
                (200, "{\"user_id\":\"u1\"}".into())
            }
            (_, _) if !authorised => (401, "{}".into()),
            ("GET", "/api/users") => (200, "[{\"id\":\"u1\",\"role\":\"owner\"}]".into()),
            ("POST", "/api/users/u1/tokens") if w.fail_renewal => (500, "{}".into()),
            ("POST", "/api/users/u1/tokens") => {
                w.made += 1;
                let plain = format!("year-token-secret-{}", w.made);
                w.valid.push(plain.clone());
                (200, format!("{{\"plain_token\":\"{plain}\",\"personal_access_token\":{{\"id\":\"p{}\"}}}}", w.made))
            }
            ("GET", "/api/users/u1/tokens") => (200, "[]".into()),
            _ => (404, "{}".into()),
        }
    }
}

struct Procs(Shared);

impl Processes for Procs {
    fn stop_tunnel(&mut self) -> Result<(), String> {
        self.0.borrow_mut().calls.push("stop tunnel".into());
        Ok(())
    }
    fn start_supervised(&mut self) -> Result<(), String> {
        let mut w = self.0.borrow_mut();
        w.calls.push("start supervised".into());
        w.running = Some(Running::Supervised);
        Ok(())
    }
    fn start_first(&mut self, command: &Command) -> Result<(), String> {
        let mut w = self.0.borrow_mut();
        let switch = command.env.iter().any(|(k, v)| k == SETUP_PAT_ENV.0 && v == SETUP_PAT_ENV.1);
        w.calls.push(format!("start first (setup switch: {switch})"));
        w.running = Some(Running::First);
        Ok(())
    }
    fn stop_server(&mut self) -> Result<(), String> {
        let mut w = self.0.borrow_mut();
        w.calls.push("stop server".into());
        w.running = None;
        Ok(())
    }
}

struct Node {
    home: PathBuf,
    dirs: RemoteDirs,
    install: PathBuf,
}

impl Node {
    fn new(name: &str) -> Node {
        let home = std::env::temp_dir().join(format!("ragon-setup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dirs = RemoteDirs::unix(&home);
        let install = home.join("install");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join(control_plane::program_name(false)), b"x").unwrap();
        Node { home, dirs, install }
    }

    fn stage(&self) -> Stage<'_> {
        let mut stage = Stage::new(&self.dirs, &self.install, false, "remote.example.test", "relay.example.test", "0123456789abcdef", "20261216");
        stage.ready_within = Duration::ZERO;
        stage
    }

    fn run(&self, world: &Shared, prove: impl FnOnce(&Path) -> Result<Confined, String>) -> Result<String, Refused> {
        control_plane(&self.stage(), &mut Api(world.clone()), &mut Procs(world.clone()), prove)
    }

    fn file(&self, name: &str) -> Option<String> {
        read_private(&self.dirs, name)
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn proven(program: &Path) -> Result<Confined, String> {
    Ok(Confined::for_test(program))
}

fn calls(world: &Shared) -> Vec<String> {
    std::mem::take(&mut world.borrow_mut().calls)
}

fn processes(calls: &[String]) -> Vec<&str> {
    calls.iter().map(String::as_str).filter(|c| !c.starts_with("GET ") && !c.starts_with("POST ")).collect()
}

#[test]
fn a_new_control_plane_gets_its_owner_on_the_first_start_alone_and_keeps_a_year_token() {
    let node = Node::new("new");
    let world = Shared::default();
    let token = node.run(&world, proven).unwrap();
    assert_eq!(token, "year-token-secret-1");
    assert_eq!(node.file(ADMIN_TOKEN).as_deref(), Some("year-token-secret-1"));
    let password = node.file(OWNER_PASSWORD).unwrap();
    assert!(password.len() > 40 && password.ends_with("aA1!"), "a random password with every character class");
    let calls = calls(&world);
    assert_eq!(
        processes(&calls),
        ["stop tunnel", "start supervised", "stop server", "start first (setup switch: true)", "stop server", "start supervised"],
        "{calls:?}"
    );
    let setup = calls.iter().position(|c| c == "POST /api/setup").unwrap();
    let first = calls.iter().position(|c| c.starts_with("start first")).unwrap();
    let after = calls.iter().rposition(|c| c == "start supervised").unwrap();
    assert!(first < setup && setup < after, "the owner is made on the first start, never on the supervised one: {calls:?}");
    assert!(!world.borrow().valid.is_empty() && world.borrow().owner);
}

#[test]
fn a_rerun_renews_the_kept_token_with_no_first_start_and_no_proof() {
    let node = Node::new("rerun");
    let world = Shared::default();
    node.run(&world, proven).unwrap();
    let (secret, key) = (node.file(RELAY_SECRET).unwrap(), node.file(STORE_KEY).unwrap());
    calls(&world);
    let token = node.run(&world, |_| panic!("a rerun must not prove or start the first start")).unwrap();
    assert_eq!(token, "year-token-secret-2");
    assert_eq!(node.file(ADMIN_TOKEN).as_deref(), Some("year-token-secret-2"));
    assert_eq!(processes(&calls(&world)), ["stop tunnel", "start supervised"]);
    assert_eq!(node.file(RELAY_SECRET).unwrap(), secret, "the relay secret is kept");
    assert_eq!(node.file(STORE_KEY).unwrap(), key, "the store key is kept, or the store is unreadable");
}

#[test]
fn a_failed_renewal_on_a_rerun_keeps_the_token_that_works() {
    let node = Node::new("keep");
    let world = Shared::default();
    node.run(&world, proven).unwrap();
    world.borrow_mut().fail_renewal = true;
    assert_eq!(node.run(&world, proven).unwrap(), "year-token-secret-1");
    assert_eq!(node.file(ADMIN_TOKEN).as_deref(), Some("year-token-secret-1"));
}

#[test]
fn a_set_up_control_plane_whose_token_is_lost_is_refused_and_never_set_up_again() {
    let node = Node::new("lost");
    let world = Shared::default();
    world.borrow_mut().owner = true;
    let err = node.run(&world, |_| panic!("no proof is asked for")).unwrap_err();
    assert!(err.0.contains("token is lost") && err.0.contains("remove --purge"), "{}", err.0);
    let calls = calls(&world);
    assert!(!calls.iter().any(|c| c == "POST /api/setup" || c.starts_with("start first")), "{calls:?}");
    assert_eq!(node.file(ADMIN_TOKEN), None);
}

#[test]
fn a_refused_proof_never_starts_the_first_start_and_leaves_no_server_running() {
    let node = Node::new("unproven");
    let world = Shared::default();
    let err = node.run(&world, |_| Err("the firewall holds no block for it".into())).unwrap_err();
    assert!(err.0.contains("the firewall holds no block for it"), "{}", err.0);
    let calls = calls(&world);
    assert!(!calls.iter().any(|c| c.starts_with("start first") || c == "POST /api/setup"), "{calls:?}");
    assert_eq!(world.borrow().running, None, "an unset-up control plane is not left running");
    assert_eq!(node.file(ADMIN_TOKEN), None);
}

#[test]
fn a_failed_renewal_after_the_first_setup_keeps_the_day_token_and_stops_the_first_start() {
    let node = Node::new("dayonly");
    let world = Shared::default();
    world.borrow_mut().fail_renewal = true;
    let err = node.run(&world, proven).unwrap_err();
    assert!(!err.0.contains("secret"), "no token in the error: {}", err.0);
    assert_eq!(node.file(ADMIN_TOKEN).as_deref(), Some("day-token-secret"), "a rerun renews it");
    assert_eq!(world.borrow().running, None, "the first start, with its setup switch, is stopped");
    assert_eq!(processes(&calls(&world)).last(), Some(&"stop server"));
}

#[test]
fn a_control_plane_that_never_answers_is_reported_and_never_set_up() {
    let node = Node::new("mute");
    let world = Shared::default();
    world.borrow_mut().mute = true;
    let err = node.run(&world, |_| panic!("no proof is asked for")).unwrap_err();
    assert!(err.0.contains("did not answer on loopback"), "{}", err.0);
    assert!(!world.borrow().owner);
}

#[test]
fn the_secrets_and_the_configuration_are_private_and_the_configuration_holds_them() {
    let node = Node::new("files");
    let secret = write_files(&node.stage()).unwrap();
    assert_eq!(secret.len(), 64);
    let key = node.file(STORE_KEY).unwrap();
    assert_eq!(key.len(), 44, "base64 of 32 bytes");
    let config = std::fs::read_to_string(node.dirs.server_config()).unwrap();
    assert!(config.contains(&secret) && config.contains(&key));
    assert!(node.dirs.server_data().is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [node.dirs.state.join(RELAY_SECRET), node.dirs.state.join(STORE_KEY), node.dirs.server_config()] {
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "{}", file.display());
        }
        for folder in [&node.dirs.state, &node.dirs.server] {
            assert_eq!(std::fs::metadata(folder).unwrap().permissions().mode() & 0o777, 0o700, "{}", folder.display());
        }
    }
    assert_eq!(write_files(&node.stage()).unwrap(), secret, "made once, then kept");
}

#[test]
fn base64_is_the_standard_padded_form() {
    for (raw, encoded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
        assert_eq!(base64(raw.as_bytes()), encoded);
    }
    assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
}
