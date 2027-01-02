use ragon_log::telemetry;
use ragon_node_monitor::fleet_alerts::{BROADCAST, Event, Notice};
use ragon_node_monitor::{
    Config, child_probe, collect,
    fleet::RealFleetHost,
    health::{Reporter, enabled_on},
    health_pull,
    host::RealHost,
    instruments, memory, metrics,
    repair::{Ledger, ServiceKey},
    repair_run,
    sampler::Sampler,
    server,
    status_json, status_text,
    store::Store,
};
use ragon_telemetry_store::{Keeper, WHILE_IT_STOPS};
use std::ffi::OsStr;
use std::io;
#[cfg(unix)]
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;
use std::time::Instant;

const USAGE: &str =
    "usage: ragon-node-monitor status [--json] [--server] [--port N] [--engine-port N] [--root DIR]
       ragon-node-monitor history [--db FILE] [--hours N]
       ragon-node-monitor history [--window 30m|6h|2d] [--item NAME] [--db FILE]
       ragon-node-monitor metrics [--days N] [--db FILE]
       ragon-node-monitor instruments [--days N] [--db FILE]
       ragon-node-monitor traces [--days N | --trace ID] [--dir DIR]
       ragon-node-monitor notices [--after ID] [--db FILE]
       ragon-node-monitor notice-add --text TEXT [--component NAME] [--db FILE]
       ragon-node-monitor repair-reset
       ragon-node-monitor watchdog-repair web|index|reporter|chat [--hung] [--restart ID]
       ragon-node-monitor run [--db FILE] [--port N] [--engine-port N] [--root DIR]";

fn main() {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_ref().is_some_and(|arg| arg == child_probe::COMMAND) {
        std::process::exit(i32::from(child_probe::worker(args).is_err()));
    }
    if first
        .as_ref()
        .is_some_and(|arg| arg == ragon_node_monitor::host::DISK_PROBE_COMMAND)
    {
        std::process::exit(i32::from(
            ragon_node_monitor::host::disk_probe_worker(args).is_err(),
        ));
    }
    if first.is_some_and(|arg| arg == ragon_telemetry_store::COMMAND) {
        std::process::exit(ragon_telemetry_store::main(args));
    }
    std::process::exit(run(std::env::args().skip(1).collect()));
}

fn run(args: Vec<String>) -> i32 {
    match args.first().map(String::as_str) {
        Some("status") => {}
        Some("run") => return run_sampler(args),
        Some("history") if args.iter().any(|a| a == "--window" || a == "--item") => {
            return run_history(args);
        }
        Some("history") => return history(args),
        Some("metrics") => return metrics_history(args),
        Some("instruments") => return instrument_charts(args),
        Some("traces") => return traces_view(args),
        Some("notices") => return notices(args),
        Some("notice-add") => return notice_add(args),
        Some("repair-reset") if args.len() == 1 => return repair_reset(),
        Some("watchdog-repair") => return watchdog_repair(&args[1..]),
        _ => return usage(),
    }
    let mut config = Config::default();
    let mut engine_given = false;
    let mut json = false;
    let mut server_only = false;
    let mut root = PathBuf::from("/");
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        let number = |value: Option<String>| value.and_then(|v| v.parse::<u16>().ok());
        match arg.as_str() {
            "--json" => json = true,
            "--server" => server_only = true,
            "--port" => match number(rest.next()) {
                Some(port) => config.public_port = port,
                None => return usage(),
            },
            "--engine-port" => match number(rest.next()) {
                Some(port) => {
                    config.engine_port = port;
                    engine_given = true;
                }
                None => return usage(),
            },
            "--root" => match rest.next() {
                Some(dir) => root = PathBuf::from(dir),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    if !engine_given {
        config.engine_port = Config::engine_port_for(config.public_port);
    }
    let host = RealHost::new(root);
    let mut items = if server_only {
        let [health, counters] = server::readings(&host, &config);
        vec![health, counters, memory::available(&host)]
    } else {
        collect(&host, &config)
    };
    if !server_only
        && host.root == std::path::Path::new("/")
        && enabled_on(&host)
        && let Some(ledger) = repair_ledger(&host)
    {
        items.extend(ledger.items(now()));
    }
    if json {
        println!("{}", status_json(&items));
    } else {
        print!("{}", status_text(&items));
    }
    0
}

/// `history`: the last hours of the store as JSON strip-chart series, at most 120 points each.
/// No store yet is an empty list, not an error.
fn history(args: Vec<String>) -> i32 {
    let mut db: Option<PathBuf> = None;
    let mut hours: i64 = 6;
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--db" => match rest.next() {
                Some(file) => db = Some(PathBuf::from(file)),
                None => return usage(),
            },
            "--hours" => match rest.next().and_then(|v| v.parse::<i64>().ok()) {
                Some(n) if (1..=48).contains(&n) => hours = n,
                _ => return usage(),
            },
            _ => return usage(),
        }
    }
    let mut series = Vec::new();
    if let Some(db) = db.or_else(default_db).filter(|p| p.exists())
        && let Ok(store) = Store::open_read_only(&db)
    {
        let to = now() + 1;
        for (name, points) in store.series(to - hours * 3600, to, hours * 30) {
            series.push(serde_json::json!({ "name": name, "points": points }));
        }
    }
    println!("{}", serde_json::json!({ "series": series }));
    0
}

/// `metrics`: the 30-day numbers (row A7) as JSON: a chart of the last days, at most 120 points,
/// and the energy per day. Reads the local file only. No store yet is empty lists, not an error.
fn metrics_history(args: Vec<String>) -> i32 {
    let mut db: Option<PathBuf> = None;
    let mut days: i64 = 30;
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        match (arg.as_str(), rest.next()) {
            ("--db", Some(v)) => db = Some(PathBuf::from(v)),
            ("--days", Some(v)) => match v.parse::<i64>() {
                Ok(n) if (1..=30).contains(&n) => days = n,
                _ => return usage(),
            },
            _ => return usage(),
        }
    }
    let empty = serde_json::json!({
        "keep_days": metrics::KEEP_SECS / 86400, "series": [], "energy_per_day": [], "current": null,
    });
    let Some(db) = db.or_else(default_db).filter(|p| p.exists()) else {
        println!("{empty}");
        return 0;
    };
    match Store::open_read_only(&db).and_then(|store| metrics::document(store.conn(), now(), days)) {
        Ok(doc) => {
            println!("{doc}");
            0
        }
        Err(e) => {
            eprintln!("cannot read metrics: {e}");
            1
        }
    }
}

/// `instruments`: the charts of `ragon_node_monitor::instruments` for the last days as JSON.
/// No store yet is an empty document, not an error.
fn instrument_charts(args: Vec<String>) -> i32 {
    let mut db: Option<PathBuf> = None;
    let mut days: i64 = 1;
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        match (arg.as_str(), rest.next()) {
            ("--db", Some(v)) => db = Some(PathBuf::from(v)),
            ("--days", Some(v)) => match v.parse::<i64>() {
                Ok(n) if (1..=instruments::MAX_DAYS).contains(&n) => days = n,
                _ => return usage(),
            },
            _ => return usage(),
        }
    }
    let Some(db) = db.or_else(default_db).filter(|p| p.exists()) else {
        println!("{{}}");
        return 0;
    };
    match Store::open_read_only(&db).and_then(|store| instruments::document(store.conn(), now(), days)) {
        Ok(doc) => {
            println!("{doc}");
            0
        }
        Err(e) => {
            eprintln!("cannot read instruments: {e}");
            1
        }
    }
}

/// `traces`: the shared view of the telemetry files (`otlp/` and 0.9.12 `traces/`) as JSON.
/// Reads the files directly without opening a socket; no store yet is an empty overview.
fn traces_view(args: Vec<String>) -> i32 {
    let mut dir: Option<PathBuf> = None;
    let mut days: Option<u64> = None;
    let mut trace: Option<String> = None;
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        match (arg.as_str(), rest.next()) {
            ("--dir", Some(v)) => dir = Some(PathBuf::from(v)),
            ("--days", Some(v)) => match v.parse::<u64>() {
                Ok(n) if (1..=14).contains(&n) => days = Some(n),
                _ => return usage(),
            },
            ("--trace", Some(v)) if is_trace_id(&v) => trace = Some(v),
            _ => return usage(),
        }
    }
    if days.is_some() && trace.is_some() {
        return usage();
    }
    let Some(dir) = dir.or_else(telemetry::default_dir) else {
        eprintln!("no --dir and no home directory");
        return 2;
    };
    let at = now_ms();
    if let Some(id) = trace {
        return match telemetry::view::trace(&dir, at, &id) {
            Some(doc) => {
                println!("{doc}");
                0
            }
            None => {
                eprintln!("no trace {id}");
                1
            }
        };
    }
    println!("{}", telemetry::view::overview(&dir, at, days.unwrap_or(1)));
    0
}

fn is_trace_id(id: &str) -> bool {
    id.len() == 32
        && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && id.bytes().any(|b| b != b'0')
}

/// `notices`: read the local outbox after an exclusive delivery cursor.
fn notices(args: Vec<String>) -> i32 {
    let mut db = None;
    let mut after = 0;
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        match (arg.as_str(), rest.next()) {
            ("--db", Some(file)) => db = Some(PathBuf::from(file)),
            ("--after", Some(value)) if value.is_empty() => after = 0,
            ("--after", Some(value)) => match value.parse::<i64>() {
                Ok(id) if id >= 0 => after = id,
                _ => return usage(),
            },
            _ => return usage(),
        }
    }
    let Some(db) = db.or_else(default_db) else {
        eprintln!("no --db and no home directory");
        return 2;
    };
    match Store::read_notices(&db, after)
        .and_then(|batch| serde_json::to_string(&batch).map_err(std::io::Error::other))
    {
        Ok(doc) => {
            println!("{doc}");
            0
        }
        Err(e) => {
            eprintln!("cannot read notices: {e}");
            1
        }
    }
}

/// `notice-add`: puts one notice for every bound admin into the local outbox (the public page's
/// certificate, PUBLIC_WEB PW-24). Exit 0 only when it is stored.
fn notice_add(args: Vec<String>) -> i32 {
    let (mut db, mut text, mut component) = (None, None, "public-web-certificate".to_string());
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        match (arg.as_str(), rest.next()) {
            ("--db", Some(file)) => db = Some(PathBuf::from(file)),
            ("--text", Some(value)) => text = Some(value),
            ("--component", Some(value)) => component = value,
            _ => return usage(),
        }
    }
    let Some(text) = text.as_deref().and_then(clean_notice_text) else {
        return usage();
    };
    let Some(db) = db.or_else(default_db) else {
        eprintln!("no --db and no home directory");
        return 2;
    };
    let node = std::fs::read_to_string("/etc/hostname").map(|name| name.trim().to_string()).unwrap_or_default();
    let notice = Notice {
        recipient: BROADCAST,
        events: vec![Event::notice(&node, &component, &text)],
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let directory = db.parent().map_or(Ok(()), std::fs::create_dir_all);
    match directory
        .and_then(|()| Store::open(&db))
        .and_then(|mut store| store.enqueue_notice(now, &notice))
    {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("cannot store the notice: {e}");
            1
        }
    }
}

/// Longest stored notice text, in characters.
const TEXT_LIMIT: usize = 400;

/// Drops control characters, cuts at `TEXT_LIMIT`, and refuses a result that is empty or only
/// whitespace (the filter runs first, so a text of only control characters is refused).
fn clean_notice_text(raw: &str) -> Option<String> {
    let text: String = raw.chars().filter(|c| !c.is_control()).take(TEXT_LIMIT).collect();
    (!text.trim().is_empty()).then_some(text)
}

fn usage() -> i32 {
    eprintln!("{USAGE}");
    2
}

#[cfg(unix)]
struct Notifier(UnixDatagram);

#[cfg(unix)]
impl Notifier {
    fn send(&self, buf: &[u8]) -> io::Result<usize> {
        self.0.send(buf)
    }
}

#[cfg(unix)]
fn connect_notifier(name: &OsStr) -> io::Result<Notifier> {
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::SocketAddr;
        if let Some(abstract_name) = name.as_encoded_bytes().strip_prefix(b"@") {
            socket.connect_addr(&SocketAddr::from_abstract_name(abstract_name)?)?;
            return Ok(Notifier(socket));
        }
    }
    socket.connect(name)?;
    Ok(Notifier(socket))
}

#[cfg(not(unix))]
struct Notifier;

#[cfg(not(unix))]
impl Notifier {
    fn send(&self, _buf: &[u8]) -> io::Result<usize> {
        Ok(0)
    }
}

#[cfg(not(unix))]
fn connect_notifier(_name: &OsStr) -> io::Result<Notifier> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "systemd NOTIFY_SOCKET is Unix-only",
    ))
}

/// `run`: samples at the intervals of section 3 into the store until killed.
fn run_sampler(args: Vec<String>) -> i32 {
    let mut config = Config::default();
    let mut engine_given = false;
    let mut root = PathBuf::from("/");
    let mut db: Option<PathBuf> = None;
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        let number = |value: Option<String>| value.and_then(|v| v.parse::<u16>().ok());
        match arg.as_str() {
            "--port" => match number(rest.next()) {
                Some(port) => config.public_port = port,
                None => return usage(),
            },
            "--engine-port" => match number(rest.next()) {
                Some(port) => {
                    config.engine_port = port;
                    engine_given = true;
                }
                None => return usage(),
            },
            "--root" => match rest.next() {
                Some(dir) => root = PathBuf::from(dir),
                None => return usage(),
            },
            "--db" => match rest.next() {
                Some(file) => db = Some(PathBuf::from(file)),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    if !engine_given {
        config.engine_port = Config::engine_port_for(config.public_port);
    }
    let Some(db) = db.or_else(default_db) else {
        eprintln!("no --db and no home directory");
        return 2;
    };
    if let Some(dir) = db.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut store = match Store::open(&db) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("cannot open {}: {e}", db.display());
            return 1;
        }
    };
    let host = RealHost::new(root);
    let mut sampler = Sampler::new(now());
    let notifier = match std::env::var_os("NOTIFY_SOCKET")
        .as_deref()
        .map(connect_notifier)
        .transpose()
    {
        Ok(notifier) => notifier,
        Err(e) => {
            eprintln!("cannot open systemd notification socket: {e}");
            return 1;
        }
    };
    if let Some(socket) = &notifier {
        if let Err(e) = socket.send(b"READY=1") {
            eprintln!("cannot notify systemd that the monitor is ready: {e}");
            return 1;
        }
    }
    let mut fleet_worker = (host.root == std::path::Path::new("/")).then(|| {
        let db = db.clone();
        std::thread::spawn(move || -> io::Result<()> {
            let fleet_host = RealHost::new(PathBuf::from("/"));
            RealFleetHost::new(&fleet_host).run_db(&db)
        })
    });
    let mut health_worker = (host.root == std::path::Path::new("/")).then(|| {
        let db = db.clone();
        std::thread::spawn(move || health_pull::run(&RealHost::new(PathBuf::from("/")), &db))
    });
    let mut repair_worker = health_worker
        .is_some()
        .then(|| std::thread::spawn(|| repair_run::run(&RealHost::new(PathBuf::from("/")))));
    #[cfg(target_os = "linux")]
    let mut container_worker = health_worker
        .is_some()
        .then(|| std::thread::spawn(ragon_node_monitor::containers::run));
    #[cfg(not(target_os = "linux"))]
    let mut container_worker = None;
    let repairs = repair_ledger(&host).filter(|_| repair_worker.is_some());
    let mut reporter = db
        .parent()
        .filter(|_| health_worker.is_some())
        .map(|dir| Reporter::new(dir, format!("{}-{}", now(), std::process::id())));
    let mut telemetry_worker =
        telemetry_store().map(|(config, store)| std::thread::spawn(move || keep_telemetry(&config, store)));
    loop {
        for worker in [
            &mut fleet_worker,
            &mut health_worker,
            &mut repair_worker,
            &mut container_worker,
            &mut telemetry_worker,
        ] {
            if let Some(code) = check_fleet_worker(worker) {
                return code;
            }
        }
        match sampler.tick(now(), &host, &config, &mut store) {
            Ok(mut items) => {
                let enabled = !items.is_empty() && enabled_on(&host);
                if let Some(ledger) = repairs.as_ref().filter(|_| enabled) {
                    let open = ledger.items(now());
                    if let Err(e) = store.record(now(), &open) {
                        eprintln!("repair state not stored: {e}");
                    }
                    items.extend(open);
                }
                if let Some(reporter) = reporter.as_mut().filter(|_| !items.is_empty()) {
                    if enabled {
                        reporter.identify(now(), &host);
                    }
                    if let Err(e) = reporter.observe(now(), &items, enabled) {
                        eprintln!("health snapshot not written: {e}");
                    }
                }
            }
            Err(e) => eprintln!("sample not stored: {e}"),
        }
        if let Some(socket) = &notifier {
            let _ = socket.send(b"WATCHDOG=1");
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

/// The switch's file and the telemetry store of this account. The supervisor owns the one of a Mac and of a
/// Windows machine.
fn telemetry_store() -> Option<(PathBuf, Keeper)> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    // Asked once: the name of a program that an update has replaced no longer leads to it.
    let program = std::env::current_exe().ok()?;
    let store = Keeper::new(program, telemetry::default_dir()?);
    Some((telemetry::default_config()?, store))
}

/// The telemetry store's thread: the switch's file, the log or the start of a process may hold it, and never
/// the watchdog's loop.
fn keep_telemetry(config: &std::path::Path, mut store: Keeper) -> io::Result<()> {
    let mut on = false;
    loop {
        if !store.stops() {
            on = telemetry::enabled_in(config);
        }
        store.tick(on, Instant::now(), &|line| eprintln!("{line}"));
        // Only the supervisor has an exporter to give them to.
        store.take_lines();
        std::thread::sleep(if store.stops() {
            WHILE_IT_STOPS
        } else {
            std::time::Duration::from_secs(1)
        });
    }
}

fn check_fleet_worker(
    worker: &mut Option<std::thread::JoinHandle<io::Result<()>>>,
) -> Option<i32> {
    if !worker.as_ref().is_some_and(std::thread::JoinHandle::is_finished) {
        return None;
    }
    match worker.take().expect("checked worker handle").join() {
        Ok(Err(error)) => eprintln!("fleet monitor stopped: {error}"),
        Ok(Ok(())) => eprintln!("fleet monitor exited unexpectedly"),
        Err(_) => eprintln!("fleet monitor panicked"),
    }
    Some(1)
}

/// `history`: prints the stored series of a window, oldest first.
fn run_history(args: Vec<String>) -> i32 {
    let mut window = 3600;
    let mut item: Option<String> = None;
    let mut db: Option<PathBuf> = None;
    let mut rest = args.into_iter().skip(1);
    while let Some(arg) = rest.next() {
        match (arg.as_str(), rest.next()) {
            ("--window", Some(v)) => match parse_window(&v) {
                Some(secs) => window = secs,
                None => return usage(),
            },
            ("--item", Some(v)) => item = Some(v),
            ("--db", Some(v)) => db = Some(PathBuf::from(v)),
            _ => return usage(),
        }
    }
    let Some(db) = db.or_else(default_db) else {
        eprintln!("no --db and no home directory");
        return 2;
    };
    if !db.is_file() {
        eprintln!("no history at {}", db.display());
        return 1;
    }
    let store = match Store::open_read_only(&db) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("cannot open {}: {e}", db.display());
            return 1;
        }
    };
    let end = now();
    match store.stored_series(item.as_deref(), end - window, end + 1, end) {
        Ok(rows) => {
            for (ts, name, state) in rows {
                println!("{ts} {name} {state}");
            }
            0
        }
        Err(e) => {
            eprintln!("cannot read history: {e}");
            1
        }
    }
}

/// `30m`, `6h`, `2d` or plain seconds.
fn parse_window(text: &str) -> Option<i64> {
    let (digits, unit) = match text.char_indices().last()? {
        (i, c @ ('m' | 'h' | 'd' | 's')) => (&text[..i], c),
        _ => (text, 's'),
    };
    let n: i64 = digits.parse().ok().filter(|n| *n > 0)?;
    Some(
        n * match unit {
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            _ => 1,
        },
    )
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The repair state of this installation, wherever the sampler keeps its store.
fn repair_ledger(host: &RealHost) -> Option<Ledger> {
    repair_run::home_store(host)?.parent().map(Ledger::new)
}

/// `watchdog-repair`: one word for the primary's watchdog about a service of this account, or its
/// one restart, within the tries that all watchers share.
fn watchdog_repair(args: &[String]) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (service, hung, restart) = match words[..] {
        [service] => (service, false, None),
        [service, "--hung"] => (service, true, None),
        [service, "--restart", id] => (service, false, Some(id)),
        [service, "--hung", "--restart", id] => (service, true, Some(id)),
        _ => return usage(),
    };
    let plain = |id: &str| {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        (1..=64).contains(&id.len()) && id.bytes().all(plain)
    };
    let service = match ServiceKey::parse(service) {
        // Signal is a system service, which the watchdog restarts by itself.
        Some(service) if service != ServiceKey::Signal && restart.is_none_or(plain) => service,
        _ => return usage(),
    };
    if !cfg!(target_os = "linux") {
        eprintln!("this system has no service manager that Ragon can ask");
        return 1;
    }
    let host = RealHost::new(PathBuf::from("/"));
    #[cfg(unix)]
    // SAFETY: getuid only returns the caller's user id.
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 0;
    let Some(dir) = repair_run::home_store(&host).and_then(|db| Some(db.parent()?.to_owned()))
    else {
        eprintln!("no home directory");
        return 1;
    };
    let asked = repair_run::Asked {
        service,
        hung,
        restart,
    };
    let answer = std::fs::create_dir_all(&dir)
        .and_then(|()| repair_run::for_watchdog(&host, uid, &Ledger::new(&dir), &now, asked));
    match answer {
        Ok(word) => {
            println!("{word}");
            0
        }
        Err(e) => {
            eprintln!("the repair ledger cannot be used: {e}");
            1
        }
    }
}

/// `repair-reset`: an empty repair ledger in place of a damaged one.
fn repair_reset() -> i32 {
    let Some(ledger) = repair_ledger(&RealHost::new(PathBuf::from("/"))) else {
        eprintln!("no home directory");
        return 2;
    };
    // The monitor holds the ledger for as long as a start takes.
    let mut left = 400;
    loop {
        match ledger.reset() {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && left > 0 => {
                left -= 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Ok(()) => {
                println!("The repair ledger is empty again; each service has three new tries.");
                return 0;
            }
            Err(e) => {
                eprintln!("the repair ledger was not reset: {e}");
                return 1;
            }
        }
    }
}

/// `~/.local/share/dreamference/monitor/node/monitor.sqlite` (section 5.2).
fn default_db() -> Option<PathBuf> {
    Some(ragon_node_locator::home_dir()?.join(ragon_node_monitor::store::DB_PATH))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::UnixDatagram;
    use super::{check_fleet_worker, clean_notice_text, connect_notifier, parse_window};
    use std::io;

    #[test]
    fn notice_text_of_only_control_characters_is_refused() {
        assert_eq!(clean_notice_text("\u{1}\u{2}"), None);
        assert_eq!(clean_notice_text(" \u{1}\t\n "), None);
        assert_eq!(clean_notice_text(""), None);
    }

    #[test]
    fn notice_text_loses_control_characters_around_words() {
        assert_eq!(clean_notice_text("\u{1}ab\u{2} cd\n").as_deref(), Some("ab cd"));
    }

    #[test]
    fn notice_text_is_cut_at_the_limit() {
        let long = "x".repeat(401);
        assert_eq!(clean_notice_text(&long).map(|t| t.chars().count()), Some(400));
    }

    // systemd NOTIFY_SOCKET uses AF_UNIX datagram sockets (Unix-only).
    #[cfg(unix)]
    #[test]
    fn connects_to_the_service_manager_notification_socket() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("notify");
        let listener = UnixDatagram::bind(&path).unwrap();
        listener
            .set_read_timeout(Some(std::time::Duration::from_secs(1)))
            .unwrap();
        let socket = connect_notifier(path.as_os_str()).unwrap();
        socket.send(b"READY=1").unwrap();
        let mut bytes = [0; 32];
        let length = listener.recv(&mut bytes).unwrap();
        assert_eq!(&bytes[..length], b"READY=1");
    }

    #[test]
    fn stopped_fleet_worker_exits_sampler_before_watchdog_heartbeat() {
        #[cfg(unix)]
        let (listener, _socket, _temp) = {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("notify");
            let listener = UnixDatagram::bind(&path).unwrap();
            listener
                .set_read_timeout(Some(std::time::Duration::from_millis(50)))
                .unwrap();
            let socket = connect_notifier(path.as_os_str()).unwrap();
            (listener, socket, temp)
        };
        #[cfg(not(unix))]
        assert!(connect_notifier(std::ffi::OsStr::new("notify")).is_err());
        let mut worker = Some(std::thread::spawn(|| -> io::Result<()> {
            Err(io::Error::other("persistent checkpoint failure"))
        }));
        while !worker.as_ref().unwrap().is_finished() {
            std::thread::yield_now();
        }
        assert_eq!(check_fleet_worker(&mut worker), Some(1));
        #[cfg(unix)]
        {
            let mut bytes = [0; 32];
            assert!(listener.recv(&mut bytes).is_err());
        }
    }

    #[test]
    fn windows_parse_with_units() {
        assert_eq!(parse_window("30m"), Some(1800));
        assert_eq!(parse_window("2d"), Some(172800));
        assert_eq!(parse_window("90"), Some(90));
        assert_eq!(parse_window("0h"), None);
        assert_eq!(parse_window("x"), None);
    }
}
