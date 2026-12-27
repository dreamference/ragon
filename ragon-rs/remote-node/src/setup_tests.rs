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
    stuck_first: bool,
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
        if w.stuck_first && w.running == Some(Running::First) {
            return Err("the process would not exit".into());
        }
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
        // The installer's private folders (on Windows the stage refuses to make them itself).
        std::fs::create_dir_all(&dirs.state).unwrap();
        std::fs::create_dir_all(&dirs.server).unwrap();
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
        crate::record_fault::secret(&self.dirs.state.join(name)).unwrap_or_default()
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
    let written = |name: &str| std::fs::metadata(node.dirs.state.join(name)).unwrap().modified().unwrap();
    let (secret_at, key_at, config_at) = (written(RELAY_SECRET), written(STORE_KEY), std::fs::metadata(node.dirs.server_config()).unwrap().modified().unwrap());
    std::thread::sleep(Duration::from_millis(20));
    let token = node.run(&world, proven).unwrap();
    assert_eq!(token, "year-token-secret-2");
    assert_eq!(node.file(ADMIN_TOKEN).as_deref(), Some("year-token-secret-2"));
    assert_eq!(processes(&calls(&world)), ["stop tunnel", "start supervised"], "no first start on a rerun");
    assert_eq!(node.file(RELAY_SECRET).unwrap(), secret, "the relay secret is kept");
    assert_eq!(node.file(STORE_KEY).unwrap(), key, "the store key is kept, or the store is unreadable");
    assert_eq!(written(RELAY_SECRET), secret_at, "an unchanged secret is not written again");
    assert_eq!(written(STORE_KEY), key_at, "an unchanged store key is not written again");
    assert_eq!(std::fs::metadata(node.dirs.server_config()).unwrap().modified().unwrap(), config_at, "an unchanged configuration is not written again");
    let leftovers: Vec<_> = std::fs::read_dir(&node.dirs.state).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with('.')).collect();
    assert!(leftovers.is_empty(), "no temporary file is left: {leftovers:?}");
}

#[test]
fn a_failed_renewal_on_a_rerun_keeps_the_token_that_works() {
    let node = Node::new("keep");
    let world = Shared::default();
    node.run(&world, proven).unwrap();
    world.borrow_mut().fail_renewal = true;
    let at = std::fs::metadata(node.dirs.state.join(ADMIN_TOKEN)).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(node.run(&world, proven).unwrap(), "year-token-secret-1");
    assert_eq!(std::fs::metadata(node.dirs.state.join(ADMIN_TOKEN)).unwrap().modified().unwrap(), at, "the kept token is not written again");
    assert_eq!(node.file(ADMIN_TOKEN).as_deref(), Some("year-token-secret-1"));
}

#[test]
fn a_set_up_control_plane_whose_token_is_lost_is_refused_and_never_set_up_again() {
    let node = Node::new("lost");
    let world = Shared::default();
    world.borrow_mut().owner = true;
    let err = node.run(&world, proven).unwrap_err();
    assert!(err.0.contains("token is lost") && err.0.contains("remove --purge"), "{}", err.0);
    let calls = calls(&world);
    assert!(!calls.iter().any(|c| c == "POST /api/setup" || c.starts_with("start first")), "{calls:?}");
    assert_eq!(node.file(ADMIN_TOKEN), None);
}

#[test]
fn a_refused_proof_starts_nothing_at_all() {
    // A store with no owner answers /api/setup on any start, the supervised one too, and only a
    // start tells whether the store has its owner: so without the proof no start happens.
    for owner in [false, true] {
        let node = Node::new(if owner { "unproven-rerun" } else { "unproven" });
        let world = Shared::default();
        world.borrow_mut().owner = owner;
        let asked = std::cell::Cell::new(None);
        let err = node
            .run(&world, |program| {
                asked.set(Some(program.to_path_buf()));
                Err("the firewall holds no block for it".into())
            })
            .unwrap_err();
        assert!(err.0.contains("the firewall holds no block for it"), "{}", err.0);
        assert_eq!(asked.take(), Some(node.install.join(control_plane::program_name(false))), "the proof is for the program that would start");
        assert_eq!(calls(&world), Vec::<String>::new(), "nothing started, stopped or asked");
        assert_eq!(world.borrow().running, None);
        assert_eq!((node.file(ADMIN_TOKEN), node.file(STORE_KEY)), (None, None), "nothing written either");
    }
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
fn a_first_start_that_cannot_be_stopped_is_said_even_when_its_setup_also_failed() {
    let node = Node::new("stuck");
    let world = Shared::default();
    {
        let mut w = world.borrow_mut();
        w.fail_renewal = true;
        w.stuck_first = true;
    }
    let err = node.run(&world, proven).unwrap_err();
    assert!(err.0.contains("would not stop") && err.0.contains("would not exit"), "{}", err.0);
    assert_eq!(world.borrow().running, Some(Running::First), "the first start, with its setup switch, still runs");
}

#[test]
fn a_control_plane_that_never_answers_is_reported_and_never_set_up() {
    let node = Node::new("mute");
    let world = Shared::default();
    world.borrow_mut().mute = true;
    let err = node.run(&world, proven).unwrap_err();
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
fn a_store_key_that_cannot_be_read_is_never_replaced_by_a_new_one() {
    let node = Node::new("unreadable-key");
    write_files(&node.stage()).unwrap();
    // Present but not UTF-8: the same read error a locked or unreadable file gives.
    for name in [STORE_KEY, RELAY_SECRET] {
        let path = node.dirs.state.join(name);
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();
        let refused = write_files(&node.stage()).unwrap_err();
        assert!(refused.0.contains(name), "{}", refused.0);
        assert_eq!(std::fs::read(&path).unwrap(), [0xff, 0xfe, 0xfd], "{name} is left as it was");
        std::fs::remove_file(&path).unwrap();
        write_files(&node.stage()).unwrap();
    }
}

#[test]
fn an_empty_secret_is_never_replaced_by_a_new_one() {
    let node = Node::new("empty-secret");
    write_files(&node.stage()).unwrap();
    for name in [STORE_KEY, RELAY_SECRET] {
        let path = node.dirs.state.join(name);
        let whole = std::fs::read(&path).unwrap();
        for text in ["", " \n"] {
            std::fs::write(&path, text).unwrap();
            let refused = write_files(&node.stage()).unwrap_err();
            assert!(refused.0.contains(&path.display().to_string()), "{}", refused.0);
            assert_eq!(std::fs::read(&path).unwrap(), text.as_bytes(), "{name} is left as it was");
        }
        std::fs::write(&path, whole).unwrap();
    }
}

#[test]
fn a_management_token_that_cannot_be_used_is_not_called_lost() {
    let node = Node::new("unusable-token");
    let path = node.dirs.state.join(ADMIN_TOKEN);
    for bytes in [&b"\n"[..], &[0xff, 0xfe]] {
        std::fs::write(&path, bytes).unwrap();
        let world = Shared::default();
        world.borrow_mut().owner = true;
        let refused = node.run(&world, proven).unwrap_err();
        assert!(refused.0.contains(&path.display().to_string()) && !refused.0.contains("is lost"), "{}", refused.0);
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "left as it was");
        let calls = calls(&world);
        assert!(!calls.iter().any(|c| c == "POST /api/setup" || c.starts_with("start first")), "{calls:?}");
    }
}

#[test]
fn base64_is_the_standard_padded_form() {
    for (raw, encoded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
        assert_eq!(base64(raw.as_bytes()), encoded);
    }
    assert_eq!(base64(&[0xfb, 0xff]), "+/8=");
}

/// The control plane's API with a token list holding an old token, and a note, at the moment the
/// old token is deleted, of what `admin-token` holds then.
struct Watching {
    api: Api,
    token_file: PathBuf,
    on_delete: Rc<RefCell<Vec<Option<String>>>>,
}

impl Transport for Watching {
    fn request(&mut self, method: &str, path: &str, body: Option<&str>, token: Option<&str>) -> (u16, String) {
        match (method, path) {
            ("GET", "/api/users/u1/tokens") => (200, r#"[{"id":"old","name":"ragon-node-20261215"},{"id":"p1","name":"ragon-node-20261216"}]"#.into()),
            ("DELETE", "/api/users/u1/tokens/old") => {
                let held = std::fs::read_to_string(&self.token_file).ok().map(|text| text.trim().to_string());
                self.on_delete.borrow_mut().push(held);
                (200, "{}".into())
            }
            _ => self.api.request(method, path, body, token),
        }
    }
}

fn token_held_when_the_old_one_is_deleted(name: &str, runs: usize) -> Vec<Option<String>> {
    let node = Node::new(name);
    let world = Shared::default();
    let seen = Rc::new(RefCell::new(Vec::new()));
    for _ in 0..runs {
        let mut api = Watching { api: Api(world.clone()), token_file: node.dirs.state.join(ADMIN_TOKEN), on_delete: seen.clone() };
        control_plane(&node.stage(), &mut api, &mut Procs(world.clone()), proven).unwrap();
        // The second run's token is the one `admin-token` must hold when the first's goes.
        seen.borrow_mut().push(Some(format!("after run: {}", node.file(ADMIN_TOKEN).unwrap())));
    }
    let seen = seen.borrow().clone();
    seen
}

#[test]
fn a_renewed_token_is_on_disk_before_the_old_one_is_deleted() {
    // The rerun's old token is deleted by the renewal; the token file must already hold the new one.
    let seen = token_held_when_the_old_one_is_deleted("order-rerun", 2);
    let deletions: Vec<&Option<String>> = seen.iter().filter(|s| !s.as_deref().is_some_and(|t| t.starts_with("after run"))).collect();
    assert_eq!(deletions.len(), 2, "each run deletes the old token once: {seen:?}");
    assert_eq!(deletions[1].as_deref(), Some("year-token-secret-2"), "a stop here would lose the way in: {seen:?}");
}

#[test]
fn the_first_setups_year_token_is_on_disk_before_the_day_token_is_deleted() {
    let seen = token_held_when_the_old_one_is_deleted("order-first", 1);
    assert_eq!(seen[0].as_deref(), Some("year-token-secret-1"), "{seen:?}");
}
