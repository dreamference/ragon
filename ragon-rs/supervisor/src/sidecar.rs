//! The sidecar descriptor: what a piece (web search, voice, forge, image search, the web UI)
//! tells the node's supervisor about the process it ships, so the supervisor starts, watches,
//! restarts, bounds and reports it (0.9.11 Windows bar rows W9-W12). A piece writes one JSON file,
//! `<id>.json`, in `ragon-rs/supervisor/sidecars/`; the installer copies that folder beside the
//! supervisor and `server run --sidecars-dir` reads every `*.json` in it at start. The piece owns
//! its file and nothing else of the supervisor: no list to edit, no code to change.
//!
//! The node's rules for every sidecar (memory share, shed order, start mode per memory tier) are
//! not in the descriptors but in the framework's `policy.json` in the same folder (owner answers
//! Q29-Q31), and the node's own choices (a port moved, a sidecar switched off, a share changed) in
//! the settings file (`ProgramData\Ragon\sidecars.json`, [`Settings`]), written by `ragon-admin` and
//! the Admin page, never by a piece. A descriptor (schema 1):
//!
//! ```json
//! {
//!   "schema": 1,
//!   "id": "searxng",
//!   "label": "Web search",
//!   "program": "ragon-search.exe",
//!   "args": ["serve", "--listen", "{addr:http}", "--data", "{data}"],
//!   "env": {"RUST_LOG": "info"},
//!   "ports": [{"name": "http", "port": 8888, "bind": "loopback", "advertise": "search"}],
//!   "health": {"kind": "http", "port": "http", "path": "/healthz", "timeout_s": 2},
//!   "start_timeout_s": 60,
//!   "stop_grace_s": 10,
//!   "network": "outbound",
//!   "gpu": null
//! }
//! ```
//!
//! Placeholders in `args` and `env` values: `{port}` (the first port), `{port:NAME}` (the port after
//! the settings), `{addr:NAME}` (`127.0.0.1:<port>`, or `0.0.0.0:<port>` for a `lan` port),
//! `{data_dir}` (also `{data}`: the sidecar's own data folder, `ProgramData\Ragon\<id>`),
//! `{log_dir}` (also `{logs}`), `{state_dir}` (the supervisor's state folder), `{models}`, `{install}`
//! (the folder the supervisor runs from), and `{gpu_device}` (only with a `gpu` reserve: `auto` when the
//! fleet grants the reserve at that start, `cpu` when the policy's `gpu_budget_mb` has no room left; the
//! child also gets `RAGON_SIDECAR_GPU=granted|denied`). A relative `program` (also accepted as `binary`) is taken
//! from `{install}`. The interface page (I1, I2) is the same text for the pieces.
//!
//! Pure: parsing, checking and expanding only, so the tests run on every platform.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::json::{self, Value};

/// The descriptor schema this supervisor reads. A file with another number is refused by name.
pub const SCHEMA: u64 = 1;
/// The framework's rules file in the descriptors' folder (not a descriptor).
pub const POLICY_FILE: &str = "policy.json";
/// The node's settings file's name, under the node's data folder (`ProgramData\Ragon`).
pub const SETTINGS_FILE: &str = "sidecars.json";
/// What a sidecar exits with to say "idle, stopped on purpose" while it is started on demand: not a
/// failure, and not restarted until the next start request.
pub const EXIT_IDLE: i32 = 0;
/// What a sidecar exits with to say "installed but not configured" (EX_CONFIG, as the Matrix bridge does
/// before enrollment): a configuration hold, not a failure; looked at again later or on a start request.
pub const EXIT_CONFIG: i32 = 78;

/// Where a port listens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bind {
    /// 127.0.0.1 only (spec C2): no firewall rule, never advertised.
    Loopback,
    /// Every address, behind a firewall rule on the Private and Domain profiles only (Q16, Q84).
    Lan,
}

/// One port of a sidecar (the forge has two: HTTP and its own SSH).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortSpec {
    pub name: String,
    pub port: u16,
    pub bind: Bind,
    /// The node record's key that carries it (`web`, `search`, `forge`, `forge-ssh`): the keys the
    /// Linux node's record already has. Only a `lan` port is advertised.
    pub advertise: Option<String>,
}

/// Advertised keys whose port the record does not carry, with the port clients look for (the
/// forge's SSH, 2222 on every node, as the Linux forge's `SSH_PORT`): a descriptor that declares
/// another port and a setting that moves it are refused, never published wrong.
pub const FIXED_PORTS: &[(&str, u16)] = &[("forge-ssh", 2222)];

/// The fixed port of an advertised key ([`FIXED_PORTS`]), if it has one.
pub fn fixed_port(advertise: Option<&str>) -> Option<u16> {
    FIXED_PORTS.iter().find(|(k, _)| Some(*k) == advertise).map(|(_, p)| *p)
}

/// How the supervisor tells that a sidecar is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    /// `GET <path>` on loopback at the named port answers 200.
    Http { port: String, path: String },
    /// A TCP connection to the named port on loopback is accepted.
    Tcp { port: String },
    /// The process runs (for a sidecar with no port, the Night Shift worker).
    Process,
}

/// How long one health check may take (the interface page's default: 2 s).
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether the sidecar needs the network beyond the LAN (web search): air-gapped it keeps running,
/// answers "air-gapped" itself (asking the one air-gap reader), and its status line says so (Q40).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Local,
    Outbound,
    /// Local, and held to it: the elevated install adds two firewall rules that block every inbound
    /// and every outbound connection of its program on every profile (the remote-access control
    /// plane, reached only on loopback). It may not have a `lan` port: the block would win.
    Confined,
}

/// A piece's descriptor, as read from its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub id: String,
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub ports: Vec<PortSpec>,
    pub health: Health,
    pub health_timeout: Duration,
    pub start_timeout: Duration,
    pub stop_grace: Duration,
    pub network: Network,
    /// GPU memory the sidecar keeps for itself (voice on Vulkan, Q18), counted in the node's budget.
    pub vram_reserve_mb: Option<u64>,
}

/// When a sidecar starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartMode {
    /// With the supervisor, and kept running.
    Always,
    /// On a start request (`ragon server sidecar start <id>`, sent by the feature that needs it);
    /// it may exit with [`EXIT_IDLE`] when idle (Q30: voice and images on a 64 GB node).
    OnDemand,
}

impl StartMode {
    /// The word in `policy.json`, and what the child gets as `RAGON_SIDECAR_START_MODE`.
    pub fn key(self) -> &'static str {
        match self {
            StartMode::Always => "always",
            StartMode::OnDemand => "on_demand",
        }
    }
}

/// The node's memory tier, from its physical memory (Q29, Q30).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// Under [`Tier::LARGE_FROM_GIB`]: the 64 GB machines.
    Small,
    /// The 128 GB machines.
    Large,
}

impl Tier {
    /// Physical memory from which a node is on the large tier (between the 64 GB and 128 GB parts).
    pub const LARGE_FROM_GIB: u64 = 96;

    pub fn of(physical_bytes: u64) -> Tier {
        if physical_bytes >= Self::LARGE_FROM_GIB << 30 { Tier::Large } else { Tier::Small }
    }

    pub fn key(self) -> &'static str {
        match self {
            Tier::Small => "64",
            Tier::Large => "128",
        }
    }
}

/// The framework's rule for one sidecar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// Its share of the sidecars' budget, in MiB: over it, it is restarted (Q29).
    pub share_mb: u64,
    /// A higher ceiling when voice reports CPU, subject to the tier budget.
    pub cpu_share_mb: Option<u64>,
    /// Lower is shed first when memory runs short (Q31: images 1, voice 2, forge 3, search 4).
    pub shed_rank: u32,
    pub start_small: StartMode,
    pub start_large: StartMode,
    /// On unless the settings switch it off; a policy `"enabled": false` (remote access, the Matrix
    /// homeserver) waits for the feature's setup to switch it on in the settings.
    pub enabled: bool,
}

impl Rule {
    pub fn start(&self, tier: Tier) -> StartMode {
        match tier {
            Tier::Small => self.start_small,
            Tier::Large => self.start_large,
        }
    }
}

/// `policy.json`: the sidecars' budget per tier and each sidecar's rule (`default` for an id it
/// does not name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub budget_small_mb: u64,
    pub budget_large_mb: u64,
    /// GPU memory the sidecars' `gpu` reserves may hold at once, per tier (`gpu_budget_mb`); `None`
    /// grants every reserve.
    pub gpu_small_mb: Option<u64>,
    pub gpu_large_mb: Option<u64>,
    pub rules: BTreeMap<String, Rule>,
    pub default: Rule,
}

impl Policy {
    pub fn rule(&self, id: &str) -> &Rule {
        self.rules.get(id).unwrap_or(&self.default)
    }

    pub fn budget_mb(&self, tier: Tier) -> u64 {
        match tier {
            Tier::Small => self.budget_small_mb,
            Tier::Large => self.budget_large_mb,
        }
    }

    pub fn gpu_budget_mb(&self, tier: Tier) -> Option<u64> {
        match tier {
            Tier::Small => self.gpu_small_mb,
            Tier::Large => self.gpu_large_mb,
        }
    }
}

/// The node's own choice for one sidecar (the settings file).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub enabled: Option<bool>,
    pub ports: BTreeMap<String, u16>,
    pub share_mb: Option<u64>,
}

/// The settings file: `{"<id>": {"enabled": false, "ports": {"http": 8890}, "share_mb": 1536}}`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub choices: BTreeMap<String, Choice>,
}

/// The models of the sidecars in a kept version (`ragon_update_rollback::SIDECAR_MODELS`; the
/// launcher's tests hold the two together).
pub const KEPT_MODELS: &str = "sidecar-models";

/// The folders placeholders name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folders {
    pub install: PathBuf,
    /// `ProgramData\Ragon`: `{data}` is `<this>\<id>`, `{models}` `<this>\models` ([`Folders::models`]),
    /// `{logs}` `<this>\logs`.
    pub data_root: PathBuf,
    /// The supervisor's state folder (`ProgramData\Ragon\node`): `{state_dir}`.
    pub state: PathBuf,
}

impl Folders {
    pub fn logs(&self) -> PathBuf {
        self.data_root.join("logs")
    }

    /// The folder that `{models}` names before `rest`. A version that `ragon update` keeps has the
    /// models of its own sidecars beside its `node\bin`, so going back to it needs no other version's.
    /// What it lacks is in the store.
    pub fn models(&self, rest: &str) -> PathBuf {
        let kept = self.install.ancestors().nth(2).map(|version| version.join(KEPT_MODELS));
        let rest = rest.trim_start_matches(['/', '\\']);
        kept.filter(|kept| !rest.is_empty() && kept.join(rest).exists()).unwrap_or_else(|| self.data_root.join("models"))
    }

    pub fn data(&self, id: &str) -> PathBuf {
        self.data_root.join(id)
    }
}

/// A descriptor with the node's rule and choices applied: what the supervisor runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub id: String,
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// The ports after the settings, in the descriptor's order.
    pub ports: Vec<PortSpec>,
    pub health: Health,
    pub health_timeout: Duration,
    pub start_timeout: Duration,
    pub stop_grace: Duration,
    pub network: Network,
    pub vram_reserve_mb: Option<u64>,
    pub enabled: bool,
    pub start: StartMode,
    pub share_bytes: u64,
    pub cpu_share_bytes: Option<u64>,
    pub shed_rank: u32,
    /// `ProgramData\Ragon\logs\<id>.log` (Q81).
    pub log_path: PathBuf,
    /// `ProgramData\Ragon`, passed as `RAGON_NODE_DIR`.
    pub node_dir: PathBuf,
    /// The supervisor's own state folder ([`Folders::state`]), passed as [`STATE_DIR_VAR`].
    pub state_dir: PathBuf,
}

/// The variable that names the supervisor's state folder to its sidecars. `RAGON_NODE_DIR` may hold
/// the folders of several services, so it does not say which of them started the sidecar.
pub const STATE_DIR_VAR: &str = "RAGON_NODE_STATE_DIR";

/// The LAN browses a sidecar is handed, by the record key it advertises: the sidecar that
/// advertises `forge` gets, at each start, what `_ragon-forge._tcp` answers on the LAN as
/// `--found <file>` ([`crate::sidecar_run::Browse`]). The forge decides its role from it, as the
/// Linux forge does from its own browse: the first node set up is the forge of record, a node that
/// sees another node's record is a mirror. Fixed here, like [`FIXED_PORTS`]: nothing in a
/// descriptor asks for a browse or names the flag.
pub const BROWSED: &[(&str, &str)] = &[("forge", "_ragon-forge._tcp")];
/// The argument that names the browse's answer file.
pub const FOUND_FLAG: &str = "--found";

impl Plan {
    pub fn port(&self, name: &str) -> Option<&PortSpec> {
        self.ports.iter().find(|p| p.name == name)
    }

    /// The service type this sidecar is handed a browse of ([`BROWSED`]), if any.
    pub fn browses(&self) -> Option<&'static str> {
        self.ports
            .iter()
            .find_map(|p| BROWSED.iter().find(|(key, _)| Some(*key) == p.advertise.as_deref()).map(|(_, service)| *service))
    }

    /// The port the health check reaches, if any.
    pub fn health_port(&self) -> Option<u16> {
        match &self.health {
            Health::Http { port, .. } | Health::Tcp { port } => self.port(port).map(|p| p.port),
            Health::Process => None,
        }
    }

    /// The setting a user changes to move a port (`Q83`: named in the refusal).
    pub fn port_setting(&self, name: &str) -> String {
        format!("{SETTINGS_FILE}: \"{}\".ports.\"{name}\"", self.id)
    }

    /// What a refusal over port `name` tells the user to do: move it in the settings, or, for a
    /// port that cannot move ([`FIXED_PORTS`]), free it.
    pub fn port_remedy(&self, name: &str) -> String {
        let fixed = self.ports.iter().any(|p| p.name == name && fixed_port(p.advertise.as_deref()).is_some());
        if fixed {
            format!("free it: {}'s {name} port cannot move, as the node record carries no port for it", self.id)
        } else {
            format!("set {} to another port", self.port_setting(name))
        }
    }
}

fn field<'a>(v: &'a Value, key: &str, what: &str) -> Result<&'a Value, String> {
    v.get(key).ok_or_else(|| format!("{what}: no \"{key}\""))
}

fn string(v: &Value, key: &str, what: &str) -> Result<String, String> {
    field(v, key, what)?.as_str().map(str::to_string).ok_or_else(|| format!("{what}: \"{key}\" is not a string"))
}

fn opt_u64(v: &Value, key: &str, what: &str) -> Result<Option<u64>, String> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x.as_u64().map(Some).ok_or_else(|| format!("{what}: \"{key}\" is not a whole number")),
    }
}

fn entries(v: &Value) -> Option<&Vec<(String, Value)>> {
    match v {
        Value::Object(pairs) => Some(pairs),
        _ => None,
    }
}

/// Whether `id` is a sidecar id: lower-case letters, digits and hyphens, 1-32 long. It names files,
/// firewall rules and settings keys, so nothing else is taken.
pub fn id_ok(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
}

fn port_number(n: u64, what: &str) -> Result<u16, String> {
    u16::try_from(n).ok().filter(|p| *p > 0).ok_or_else(|| format!("{what}: {n} is not a port"))
}

impl Descriptor {
    /// Reads a descriptor's JSON; `what` names it in errors (its file).
    pub fn parse(text: &str, what: &str) -> Result<Descriptor, String> {
        let v = json::parse(text).map_err(|e| format!("{what}: {e}"))?;
        let schema = opt_u64(&v, "schema", what)?.ok_or_else(|| format!("{what}: no \"schema\""))?;
        if schema != SCHEMA {
            return Err(format!("{what}: schema {schema}; this supervisor reads schema {SCHEMA}"));
        }
        let id = string(&v, "id", what)?;
        if !id_ok(&id) {
            return Err(format!("{what}: id {id:?} is not lower-case letters, digits and hyphens"));
        }
        let mut ports = Vec::new();
        if let Some(list) = v.get("ports") {
            for p in list.as_array().ok_or_else(|| format!("{what}: \"ports\" is not a list"))? {
                let name = string(p, "name", what)?;
                if ports.iter().any(|q: &PortSpec| q.name == name) {
                    return Err(format!("{what}: port {name:?} named twice"));
                }
                let port = port_number(opt_u64(p, "port", what)?.unwrap_or(0), what)?;
                let bind = match p.get("bind").and_then(Value::as_str).unwrap_or("loopback") {
                    "loopback" => Bind::Loopback,
                    "lan" => Bind::Lan,
                    other => return Err(format!("{what}: bind {other:?} is neither loopback nor lan")),
                };
                let advertise = p.get("advertise").and_then(Value::as_str).map(str::to_string);
                if advertise.is_some() && bind != Bind::Lan {
                    return Err(format!("{what}: port {name:?} is advertised but listens on loopback only"));
                }
                if let Some(fixed) = fixed_port(advertise.as_deref()).filter(|f| *f != port) {
                    return Err(format!(
                        "{what}: port {name:?} ({}) must be {fixed}: clients find it there, as the node record carries no port for it",
                        port
                    ));
                }
                ports.push(PortSpec { name, port, bind, advertise });
            }
        }
        let health = match v.get("health") {
            None => Health::Process,
            Some(h) => match string(h, "kind", what)?.as_str() {
                "http" => Health::Http {
                    port: string(h, "port", what)?,
                    path: h.get("path").and_then(Value::as_str).unwrap_or("/healthz").to_string(),
                },
                "tcp" => Health::Tcp { port: string(h, "port", what)? },
                "process" => Health::Process,
                other => return Err(format!("{what}: health kind {other:?} is not http, tcp or process")),
            },
        };
        if let Health::Http { port, .. } | Health::Tcp { port } = &health
            && !ports.iter().any(|p| &p.name == port)
        {
            return Err(format!("{what}: the health check names port {port:?}, which is not in \"ports\""));
        }
        let mut args = Vec::new();
        if let Some(list) = v.get("args") {
            for a in list.as_array().ok_or_else(|| format!("{what}: \"args\" is not a list"))? {
                args.push(a.as_str().ok_or_else(|| format!("{what}: an argument is not a string"))?.to_string());
            }
        }
        let mut env = Vec::new();
        if let Some(map) = v.get("env") {
            for (k, val) in entries(map).ok_or_else(|| format!("{what}: \"env\" is not an object"))? {
                env.push((k.clone(), val.as_str().ok_or_else(|| format!("{what}: env {k} is not a string"))?.to_string()));
            }
        }
        let network = match v.get("network").and_then(Value::as_str).unwrap_or("local") {
            "local" => Network::Local,
            "outbound" => Network::Outbound,
            "confined" => Network::Confined,
            other => return Err(format!("{what}: network {other:?} is not local, outbound or confined")),
        };
        // Its program is blocked both ways on every profile, which wins over any allow rule.
        if let Some(lan) = (network == Network::Confined).then(|| ports.iter().find(|p| p.bind == Bind::Lan)).flatten() {
            return Err(format!("{what}: port {:?} listens on the LAN, but a confined sidecar is reached on loopback only", lan.name));
        }
        let health_timeout = match v.get("health") {
            Some(h) => opt_u64(h, "timeout_s", what)?.map(Duration::from_secs).unwrap_or(HEALTH_TIMEOUT),
            None => HEALTH_TIMEOUT,
        };
        let vram_reserve_mb = match v.get("gpu") {
            None | Some(Value::Null) => None,
            Some(g) => Some(opt_u64(g, "vram_reserve_mb", what)?.ok_or_else(|| format!("{what}: gpu needs \"vram_reserve_mb\""))?),
        };
        let program = match (v.get("program"), v.get("binary")) {
            (Some(_), Some(_)) => return Err(format!("{what}: give \"program\" or \"binary\", not both")),
            (None, Some(_)) => string(&v, "binary", what)?,
            _ => string(&v, "program", what)?,
        };
        let d = Descriptor {
            label: v.get("label").and_then(Value::as_str).unwrap_or(&id).to_string(),
            program,
            id,
            args,
            env,
            ports,
            health,
            health_timeout,
            start_timeout: Duration::from_secs(opt_u64(&v, "start_timeout_s", what)?.unwrap_or(60)),
            stop_grace: Duration::from_secs(opt_u64(&v, "stop_grace_s", what)?.unwrap_or(5)),
            network,
            vram_reserve_mb,
        };
        // Every placeholder must name something, so a typo fails at load and not at the first start.
        for text in d.args.iter().chain(d.env.iter().map(|(_, v)| v)) {
            check_placeholders(text, &d.ports, d.vram_reserve_mb.is_some()).map_err(|e| format!("{what}: {e}"))?;
        }
        Ok(d)
    }

    /// The plan the supervisor runs: the policy's rule and the node's choices applied.
    pub fn plan(&self, policy: &Policy, settings: &Settings, tier: Tier, folders: &Folders) -> Result<Plan, String> {
        let rule = policy.rule(&self.id);
        let choice = settings.choices.get(&self.id).cloned().unwrap_or_default();
        let mut ports = self.ports.clone();
        for (name, port) in &choice.ports {
            match ports.iter_mut().find(|p| &p.name == name) {
                Some(p) if p.port != *port && fixed_port(p.advertise.as_deref()).is_some() => {
                    return Err(format!(
                        "{SETTINGS_FILE}: \"{}\".ports.\"{name}\" cannot move from {}: clients find it there, as the node record carries no port for it; remove the setting",
                        self.id, p.port
                    ));
                }
                Some(p) => p.port = *port,
                None => return Err(format!("{SETTINGS_FILE}: {} has no port {name:?}", self.id)),
            }
        }
        let expand = |text: &str| expand(text, &ports, &self.id, folders);
        let program = PathBuf::from(&self.program);
        let program = if program.is_absolute() { program } else { folders.install.join(program) };
        Ok(Plan {
            id: self.id.clone(),
            label: self.label.clone(),
            program,
            args: self.args.iter().map(|a| expand(a)).collect(),
            env: self.env.iter().map(|(k, v)| (k.clone(), expand(v))).collect(),
            ports,
            health: self.health.clone(),
            health_timeout: self.health_timeout,
            start_timeout: self.start_timeout,
            stop_grace: self.stop_grace,
            network: self.network,
            vram_reserve_mb: self.vram_reserve_mb,
            enabled: choice.enabled.unwrap_or(rule.enabled),
            start: rule.start(tier),
            share_bytes: choice.share_mb.unwrap_or(rule.share_mb) << 20,
            cpu_share_bytes: rule.cpu_share_mb.map(|mb| mb << 20),
            shed_rank: rule.shed_rank,
            log_path: folders.logs().join(format!("{}.log", self.id)),
            node_dir: folders.data_root.clone(),
            state_dir: folders.state.clone(),
        })
    }

    /// A descriptor for a process handed over by the launcher's hooks ([`crate::cli::NodeHooks`]):
    /// no port, up while it runs.
    pub fn process(id: &str, argv: &[String]) -> Option<Descriptor> {
        let (program, args) = argv.split_first()?;
        Some(Descriptor {
            id: id.to_string(),
            label: id.to_string(),
            program: program.clone(),
            args: args.to_vec(),
            env: Vec::new(),
            ports: Vec::new(),
            health: Health::Process,
            health_timeout: HEALTH_TIMEOUT,
            start_timeout: Duration::from_secs(60),
            stop_grace: Duration::from_secs(5),
            network: Network::Local,
            vram_reserve_mb: None,
        })
    }
}

fn placeholders(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        out.push(&after[..close]);
        rest = &after[close + 1..];
    }
    out
}

fn check_placeholders(text: &str, ports: &[PortSpec], gpu: bool) -> Result<(), String> {
    for name in placeholders(text) {
        let ok = match name.split_once(':') {
            Some(("port" | "addr", port)) => ports.iter().any(|p| p.name == port),
            Some(_) => false,
            None if name == "port" => !ports.is_empty(),
            None if name == GPU_DEVICE => gpu,
            None => matches!(name, "data" | "data_dir" | "models" | "logs" | "log_dir" | "state_dir" | "install"),
        };
        if !ok {
            return Err(format!("placeholder {{{name}}} in {text:?} names nothing"));
        }
    }
    Ok(())
}

/// The placeholder resolved at each start, not at load: where the fleet placed the sidecar.
pub const GPU_DEVICE: &str = "gpu_device";

/// `{gpu_device}` in TEXT for a start the fleet granted the GPU reserve (`auto`) or denied it (`cpu`).
pub fn place_gpu(text: &str, granted: bool) -> String {
    text.replace(&format!("{{{GPU_DEVICE}}}"), if granted { "auto" } else { "cpu" })
}

fn expand(text: &str, ports: &[PortSpec], id: &str, folders: &Folders) -> String {
    let mut out = text.to_string();
    for p in ports {
        let host = match p.bind {
            Bind::Loopback => "127.0.0.1",
            Bind::Lan => "0.0.0.0",
        };
        out = out.replace(&format!("{{port:{}}}", p.name), &p.port.to_string());
        out = out.replace(&format!("{{addr:{}}}", p.name), &format!("{host}:{}", p.port));
    }
    if let Some(first) = ports.first() {
        out = out.replace("{port}", &first.port.to_string());
    }
    let path = |p: PathBuf| p.display().to_string();
    out.replace("{data_dir}", &path(folders.data(id)))
        .replace("{data}", &path(folders.data(id)))
        .replace("{models}", &path(folders.models(text.split_once("{models}").map_or("", |(_, rest)| rest))))
        .replace("{log_dir}", &path(folders.logs()))
        .replace("{logs}", &path(folders.logs()))
        .replace("{state_dir}", &path(folders.state.clone()))
        .replace("{install}", &path(folders.install.clone()))
}

fn start_mode(v: Option<&Value>, what: &str) -> Result<Option<StartMode>, String> {
    match v.and_then(Value::as_str) {
        None => Ok(None),
        Some("always") => Ok(Some(StartMode::Always)),
        Some("on_demand") => Ok(Some(StartMode::OnDemand)),
        Some(other) => Err(format!("{what}: start {other:?} is neither always nor on_demand")),
    }
}

fn rule(v: &Value, base: Option<&Rule>, what: &str) -> Result<Rule, String> {
    let start = v.get("start");
    let small = start_mode(start.and_then(|s| s.get(Tier::Small.key())), what)?;
    let large = start_mode(start.and_then(|s| s.get(Tier::Large.key())), what)?;
    let need = |x: Option<u64>, key: &str| {
        x.or(match key {
            "share_mb" => base.map(|b| b.share_mb),
            _ => base.map(|b| u64::from(b.shed_rank)),
        })
        .ok_or_else(|| format!("{what}: no \"{key}\""))
    };
    Ok(Rule {
        share_mb: need(opt_u64(v, "share_mb", what)?, "share_mb")?,
        cpu_share_mb: opt_u64(v, "cpu_share_mb", what)?,
        shed_rank: u32::try_from(need(opt_u64(v, "shed_rank", what)?, "shed_rank")?).map_err(|_| format!("{what}: shed_rank too large"))?,
        start_small: small.or(base.map(|b| b.start_small)).unwrap_or(StartMode::Always),
        start_large: large.or(base.map(|b| b.start_large)).unwrap_or(StartMode::Always),
        enabled: match v.get("enabled") {
            None | Some(Value::Null) => base.is_none_or(|b| b.enabled),
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(format!("{what}: enabled is not true or false")),
        },
    })
}

impl Policy {
    /// Reads `policy.json`. The shares of every named sidecar that starts with the node must fit in
    /// each tier's budget, or the file is refused: Q29's 8 GB is a promise, not a hope.
    pub fn parse(text: &str, what: &str) -> Result<Policy, String> {
        let v = json::parse(text).map_err(|e| format!("{what}: {e}"))?;
        let budget = field(&v, "budget_mb", what)?;
        let default = rule(field(&v, "default", what)?, None, what)?;
        let mut rules = BTreeMap::new();
        if let Some(map) = v.get("sidecars") {
            for (id, r) in entries(map).ok_or_else(|| format!("{what}: \"sidecars\" is not an object"))? {
                rules.insert(id.clone(), rule(r, Some(&default), &format!("{what}: {id}"))?);
            }
        }
        let policy = Policy {
            budget_small_mb: opt_u64(budget, Tier::Small.key(), what)?.ok_or_else(|| format!("{what}: no budget for 64"))?,
            budget_large_mb: opt_u64(budget, Tier::Large.key(), what)?.ok_or_else(|| format!("{what}: no budget for 128"))?,
            gpu_small_mb: match v.get("gpu_budget_mb") {
                Some(g) => Some(opt_u64(g, Tier::Small.key(), what)?.ok_or_else(|| format!("{what}: no gpu budget for 64"))?),
                None => None,
            },
            gpu_large_mb: match v.get("gpu_budget_mb") {
                Some(g) => Some(opt_u64(g, Tier::Large.key(), what)?.ok_or_else(|| format!("{what}: no gpu budget for 128"))?),
                None => None,
            },
            rules,
            default,
        };
        for tier in [Tier::Small, Tier::Large] {
            // Sidecars that are off until their feature's setup switches them on are not promised.
            let on = || policy.rules.values().filter(|r| r.enabled);
            let always: u64 = on().filter(|r| r.start(tier) == StartMode::Always).map(|r| r.share_mb).sum();
            let largest_on_demand = on().filter(|r| r.start(tier) == StartMode::OnDemand).map(|r| r.share_mb).max().unwrap_or(0);
            if always + largest_on_demand > policy.budget_mb(tier) {
                return Err(format!(
                    "{what}: on the {} GB tier the shares ({} MB always + {} MB on demand) exceed the budget of {} MB",
                    tier.key(),
                    always,
                    largest_on_demand,
                    policy.budget_mb(tier)
                ));
            }
        }
        Ok(policy)
    }
}

impl Settings {
    /// Reads the settings file; a missing file is no choice at all.
    pub fn parse(text: &str, what: &str) -> Result<Settings, String> {
        if text.trim().is_empty() {
            return Ok(Settings::default());
        }
        let v = json::parse(text).map_err(|e| format!("{what}: {e}"))?;
        let mut choices = BTreeMap::new();
        for (id, c) in entries(&v).ok_or_else(|| format!("{what}: not an object"))? {
            let mut choice = Choice {
                enabled: match c.get("enabled") {
                    None | Some(Value::Null) => None,
                    Some(Value::Bool(b)) => Some(*b),
                    Some(_) => return Err(format!("{what}: {id}.enabled is not true or false")),
                },
                share_mb: opt_u64(c, "share_mb", what)?,
                ..Choice::default()
            };
            if let Some(ports) = c.get("ports") {
                for (name, p) in entries(ports).ok_or_else(|| format!("{what}: {id}.ports is not an object"))? {
                    let n = p.as_u64().ok_or_else(|| format!("{what}: {id}.ports.{name} is not a port"))?;
                    choice.ports.insert(name.clone(), port_number(n, what)?);
                }
            }
            choices.insert(id.clone(), choice);
        }
        Ok(Settings { choices })
    }
}

/// Everything `server run --sidecars-dir` starts with: the plans, and a line per file it refused
/// (the other sidecars still run).
#[derive(Debug, Default)]
pub struct Loaded {
    pub plans: Vec<Plan>,
    pub refused: Vec<String>,
    /// The policy's `gpu_budget_mb` for the node's tier (the fleet's GPU ledger; `None`: no limit).
    pub gpu_budget_mb: Option<u64>,
    /// The policy's `budget_mb` for the node's tier: what a sidecar switched on later must fit in,
    /// with the fleet as it runs ([`crate::fleet::Fleet::with_budget`]).
    pub budget_mb: Option<u64>,
}

/// Reads the descriptors' folder (every `*.json` but `policy.json`, in name order) and the
/// settings file, and makes the plans. Two descriptors with one id, or two sidecars on one port,
/// refuse the later one by name.
pub fn load(dir: &Path, settings_path: &Path, tier: Tier, folders: &Folders) -> Result<Loaded, String> {
    load_with(dir, settings_path, tier, folders, |_, _| Vec::new())
}

/// [`load`], and the plans `extra` makes from the same policy and settings (the processes the
/// launcher hands over, Night Shift among them; an id a descriptor already has is dropped), so the
/// budget is checked on the complete list the fleet runs.
pub fn load_with(
    dir: &Path,
    settings_path: &Path,
    tier: Tier,
    folders: &Folders,
    extra: impl FnOnce(&Policy, &Settings) -> Vec<Plan>,
) -> Result<Loaded, String> {
    let (mut loaded, policy, settings) = read_plans(dir, settings_path, tier, folders)?;
    for plan in extra(&policy, &settings) {
        if !loaded.plans.iter().any(|p| p.id == plan.id) {
            loaded.plans.push(plan);
        }
    }
    fit_budget(&mut loaded, &policy, &settings, tier);
    Ok(loaded)
}

/// A privileged install requires a complete inventory before it modifies any retained folder.
/// Budget decisions still use the same policy as startup.
pub(crate) fn managed_plans(
    dir: &Path,
    settings_path: &Path,
    tier: Tier,
    folders: &Folders,
) -> Result<Vec<Plan>, String> {
    let (mut loaded, policy, settings) = read_plans(dir, settings_path, tier, folders)?;
    if !loaded.refused.is_empty() {
        return Err(loaded.refused.join("\n"));
    }
    fit_budget(&mut loaded, &policy, &settings, tier);
    Ok(loaded.plans)
}

fn read_plans(
    dir: &Path,
    settings_path: &Path,
    tier: Tier,
    folders: &Folders,
) -> Result<(Loaded, Policy, Settings), String> {
    let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
    let (policy, settings) = policy_and_settings(dir, settings_path)?;
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .into_iter()
        .filter(|p| p.extension().is_some_and(|x| x == "json") && p.file_name().is_some_and(|n| n != POLICY_FILE))
        .collect();
    names.sort();
    let mut loaded =
        Loaded { gpu_budget_mb: policy.gpu_budget_mb(tier), budget_mb: Some(policy.budget_mb(tier)), ..Loaded::default() };
    for path in names {
        let what = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let plan = read(&path)
            .and_then(|text| Descriptor::parse(&text, &what))
            .and_then(|d| d.plan(&policy, &settings, tier, folders));
        match plan {
            Ok(plan) => {
                if loaded.plans.iter().any(|p| p.id == plan.id) {
                    loaded.refused.push(format!("{what}: sidecar {} is described twice", plan.id));
                } else if let Some((other, mine)) = loaded.plans.iter().filter(|p| p.enabled && plan.enabled).find_map(|p| {
                    // Only listeners that run can collide: a switched-off sidecar holds no port.
                    plan.ports.iter().find(|r| p.ports.iter().any(|q| q.port == r.port)).map(|r| (p.id.clone(), r.clone()))
                }) {
                    loaded.refused.push(format!(
                        "{what}: port {} is also {other}'s; {}",
                        mine.port,
                        plan.port_remedy(&mine.name)
                    ));
                } else {
                    loaded.plans.push(plan);
                }
            }
            Err(e) => loaded.refused.push(e),
        }
    }
    Ok((loaded, policy, settings))
}

/// The policy in DIR and the settings file (a missing settings file is no choice at all).
fn policy_and_settings(dir: &Path, settings_path: &Path) -> Result<(Policy, Settings), String> {
    let path = dir.join(POLICY_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let policy = Policy::parse(&text, POLICY_FILE)?;
    let settings = match std::fs::read_to_string(settings_path) {
        Ok(text) => Settings::parse(&text, &settings_path.display().to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(e) => return Err(format!("{}: {e}", settings_path.display())),
    };
    Ok((policy, settings))
}

/// Whether the settings switch sidecar ID on now (its `enabled`, else the policy's): read again at
/// each start or stop request, as `ragon node remote setup` and `remove` switch their sidecars in
/// the settings while the node runs ([`crate::fleet::Fleet::with_switch`]). Only the switch is read:
/// a port or share the settings also change is taken at the node's next start.
pub fn switched_on(dir: &Path, settings_path: &Path, id: &str) -> Result<bool, String> {
    let (policy, settings) = policy_and_settings(dir, settings_path)?;
    Ok(settings.choices.get(id).and_then(|c| c.enabled).unwrap_or(policy.rule(id).enabled))
}

/// The line a sidecar the budget has no room for is refused with, at the start ([`load`]) and when
/// it is switched on later (src/fleet.rs).
pub fn over_budget_line(id: &str, share_mb: u64, tier: Tier, budget_mb: u64) -> String {
    format!(
        "{id}: not started: with its {share_mb} MB share the sidecars would exceed the {} GB tier's {budget_mb} MB",
        tier.key()
    )
}

/// What the plans may hold at once: every `always` share, and the largest `on_demand` one (one
/// runs at a time, src/fleet.rs).
pub fn shares_at_once(plans: &[Plan]) -> u64 {
    let always: u64 = plans.iter().filter(|p| p.enabled && p.start == StartMode::Always).map(|p| p.share_bytes).sum();
    let on_demand = plans.iter().filter(|p| p.enabled && p.start == StartMode::OnDemand).map(|p| p.share_bytes).max().unwrap_or(0);
    always + on_demand
}

/// Keeps the plans' effective shares (the settings' `share_mb` and sidecars the policy does not
/// name, at its default share) inside the tier's budget: a settings share that breaks it goes back
/// to the policy's, and if that is not enough the lowest shed rank is refused first. Each change
/// is a line in `refused`.
fn fit_budget(loaded: &mut Loaded, policy: &Policy, settings: &Settings, tier: Tier) {
    let budget = policy.budget_mb(tier) << 20;
    let over = |plans: &[Plan]| shares_at_once(plans) > budget;
    if !over(&loaded.plans) {
        return;
    }
    let mut reset = Vec::new();
    for plan in &mut loaded.plans {
        let rule = policy.rule(&plan.id).share_mb << 20;
        if settings.choices.get(&plan.id).and_then(|c| c.share_mb).is_some() && plan.share_bytes != rule {
            plan.share_bytes = rule;
            reset.push(plan.id.clone());
        }
    }
    if !reset.is_empty() {
        loaded.refused.push(format!(
            "{SETTINGS_FILE}: share_mb of {} not taken: the shares would exceed the {} GB tier's {} MB; the policy's shares are used",
            reset.join(", "),
            tier.key(),
            budget >> 20
        ));
    }
    while over(&loaded.plans) {
        let Some(i) = loaded.plans.iter().enumerate().filter(|(_, p)| p.enabled).min_by_key(|(i, p)| (p.shed_rank, usize::MAX - i)).map(|(i, _)| i) else {
            break;
        };
        let plan = loaded.plans.remove(i);
        loaded.refused.push(over_budget_line(&plan.id, plan.share_bytes >> 20, tier, budget >> 20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = r#"{"schema": 1, "id": "searxng", "label": "Web search", "program": "ragon-search.exe",
        "args": ["serve", "--listen", "{addr:http}", "--data", "{data}"], "env": {"X": "{port:http}"},
        "ports": [{"name": "http", "port": 8888, "bind": "lan", "advertise": "search"}],
        "health": {"kind": "http", "port": "http", "path": "/healthz"}, "start_timeout_s": 30, "network": "outbound"}"#;

    const POLICY: &str = r#"{"budget_mb": {"64": 6144, "128": 8192},
        "default": {"share_mb": 512, "shed_rank": 5},
        "sidecars": {"searxng": {"share_mb": 1024, "shed_rank": 4},
                     "voice": {"share_mb": 2048, "shed_rank": 2, "start": {"64": "on_demand"}}}}"#;

    /// Arguments with Windows' joining `\` read as `/`, so one expectation holds on both.
    fn slashed(args: &[String]) -> Vec<String> {
        args.iter().map(|a| a.replace('\\', "/")).collect()
    }

    fn folders() -> Folders {
        Folders { install: PathBuf::from("/opt/ragon"), data_root: PathBuf::from("/var/ragon"), state: PathBuf::from("/var/ragon/node") }
    }

    #[test]
    fn a_descriptor_reads_and_its_placeholders_expand_after_the_settings() {
        let d = Descriptor::parse(SEARCH, "searxng.json").unwrap();
        assert_eq!(d.health, Health::Http { port: "http".into(), path: "/healthz".into() });
        let policy = Policy::parse(POLICY, "policy.json").unwrap();
        let settings = Settings::parse(r#"{"searxng": {"ports": {"http": 8890}}}"#, "s").unwrap();
        let plan = d.plan(&policy, &settings, Tier::Large, &folders()).unwrap();
        assert_eq!(plan.program, PathBuf::from("/opt/ragon/ragon-search.exe"));
        assert_eq!(slashed(&plan.args), ["serve", "--listen", "0.0.0.0:8890", "--data", "/var/ragon/searxng"]);
        assert_eq!(plan.env, [("X".to_string(), "8890".to_string())]);
        assert_eq!((plan.health_port(), plan.share_bytes, plan.shed_rank), (Some(8890), 1024 << 20, 4));
        assert_eq!(plan.log_path, PathBuf::from("/var/ragon/logs/searxng.log"));
        assert!(plan.enabled && plan.start == StartMode::Always);
        assert_eq!(plan.port_setting("http"), "sidecars.json: \"searxng\".ports.\"http\"");
    }

    /// Tracker #217: a kept version reads its own models, and those it lacks from the store.
    #[test]
    fn a_kept_version_reads_the_models_it_was_kept_with() {
        let root = std::env::temp_dir().join(format!("ragon-kept-models-{}", std::process::id()));
        let kept = root.join("0.9.12").join(KEPT_MODELS);
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("small.bin"), "kept").unwrap();
        let folders = Folders { install: root.join("0.9.12").join("node").join("bin"), data_root: root.join("data"), state: root.join("data").join("node") };
        let expand = |text: &str| expand(text, &[], "voice", &folders).replace('\\', "/");
        let under = |folder: &str| root.join(folder).display().to_string().replace('\\', "/");
        assert_eq!(expand("{models}/small.bin"), under("0.9.12/sidecar-models/small.bin"));
        assert_eq!(expand("{models}/other.bin"), under("data/models/other.bin"));
        assert_eq!(expand("{models}"), under("data/models"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_portless_process_with_an_absolute_program_loads_as_the_memory_drill_uses_it() {
        let text = r#"{"schema": 1, "id": "memhog", "label": "Memory hog", "program": "/bin/sh",
            "args": ["-c", "sleep 3600"], "network": "local"}"#;
        let d = Descriptor::parse(text, "memhog.json").unwrap();
        assert_eq!(d.health, Health::Process);
        let settings = Settings::parse(r#"{"memhog": {"share_mb": 64}}"#, "sidecars.json").unwrap();
        let plan = d.plan(&Policy::parse(POLICY, "p").unwrap(), &settings, Tier::Large, &folders()).unwrap();
        assert_eq!(plan.program, PathBuf::from("/bin/sh"));
        assert!(plan.ports.is_empty() && plan.health_port().is_none());
        assert_eq!(plan.share_bytes, 64 << 20);
    }

    #[test]
    fn the_interface_pages_names_are_read_too() {
        let text = SEARCH
            .replace("\"program\"", "\"binary\"")
            .replace("\"{addr:http}\", \"--data\", \"{data}\"", "\"{port}\", \"{data_dir}\", \"{log_dir}\", \"{state_dir}\"")
            .replace("\"network\": \"outbound\"", "\"network\": \"outbound\", \"gpu\": {\"vram_reserve_mb\": 1536}")
            .replace("\"path\": \"/healthz\"", "\"timeout_s\": 5");
        let d = Descriptor::parse(&text, "searxng.json").unwrap();
        assert_eq!((d.program.as_str(), d.vram_reserve_mb, d.health_timeout), ("ragon-search.exe", Some(1536), Duration::from_secs(5)));
        assert_eq!(d.health, Health::Http { port: "http".into(), path: "/healthz".into() });
        let plan = d.plan(&Policy::parse(POLICY, "p").unwrap(), &Settings::default(), Tier::Large, &folders()).unwrap();
        assert_eq!(slashed(&plan.args), ["serve", "--listen", "8888", "/var/ragon/searxng", "/var/ragon/logs", "/var/ragon/node"]);
        let both = SEARCH.replace("\"program\": \"ragon-search.exe\"", "\"program\": \"a\", \"binary\": \"b\"");
        assert!(Descriptor::parse(&both, "x").unwrap_err().contains("not both"));
    }

    #[test]
    fn mistakes_fail_at_load_and_name_the_file() {
        let bad = [
            (SEARCH.replace("\"schema\": 1", "\"schema\": 2"), "schema 2"),
            (SEARCH.replace("\"searxng\"", "\"Search!\""), "is not lower-case"),
            (SEARCH.replace("{data}", "{dta}"), "placeholder {dta}"),
            (SEARCH.replace("{addr:http}", "{addr:ssh}"), "placeholder {addr:ssh}"),
            (SEARCH.replace("\"port\": \"http\"", "\"port\": \"web\""), "not in \"ports\""),
            (SEARCH.replace("\"bind\": \"lan\"", "\"bind\": \"loopback\""), "advertised but listens on loopback"),
            (SEARCH.replace("8888", "70000"), "is not a port"),
        ];
        for (text, needle) in bad {
            let e = Descriptor::parse(&text, "searxng.json").unwrap_err();
            assert!(e.starts_with("searxng.json: ") && e.contains(needle), "{e}");
        }
    }

    #[test]
    fn the_policy_gives_the_tier_its_start_mode_and_refuses_shares_over_the_budget() {
        let policy = Policy::parse(POLICY, "policy.json").unwrap();
        assert_eq!(policy.rule("voice").start(Tier::Small), StartMode::OnDemand);
        assert_eq!(policy.rule("voice").start(Tier::Large), StartMode::Always);
        assert_eq!(policy.rule("unknown").share_mb, 512);
        let over = POLICY.replace("\"128\": 8192", "\"128\": 3000");
        assert!(Policy::parse(&over, "policy.json").unwrap_err().contains("on the 128 GB tier"));
        assert_eq!((Tier::of(64 << 30), Tier::of(128 << 30)), (Tier::Small, Tier::Large));
    }

    #[test]
    fn a_setting_for_a_port_the_sidecar_lacks_is_refused() {
        let d = Descriptor::parse(SEARCH, "searxng.json").unwrap();
        let policy = Policy::parse(POLICY, "policy.json").unwrap();
        let settings = Settings::parse(r#"{"searxng": {"ports": {"ssh": 2223}, "enabled": false}}"#, "s").unwrap();
        assert!(d.plan(&policy, &settings, Tier::Large, &folders()).unwrap_err().contains("no port \"ssh\""));
    }

    #[test]
    fn the_shipped_policy_keeps_the_owners_budget_and_shed_order() {
        let text = include_str!("../sidecars/policy.json");
        let policy = Policy::parse(text, "policy.json").unwrap();
        assert_eq!(policy.budget_mb(Tier::Large), 8192);
        let rank = |id: &str| policy.rule(id).shed_rank;
        assert!(rank("image-search") < rank("voice") && rank("voice") < rank("forge") && rank("forge") < rank("search"));
        for id in ["voice", "image-search"] {
            assert_eq!(policy.rule(id).start(Tier::Small), StartMode::OnDemand);
            assert_eq!(policy.rule(id).start(Tier::Large), StartMode::Always);
        }
        // Every id on the interface page has its own rule.
        for id in ["web", "search", "voice", "image-search", "forge", "bridge-signal", "bridge-telegram", "bridge-matrix", "netbird"] {
            assert!(policy.rules.contains_key(id), "{id}");
        }
        for id in ["search", "forge"] {
            assert_eq!(policy.rule(id).start(Tier::Small), StartMode::Always);
        }
    }

    #[test]
    fn effective_shares_over_the_budget_fall_back_to_the_policy_then_refuse_the_lowest_rank() {
        let dir = std::env::temp_dir().join(format!("sidecar-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(POLICY_FILE), POLICY).unwrap();
        std::fs::write(dir.join("a-search.json"), SEARCH).unwrap();
        // Beside the folder, not in it: every *.json in it is a descriptor.
        let settings = std::env::temp_dir().join(format!("sidecar-budget-settings-{}.json", std::process::id()));
        // 7000: over the 64 GB tier's 6144 alone, so the policy's 1024 is used.
        std::fs::write(&settings, r#"{"searxng": {"share_mb": 7000}}"#).unwrap();
        let loaded = load(&dir, &settings, Tier::Small, &folders()).unwrap();
        assert_eq!(loaded.plans[0].share_bytes, 1024 << 20);
        assert!(loaded.refused[0].contains("share_mb of searxng not taken"), "{:?}", loaded.refused);
        // A raise that fits is taken.
        std::fs::write(&settings, r#"{"searxng": {"share_mb": 2048}}"#).unwrap();
        let loaded = load(&dir, &settings, Tier::Small, &folders()).unwrap();
        assert_eq!((loaded.plans[0].share_bytes, loaded.refused.len()), (2048 << 20, 0));
        // Unnamed sidecars at the default 512 MB (rank 5): the lowest rank goes first, as in a
        // shed, so search (rank 4) is refused and the twelve fit.
        std::fs::remove_file(&settings).unwrap();
        for i in 0..12 {
            let text = SEARCH.replace("searxng", &format!("x{i:02}")).replace("8888", &(9000 + i).to_string());
            std::fs::write(dir.join(format!("b-{i:02}.json")), text).unwrap();
        }
        let loaded = load(&dir, &settings, Tier::Small, &folders()).unwrap();
        assert!(shares_at_once(&loaded.plans) <= 6144 << 20);
        assert_eq!(loaded.plans.len(), 12, "{:?}", loaded.refused);
        assert_eq!(loaded.refused.len(), 1);
        assert!(loaded.refused[0].starts_with("searxng: not started"), "{:?}", loaded.refused);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_handed_over_plan_counts_in_the_budget_with_the_effective_settings() {
        let dir = std::env::temp_dir().join(format!("sidecar-budget-night-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(POLICY_FILE), POLICY).unwrap();
        std::fs::write(dir.join("a-search.json"), SEARCH).unwrap();
        let settings = std::env::temp_dir().join(format!("sidecar-budget-night-settings-{}.json", std::process::id()));
        // Search's raise fits alone (6144 - 512 = 5632) but not with the night's default 512.
        std::fs::write(&settings, r#"{"searxng": {"share_mb": 5700}}"#).unwrap();
        let night = |policy: &Policy, settings: &Settings| {
            let d = Descriptor::process("night", &["ragon".to_string(), "night".to_string()]).unwrap();
            vec![d.plan(policy, settings, Tier::Small, &folders()).unwrap()]
        };
        let alone = load(&dir, &settings, Tier::Small, &folders()).unwrap();
        assert_eq!((alone.plans[0].share_bytes, alone.refused.len()), (5700 << 20, 0));
        let loaded = load_with(&dir, &settings, Tier::Small, &folders(), night).unwrap();
        assert_eq!(loaded.plans.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["searxng", "night"]);
        assert_eq!(loaded.plans[0].share_bytes, 1024 << 20, "{:?}", loaded.refused);
        assert!(shares_at_once(&loaded.plans) <= 6144 << 20);
        assert!(loaded.refused[0].contains("share_mb of searxng not taken"), "{:?}", loaded.refused);
        // The settings reach the handed plan too: its own share_mb is counted.
        std::fs::write(&settings, r#"{"night": {"share_mb": 6000}}"#).unwrap();
        let loaded = load_with(&dir, &settings, Tier::Small, &folders(), night).unwrap();
        assert_eq!(loaded.plans.iter().find(|p| p.id == "night").unwrap().share_bytes, 512 << 20, "{:?}", loaded.refused);
        let _ = std::fs::remove_file(&settings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_loads_each_file_and_refuses_duplicates_without_stopping_the_rest() {
        let dir = std::env::temp_dir().join(format!("sidecar-load-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(POLICY_FILE), POLICY).unwrap();
        std::fs::write(dir.join("a-search.json"), SEARCH).unwrap();
        std::fs::write(dir.join("b-copy.json"), SEARCH).unwrap();
        std::fs::write(dir.join("c-other.json"), SEARCH.replace("searxng", "other")).unwrap();
        std::fs::write(dir.join("d-broken.json"), "{").unwrap();
        let loaded = load(&dir, &dir.join("missing-settings.json"), Tier::Large, &folders()).unwrap();
        assert_eq!(loaded.plans.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["searxng"]);
        assert_eq!(loaded.refused.len(), 3, "{:?}", loaded.refused);
        assert!(loaded.refused[0].contains("described twice"));
        assert!(loaded.refused[1].contains("port 8888 is also searxng's"));
        assert!(loaded.refused[2].starts_with("d-broken.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_switched_off_sidecar_holds_no_port_against_one_that_runs() {
        let dir = std::env::temp_dir().join(format!("sidecar-off-port-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(POLICY_FILE), POLICY).unwrap();
        std::fs::write(dir.join("a-search.json"), SEARCH).unwrap();
        std::fs::write(dir.join("b-other.json"), SEARCH.replace("searxng", "other")).unwrap();
        let settings = std::env::temp_dir().join(format!("sidecar-off-port-settings-{}.json", std::process::id()));
        // The first in name order is off: the second, on the same port, still loads, and runs.
        std::fs::write(&settings, r#"{"searxng": {"enabled": false}}"#).unwrap();
        let loaded = load(&dir, &settings, Tier::Large, &folders()).unwrap();
        assert_eq!(loaded.refused, Vec::<String>::new());
        let on: Vec<(&str, bool)> = loaded.plans.iter().map(|p| (p.id.as_str(), p.enabled)).collect();
        assert_eq!(on, [("searxng", false), ("other", true)]);
        // Both on: the later one is refused, as before.
        std::fs::remove_file(&settings).unwrap();
        let loaded = load(&dir, &settings, Tier::Large, &folders()).unwrap();
        assert!(loaded.refused[0].contains("port 8888 is also searxng's"), "{:?}", loaded.refused);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gpu_device_needs_a_reserve_and_is_placed_at_each_start_not_at_load() {
        let with_device = SEARCH.replace("\"--data\", \"{data}\"", "\"--device\", \"{gpu_device}\"");
        let err = Descriptor::parse(&with_device, "voice.json").unwrap_err();
        assert!(err.contains("placeholder {gpu_device}"), "{err}");
        let reserved = with_device.replace("\"network\": \"outbound\"", "\"network\": \"local\", \"gpu\": {\"vram_reserve_mb\": 1280}");
        let plan = Descriptor::parse(&reserved, "voice.json")
            .unwrap()
            .plan(&Policy::parse(POLICY, "p").unwrap(), &Settings::default(), Tier::Large, &folders())
            .unwrap();
        assert_eq!(plan.args[3..], ["--device", "{gpu_device}"]);
        assert_eq!(plan.vram_reserve_mb, Some(1280));
        assert_eq!((place_gpu(&plan.args[4], true).as_str(), place_gpu(&plan.args[4], false).as_str()), ("auto", "cpu"));
    }

    #[test]
    fn a_policy_entry_can_be_off_by_default_and_counts_only_when_switched_on() {
        let text = r#"{"budget_mb": {"64": 1024, "128": 1024}, "gpu_budget_mb": {"64": 2048, "128": 4096},
            "default": {"share_mb": 512, "shed_rank": 5},
            "sidecars": {"searxng": {"share_mb": 1024, "shed_rank": 4},
                         "homeserver": {"share_mb": 1024, "shed_rank": 5, "enabled": false}}}"#;
        let policy = Policy::parse(text, "p").unwrap();
        assert_eq!((policy.gpu_budget_mb(Tier::Small), policy.gpu_budget_mb(Tier::Large)), (Some(2048), Some(4096)));
        assert!(Policy::parse(&text.replace("\"enabled\": false", "\"enabled\": true"), "p").unwrap_err().contains("exceed the budget"));
        assert!(Policy::parse(&text.replace("false", "\"no\""), "p").unwrap_err().contains("enabled is not true or false"));
        assert!(Policy::parse(POLICY, "p").unwrap().gpu_budget_mb(Tier::Large).is_none(), "no gpu_budget_mb: no limit");
        let d = Descriptor::parse(&SEARCH.replace("searxng", "homeserver").replace("\"outbound\"", "\"confined\"").replace(", \"bind\": \"lan\", \"advertise\": \"search\"", ""), "homeserver.json").unwrap();
        assert_eq!(d.network, Network::Confined);
        let off = d.plan(&policy, &Settings::default(), Tier::Large, &folders()).unwrap();
        assert!(!off.enabled, "off until the settings switch it on");
        let on = d.plan(&policy, &Settings::parse(r#"{"homeserver": {"enabled": true}}"#, "s").unwrap(), Tier::Large, &folders()).unwrap();
        assert!(on.enabled);
        assert!(Descriptor::parse(&SEARCH.replace("\"outbound\"", "\"everywhere\""), "x").unwrap_err().contains("not local, outbound or confined"));
    }

    #[test]
    fn the_shipped_policy_keeps_the_new_sidecars_off_and_budgets_the_gpu() {
        let policy = Policy::parse(include_str!("../sidecars/policy.json"), "policy.json").unwrap();
        for id in ["matrix-homeserver", "netbird", "netbird-server", "netbird-tunnel"] {
            assert!(!policy.rule(id).enabled, "{id}");
        }
        assert!(policy.rule("voice").enabled && policy.default.enabled);
        assert_eq!((policy.gpu_budget_mb(Tier::Small), policy.gpu_budget_mb(Tier::Large)), (Some(2048), Some(4096)));
    }

    #[test]
    fn an_id_is_short_lower_case_and_does_not_start_with_a_hyphen() {
        assert!(id_ok("a") && id_ok("web-2") && id_ok(&"a".repeat(32)));
        for bad in ["", &"a".repeat(33), "-a", "A", "a_b", "a.b", "a b", "a/b", "é", "a\n"] {
            assert!(!id_ok(bad), "{bad:?}");
        }
        assert!(id_ok("a-"), "a trailing hyphen is allowed");
        assert!(id_ok("0"), "so is a leading digit");
    }

    #[test]
    fn only_the_forge_ssh_key_has_a_fixed_port() {
        assert_eq!(fixed_port(Some("forge-ssh")), Some(2222));
        assert_eq!(fixed_port(Some("Forge-SSH")), None);
        assert_eq!(fixed_port(Some("search")), None);
        assert_eq!(fixed_port(None), None);
    }

    #[test]
    fn a_descriptor_refuses_each_malformed_part_and_names_it() {
        let minimal = |extra: &str| format!(r#"{{"schema": 1, "id": "x", "program": "p"{extra}}}"#);
        let port = |body: &str| minimal(&format!(r#", "ports": [{body}]"#));
        let cases = [
            (r#"{"id": "x", "program": "p"}"#.to_string(), "no \"schema\""),
            (r#"{"schema": "1", "id": "x", "program": "p"}"#.to_string(), "not a whole number"),
            (r#"{"schema": 1, "program": "p"}"#.to_string(), "no \"id\""),
            (r#"{"schema": 1, "id": 5, "program": "p"}"#.to_string(), "\"id\" is not a string"),
            (r#"{"schema": 1, "id": "x"}"#.to_string(), "no \"program\""),
            ("[]".to_string(), "no \"schema\""),
            ("not json".to_string(), "x.json: "),
            (minimal(r#", "ports": {}"#), "\"ports\" is not a list"),
            (port(r#"{"name": "a", "port": 1}, {"name": "a", "port": 2}"#), "named twice"),
            (port(r#"{"name": "a"}"#), "0 is not a port"),
            (port(r#"{"name": "a", "port": 0}"#), "0 is not a port"),
            (port(r#"{"name": "a", "port": 65536}"#), "65536 is not a port"),
            (port(r#"{"name": "a", "port": "80"}"#), "not a whole number"),
            (port(r#"{"name": "a", "port": 80, "bind": "any"}"#), "neither loopback nor lan"),
            (port(r#"{"name": "a", "port": 80, "advertise": "search"}"#), "advertised but listens on loopback"),
            (port(r#"{"name": "a", "port": 2223, "bind": "lan", "advertise": "forge-ssh"}"#), "must be 2222"),
            (minimal(r#", "health": {"kind": "ping"}"#), "is not http, tcp or process"),
            (minimal(r#", "health": {"kind": "tcp", "port": "none"}"#), "not in \"ports\""),
            (minimal(r#", "health": {}"#), "no \"kind\""),
            (minimal(r#", "args": "x""#), "\"args\" is not a list"),
            (minimal(r#", "args": [1]"#), "an argument is not a string"),
            (minimal(r#", "env": []"#), "\"env\" is not an object"),
            (minimal(r#", "env": {"A": 1}"#), "env A is not a string"),
            (minimal(r#", "network": "wide""#), "is not local, outbound or confined"),
            (format!(r#"{{"schema": 1, "id": "x", "program": "p", "network": "confined", "ports": [{{"name": "a", "port": 80, "bind": "lan"}}]}}"#), "confined sidecar is reached on loopback only"),
            (minimal(r#", "gpu": {}"#), "gpu needs \"vram_reserve_mb\""),
            (minimal(r#", "gpu": {"vram_reserve_mb": "1"}"#), "not a whole number"),
            (minimal(r#", "start_timeout_s": -1"#), "not a whole number"),
            (minimal(r#", "args": ["{port}"]"#), "placeholder {port}"),
            (minimal(r#", "args": ["{gpu_device}"]"#), "placeholder {gpu_device}"),
            (minimal(r#", "env": {"A": "{port:zz}"}"#), "placeholder {port:zz}"),
            (minimal(r#", "args": ["{bogus:a}"]"#), "placeholder {bogus:a}"),
        ];
        for (text, needle) in cases {
            let e = Descriptor::parse(&text, "x.json").unwrap_err();
            assert!(e.starts_with("x.json: ") && e.contains(needle), "{text}: {e}");
        }
    }

    #[test]
    fn a_descriptor_keeps_its_defaults_when_it_says_little() {
        let d = Descriptor::parse(r#"{"schema": 1, "id": "x", "program": "p", "gpu": null, "health": {"kind": "process"}}"#, "x.json").unwrap();
        assert_eq!((d.label.as_str(), d.network, d.vram_reserve_mb), ("x", Network::Local, None));
        assert_eq!((d.health, d.health_timeout, d.start_timeout, d.stop_grace), (Health::Process, HEALTH_TIMEOUT, Duration::from_secs(60), Duration::from_secs(5)));
        let t = Descriptor::parse(r#"{"schema": 1, "id": "x", "program": "p", "ports": [{"name": "a", "port": 5}], "health": {"kind": "tcp", "port": "a", "timeout_s": 9}, "gpu": {"vram_reserve_mb": 0}, "args": ["{gpu_device}", "{port}", "{port:a}"]}"#, "x.json").unwrap();
        assert_eq!((t.health, t.health_timeout, t.vram_reserve_mb), (Health::Tcp { port: "a".into() }, Duration::from_secs(9), Some(0)));
        assert_eq!(place_gpu("--device {gpu_device} {gpu_device}", true), "--device auto auto");
        assert_eq!(place_gpu("--device {gpu_device}", false), "--device cpu");
        assert_eq!(place_gpu("none", true), "none");
    }

    #[test]
    fn placeholders_are_read_up_to_an_unclosed_brace() {
        assert_eq!(placeholders("a {b} c {d:e}"), ["b", "d:e"]);
        assert_eq!(placeholders("{a}{b}"), ["a", "b"]);
        assert_eq!(placeholders("{a"), Vec::<&str>::new());
        assert_eq!(placeholders("}{"), Vec::<&str>::new());
        assert_eq!(placeholders("{}"), [""]);
        assert!(check_placeholders("{}", &[], false).is_err(), "an empty placeholder names nothing");
        assert!(check_placeholders("plain } text", &[], false).is_ok());
    }

    #[test]
    fn the_policy_and_the_settings_refuse_wrong_types_and_missing_budgets() {
        let policy = |text: &str| Policy::parse(text, "policy.json").unwrap_err();
        assert!(policy(r#"{"default": {"share_mb": 1, "shed_rank": 1}}"#).contains("no \"budget_mb\""));
        assert!(policy(r#"{"budget_mb": {"64": 1}, "default": {"share_mb": 1, "shed_rank": 1}}"#).contains("no budget for 128"));
        assert!(policy(r#"{"budget_mb": {"64": 1, "128": 1}}"#).contains("no \"default\""));
        assert!(policy(r#"{"budget_mb": {"64": 1, "128": 1}, "default": {"share_mb": 1}}"#).contains("no \"shed_rank\""));
        assert!(policy(r#"{"budget_mb": {"64": 1, "128": 1}, "default": {"share_mb": 1, "shed_rank": 4294967296}}"#).contains("shed_rank too large"));
        assert!(policy(r#"{"budget_mb": {"64": 1, "128": 1}, "default": {"share_mb": 1, "shed_rank": 1, "enabled": "yes"}}"#).contains("enabled is not true or false"));
        assert!(policy(r#"{"budget_mb": {"64": 1, "128": 1}, "default": {"share_mb": 1, "shed_rank": 1, "start": {"64": "never"}}}"#).contains("neither always nor on_demand"));
        assert!(policy(r#"{"budget_mb": {"64": 1, "128": 1}, "default": {"share_mb": 1, "shed_rank": 1}, "sidecars": []}"#).contains("\"sidecars\" is not an object"));
        assert!(policy(r#"{"budget_mb": {"64": 1, "128": 1}, "gpu_budget_mb": {"64": 1}, "default": {"share_mb": 1, "shed_rank": 1}}"#).contains("no gpu budget for 128"));
        let ok = Policy::parse(r#"{"budget_mb": {"64": 10, "128": 10}, "default": {"share_mb": 1, "shed_rank": 1}, "sidecars": {"off": {"share_mb": 99, "enabled": false}}}"#, "p").unwrap();
        assert!(!ok.rule("off").enabled, "a sidecar that is off is not promised memory, so 99 over a budget of 10 loads");
        let settings = |text: &str| Settings::parse(text, "sidecars.json").unwrap_err();
        assert!(settings("[]").contains("not an object"));
        assert!(settings(r#"{"a": {"enabled": "no"}}"#).contains("a.enabled is not true or false"));
        assert!(settings(r#"{"a": {"share_mb": "5"}}"#).contains("not a whole number"));
        assert!(settings(r#"{"a": {"ports": []}}"#).contains("a.ports is not an object"));
        assert!(settings(r#"{"a": {"ports": {"p": "1"}}}"#).contains("a.ports.p is not a port"));
        assert!(settings(r#"{"a": {"ports": {"p": 0}}}"#).contains("0 is not a port"));
        assert!(Settings::parse("  \n", "s").is_ok() && Settings::parse("{}", "s").is_ok());
    }
}

