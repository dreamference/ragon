use super::*;
use crate::fake::FakeHost;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone)]
enum Reply {
    /// The document, with `{n}` replaced by the pull's number.
    Text(String),
    Exit(i32, &'static str),
    /// A signal ended ssh with this much of the answer read.
    Cut(&'static str),
    Hang,
}

/// Children on the fake clock: each answers after `delay`, or never.
struct Children {
    clock: Rc<Cell<Duration>>,
    delay: Duration,
    replies: RefCell<BTreeMap<String, Reply>>,
    pulls: RefCell<Vec<(Duration, String, Vec<String>)>>,
    routes: RefCell<Vec<(Duration, Vec<String>, bool)>>,
    hosts: Vec<String>,
    live: Rc<Cell<usize>>,
    most: Cell<usize>,
}

struct FakeJob {
    clock: Rc<Cell<Duration>>,
    ends: Option<Duration>,
    output: Option<JobOutput>,
    live: Rc<Cell<usize>>,
    open: bool,
}

impl FakeJob {
    fn close(&mut self) {
        if std::mem::take(&mut self.open) {
            self.live.set(self.live.get() - 1);
        }
    }
}

impl Job for FakeJob {
    fn poll(&mut self) -> io::Result<Option<JobOutput>> {
        if self.ends.is_none_or(|ends| self.clock.get() < ends) {
            return Ok(None);
        }
        self.close();
        Ok(self.output.take())
    }
    fn kill(&mut self) {
        self.close();
    }
    fn try_reap(&mut self) -> bool {
        true
    }
}

impl Children {
    fn new(hosts: &[&str]) -> Self {
        Self {
            clock: Rc::default(),
            delay: Duration::from_millis(200),
            replies: RefCell::default(),
            pulls: RefCell::default(),
            routes: RefCell::default(),
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
            live: Rc::default(),
            most: Cell::new(0),
        }
    }

    fn reply(&self, node: &str, reply: Reply) {
        self.replies.borrow_mut().insert(node.into(), reply);
    }

    fn job(&self, output: Option<JobOutput>) -> Box<dyn Job> {
        self.live.set(self.live.get() + 1);
        self.most.set(self.most.get().max(self.live.get()));
        Box::new(FakeJob {
            clock: self.clock.clone(),
            ends: output.is_some().then(|| self.clock.get() + self.delay),
            output,
            live: self.live.clone(),
            open: true,
        })
    }

    fn times(&self, node: &str) -> Vec<u64> {
        self.pulls
            .borrow()
            .iter()
            .filter(|p| p.1 == node)
            .map(|p| p.0.as_secs())
            .collect()
    }

    /// Steps the puller whenever it asks to be stepped, up to `until` seconds.
    fn run(&self, puller: &mut HealthPuller, store: &mut Store, until: u64) {
        let until = Duration::from_secs(until);
        while self.clock.get() <= until {
            let now = self.clock.get();
            let wake = puller.step(now, &stamp(now), self, Some(&mut *store));
            assert!(wake > now, "the schedule must advance");
            self.clock.set(wake);
        }
    }
}

impl PullHost for Children {
    fn start_pull(&self, node: &str, args: &[String]) -> io::Result<Box<dyn Job>> {
        self.pulls
            .borrow_mut()
            .push((self.clock.get(), node.into(), args.to_vec()));
        let count = self.times(node).len();
        let done = |code, stdout: &str| {
            Some(JobOutput {
                code,
                stdout: stdout.into(),
                stderr: String::new(),
            })
        };
        let output = match &self.replies.borrow()[node] {
            Reply::Text(text) => done(
                Some(0),
                &format!("{}\n", text.replace("{n}", &count.to_string())),
            ),
            Reply::Exit(code, text) => done(Some(*code), text),
            Reply::Cut(text) => done(None, text),
            Reply::Hang => None,
        };
        Ok(self.job(output))
    }

    fn start_routes(&self, nodes: &[String], lookup: bool) -> io::Result<Box<dyn Job>> {
        self.routes
            .borrow_mut()
            .push((self.clock.get(), nodes.to_vec(), lookup));
        let hosts = if lookup { self.hosts.clone() } else { vec![] };
        let routes: BTreeMap<_, _> = nodes
            .iter()
            .map(|node| {
                let options = ["-o", &format!("HostKeyAlias=ragon-node-{node}")].map(String::from);
                (
                    node,
                    serde_json::json!({ "options": options, "user": "peer", "hosts": hosts }),
                )
            })
            .collect();
        Ok(self.job(Some(JobOutput {
            code: Some(0),
            stdout: serde_json::to_string(&routes)?,
            stderr: String::new(),
        })))
    }
}

fn stamp(now: Duration) -> LookupStamp {
    serde_json::from_value(serde_json::json!({ "boot": "b", "uptime": now.as_secs(), "wall": 0 }))
        .unwrap()
}

/// The inventory a primary with these paired nodes and this `config.toml` has.
fn inventory(config: &str, nodes: &[&str]) -> Option<HealthInventory> {
    let dir = "/fixture/.config/dreamference";
    let files: Vec<String> = nodes.iter().map(|n| format!("{n}.json")).collect();
    let mut host = FakeHost {
        home: Some("/fixture".into()),
        ..Default::default()
    }
    .file(&format!("{dir}/config.toml"), config)
    .dir(
        &format!("{dir}/nodes"),
        &files.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    for node in nodes {
        host = host.file(
            &format!("{dir}/nodes/{node}.json"),
            &format!(r#"{{"node":"{node}","name":"n"}}"#),
        );
    }
    health_inventory(&host)
}

const ON: &str = "[features]\nnode_health = true\n";
const ON_WITH_FLEET: &str = "[features]\nnode_health = true\n[monitor.fleet]\nenabled = true\n";
const LEGACY: &str =
    r#"{"node":{"state":"ok"},"items":[{"name":"psi","state":"ok","detail":"calm"}]}"#;

fn versioned(version: u32) -> Reply {
    Reply::Text(format!(
        r#"{{"node":{{"state":"ok"}},"items":[],"health":{{"version":{version},"run":"r","sequence":{{n}},"capabilities":["psi.some_avg60"]}}}}"#
    ))
}

fn started(nodes: &[&str], store: &Store) -> HealthPuller {
    let mut puller = HealthPuller::default();
    puller.set_inventory(inventory(ON, nodes).as_ref(), Some(store));
    puller
}

#[test]
fn mixed_versions_a_cut_pull_and_a_hung_peer_do_not_stall_the_others() {
    let nodes = ["cut", "hung", "legacy", "newer", "same"];
    let children = Children::new(&["fd00::2"]);
    children.reply("cut", Reply::Cut(r#"{"node":{"state":"down"},"it"#));
    children.reply("hung", Reply::Hang);
    children.reply("legacy", Reply::Text(LEGACY.into()));
    children.reply("newer", versioned(2));
    children.reply("same", versioned(1));
    let mut store = Store::in_memory().unwrap();
    let mut puller = started(&nodes, &store);
    children.run(&mut puller, &mut store, 121);

    for (node, version) in [("legacy", 0), ("newer", 2), ("same", 1)] {
        let health = puller.node(node).unwrap();
        assert_eq!((health.miss, health.misses), (None, 0), "{node}");
        assert_eq!(health.snapshot.unwrap().version, version);
        let times = children.times(node);
        assert!(times.len() >= 6, "{node}: {times:?}");
        assert!(
            times.windows(2).all(|w| (15..=30).contains(&(w[1] - w[0]))),
            "{node}: {times:?}"
        );
    }
    let cut = puller.node("cut").unwrap();
    assert_eq!(cut.miss, Some(Miss::Interrupted));
    assert!(cut.snapshot.is_none(), "nothing of a cut answer is used");
    let hung = puller.node("hung").unwrap();
    assert_eq!(hung.miss, Some(Miss::TimedOut));
    assert!(hung.misses >= 5);
}

#[test]
fn many_hung_peers_leave_slots_to_the_answering_ones() {
    let names: Vec<String> = (0..16).map(|n| format!("n{n:02}")).collect();
    let nodes: Vec<&str> = names.iter().map(String::as_str).collect();
    let children = Children::new(&["fd00::2"]);
    for (index, node) in nodes.iter().enumerate() {
        children.reply(node, if index < 8 { Reply::Hang } else { versioned(1) });
    }
    let mut store = Store::in_memory().unwrap();
    let mut puller = started(&nodes, &store);
    children.run(&mut puller, &mut store, 300);
    assert!(
        children.most.get() <= MAX_PULLS + 1,
        "{}",
        children.most.get()
    );
    let pulls = children.pulls.borrow();
    let hung: Vec<Duration> = pulls
        .iter()
        .filter(|p| nodes[..8].contains(&p.1.as_str()) && p.0.as_secs() >= 40)
        .map(|p| p.0)
        .collect();
    for start in &hung {
        let open = hung
            .iter()
            .filter(|other| *other <= start && **other + PULL_TIMEOUT > *start)
            .count();
        assert!(open <= MAX_HUNG_PULLS, "{open} hung pulls at {start:?}");
    }
    for node in &nodes[8..] {
        let late: Vec<u64> = children
            .times(node)
            .into_iter()
            .filter(|t| *t >= 40)
            .collect();
        assert!(
            late.windows(2).all(|w| w[1] - w[0] <= 22),
            "{node}: {late:?}"
        );
        assert_eq!(puller.node(node).unwrap().misses, 0);
    }
}

#[test]
fn a_later_miss_keeps_the_last_whole_snapshot_and_recovery_clears_it() {
    let children = Children::new(&["fd00::2"]);
    children.reply("a", versioned(1));
    let mut store = Store::in_memory().unwrap();
    let mut puller = started(&["a"], &store);
    children.run(&mut puller, &mut store, 5);
    let received = puller.node("a").unwrap().received;
    assert!(received.is_some());
    let cases = [
        (Reply::Cut("{"), Miss::Interrupted),
        (Reply::Exit(255, ""), Miss::Connection),
        (Reply::Exit(1, ""), Miss::NoReport),
        (Reply::Exit(2, ""), Miss::Unsupported),
        (Reply::Text("{\"node\"".into()), Miss::Invalid),
        (
            Reply::Text(
                r#"{"node":{"state":"ok"},"health":{"version":1,"run":"r","sequence":1}}"#.into(),
            ),
            Miss::NotAdvanced,
        ),
    ];
    for (round, (reply, miss)) in cases.into_iter().enumerate() {
        children.reply("a", reply);
        children.run(&mut puller, &mut store, 25 + 20 * round as u64);
        let health = puller.node("a").unwrap();
        assert_eq!((health.miss, health.misses), (Some(miss), round as u32 + 1));
        assert_eq!(health.received, received);
        assert_eq!(health.snapshot.unwrap().position, Some(("r".into(), 1)));
    }
    children.reply("a", versioned(1));
    children.run(&mut puller, &mut store, 145);
    assert_eq!(puller.node("a").unwrap().misses, 0);
}

#[test]
fn the_only_request_is_the_fixed_form() {
    let children = Children::new(&["fd00::2"]);
    children.reply("a", versioned(1));
    let mut store = Store::in_memory().unwrap();
    children.run(&mut started(&["a"], &store), &mut store, 60);
    let pulls = children.pulls.borrow();
    assert!(!pulls.is_empty());
    for (_, _, args) in pulls.iter() {
        assert_eq!(
            args[args.len() - 3..],
            ["--", "peer@fd00::2", "monitor-status"]
        );
        assert!(args.contains(&"HostKeyAlias=ragon-node-a".to_string()));
        assert!(args.contains(&"ControlPath=none".to_string()));
    }
}

#[test]
fn switched_off_nothing_is_scheduled_and_running_pulls_stop() {
    assert_eq!(inventory("[monitor.fleet]\nenabled = true\n", &["a"]), None);
    let children = Children::new(&["fd00::2"]);
    children.reply("a", Reply::Hang);
    let mut store = Store::in_memory().unwrap();
    let mut puller = HealthPuller::default();
    puller.set_inventory(
        inventory("[monitor.fleet]\nenabled = true\n", &["a"]).as_ref(),
        Some(&store),
    );
    children.run(&mut puller, &mut store, 120);
    assert!(children.pulls.borrow().is_empty() && children.routes.borrow().is_empty());

    puller.set_inventory(inventory(ON, &["a"]).as_ref(), Some(&store));
    children.run(&mut puller, &mut store, 145);
    assert_eq!((children.pulls.borrow().len(), children.live.get()), (1, 1));
    puller.set_inventory(None, None);
    assert_eq!(children.live.get(), 0);
    children.run(&mut puller, &mut store, 300);
    assert_eq!(children.pulls.borrow().len(), 1);
}

#[test]
fn a_node_with_a_primary_never_pulls() {
    let dir = "/fixture/.config/dreamference";
    let host = FakeHost {
        home: Some("/fixture".into()),
        ..Default::default()
    }
    .file(&format!("{dir}/config.toml"), ON)
    .file(&format!("{dir}/node-advertise.json"), r#"{"primary":"b"}"#)
    .dir(&format!("{dir}/nodes"), &["b.json"])
    .file(&format!("{dir}/nodes/b.json"), r#"{"node":"b","name":"n"}"#);
    assert_eq!(health_inventory(&host), None);
}

#[test]
fn a_lost_node_is_looked_for_once_an_hour_also_across_a_restart() {
    let children = Children::new(&["fd00::2"]);
    children.reply("a", Reply::Exit(255, ""));
    let mut store = Store::in_memory().unwrap();
    children.run(&mut started(&["a"], &store), &mut store, 1800);
    children.run(&mut started(&["a"], &store), &mut store, 3500);
    let lookups = |c: &Children| c.routes.borrow().iter().filter(|r| r.2).count();
    assert_eq!(lookups(&children), 1);
    assert!(
        children.routes.borrow().len() > 2,
        "the options are read again without a lookup"
    );
    children.run(&mut started(&["a"], &store), &mut store, 4000);
    assert_eq!(lookups(&children), 2);
}

#[test]
fn with_the_fleet_round_on_its_addresses_are_used_and_no_lookup_is_made() {
    let children = Children::new(&["fd00::9"]);
    children.reply("a", versioned(1));
    let mut store = Store::in_memory().unwrap();
    store
        .save_fleet_reach(
            r#"{"a":{"last_good":"[fd00::3]:8000","last_answered":null,"candidates":["[fd00::2]:8000",null],"last_lookup":null}}"#,
            STORE_WAIT,
        )
        .unwrap();
    let mut puller = HealthPuller::default();
    puller.set_inventory(inventory(ON_WITH_FLEET, &["a", "b"]).as_ref(), Some(&store));
    children.run(&mut puller, &mut store, 30);
    assert!(children.routes.borrow().iter().all(|r| !r.2));
    assert_eq!(puller.node("a").unwrap().misses, 0);
    assert_eq!(puller.node("b").unwrap().miss, Some(Miss::NoRoute));
    assert!(
        children.pulls.borrow()[0]
            .2
            .contains(&"peer@fd00::3".to_string())
    );
}

#[test]
fn an_address_that_could_be_an_option_or_a_command_is_dropped() {
    for good in ["127.0.0.1", "fd00::2", "fe80::1%eth0"] {
        assert!(plain_host(good), "{good}");
    }
    for bad in ["", "-oProxyCommand=x", "a b", "h;id", "x@y"] {
        assert!(!plain_host(bad), "{bad}");
    }
}

/// What a shell script answers as a real child of the pull; None when it did not end in 10 s.
#[cfg(unix)]
fn answer_of(script: &str) -> io::Result<Option<JobOutput>> {
    let mut job = ChildJob::start(Command::new("sh").args(["-c", script])).unwrap();
    let start = Instant::now();
    loop {
        match job.poll() {
            Ok(None) if start.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => {
                job.kill();
                return result;
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_real_child_is_read_capped_and_stopped_without_waiting() {
    let output = answer_of("printf hello; exit 3").unwrap().unwrap();
    assert_eq!((output.code, output.stdout.as_str()), (Some(3), "hello"));
    assert!(answer_of("head -c 200000 /dev/zero").is_err());

    let mut job = ChildJob::start(Command::new("sleep").arg("60")).unwrap();
    assert!(job.poll().unwrap().is_none());
    job.kill();
    let start = Instant::now();
    while !job.try_reap() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A node whose sshd starts PowerShell answers a refusal with 1, as a node without a report does.
#[cfg(unix)]
#[test]
fn a_refusal_that_arrives_as_exit_one_is_told_by_its_words() {
    let launcher = "ragon node serve-job: this key may only ask for Ragon node operations (info).";
    let admin =
        "ragon-admin node serve-job: this key may only ask for Ragon node operations (info).";
    let failure = "ragon-admin node serve-job: the status cannot be read.";
    for (words, code, miss) in [
        (launcher.to_owned(), 1, Miss::Unsupported),
        (admin.to_owned(), 1, Miss::Unsupported),
        (
            format!("Warning: a host key\r\n{launcher}\r"),
            1,
            Miss::Unsupported,
        ),
        (launcher.to_owned(), 2, Miss::Unsupported),
        (failure.to_owned(), 1, Miss::NoReport),
        (format!("quoted: {launcher}"), 1, Miss::NoReport),
        (String::new(), 1, Miss::NoReport),
    ] {
        let mut node = Node::default();
        let output = answer_of(&format!("printf '%s\\n' '{words}' >&2; exit {code}"));
        node.answered(
            Duration::ZERO,
            output.map(|output| output.expect("it ended")),
        );
        assert_eq!(node.miss, Some(miss), "{code}: {words}");
    }
}

#[cfg(unix)]
#[test]
fn a_childs_errors_neither_stall_it_nor_spoil_its_answer() {
    let output = answer_of("head -c 300000 /dev/zero >&2; printf hello").unwrap();
    let output = output.expect("errors that nobody reads must not hold the child");
    assert_eq!((output.code, output.stdout.as_str()), (Some(0), "hello"));

    // Something the child left behind still holds its standard error.
    let start = Instant::now();
    let output = answer_of("sleep 8 >/dev/null & exit 1").unwrap().unwrap();
    assert_eq!(output.code, Some(1));
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// The reader that Windows uses, on a real child that leaves a process holding its standard error.
#[cfg(unix)]
#[test]
fn the_threaded_reader_of_errors_ends_with_the_child() {
    let mut child = Command::new("sh")
        .args(["-c", "echo refused >&2; sleep 8 >/dev/null & exit 1"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = ThreadedErrors::new(child.stderr.take().unwrap()).unwrap();
    errors.read();
    child.wait().unwrap();
    let start = Instant::now();
    while !errors.drained() {
        assert!(start.elapsed() < Duration::from_secs(5), "waits for the end of the stream");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(errors.take(), b"refused\n");
}
