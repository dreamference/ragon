//! The bridge's files (specs/DREAMFERENCE_RAGON_SIGNAL.md §7), all under the state folder the
//! unit gives it (`/var/lib/ragon-signal`, 0700, owned by `ragon-signal`), each replaced
//! whole: written under a temporary name, then renamed. `status.json` is the one file meant to be
//! read by the user, and it goes to the runtime folder and holds no secret.

use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;

use crate::bridge::Delivery;
use crate::bridge::ThreadRef;
use crate::gate::Binding;
use crate::gate::Mode;
use crate::gate::Owner;

/// Writes a file whole, private to the bridge's account.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().ok_or_else(|| std::io::Error::other("no parent folder"))?;
    std::fs::create_dir_all(dir)?;
    let temporary = dir.join(format!(".signal-{:032x}.tmp", rand::random::<u128>()));
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| std::fs::rename(&temporary, path));
    if result.is_err() { let _ = std::fs::remove_file(temporary); }
    result
}

/// `bridge.json`: how the bridge is set up.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub mode: Mode,
    /// The account signal-cli runs (E.164).
    pub account: String,
    /// The bridge account's own id: in linked mode, the owner's; needed to recognise Note to Self.
    pub own_uuid: Option<String>,
    pub owner: Option<Owner>,
    /// A pairing in progress (written by `setup`, removed once the code arrives).
    pub binding: Option<Binding>,
    /// `ragon web`'s port on loopback.
    pub port: u16,
    /// The node's name, for messages.
    pub node: String,
    /// signal-cli's launcher script, and the environment it needs (JAVA_HOME, library path).
    pub signal_cli: PathBuf,
    /// Arguments before signal-cli options (the bundled JVM launcher uses these).
    pub signal_cli_args: Vec<String>,
    pub signal_cli_env: Vec<(String, String)>,
    pub signal_cli_version: String,
    /// Whether the served model takes images (`ModelSpec.supports_vision`); without it images are
    /// saved in the thread's folder and named in the text instead.
    pub vision: bool,
    /// The bridge instance this is (§18): None in a `bridge.json` written before several accounts
    /// existed, which is the first instance, `default`.
    pub instance: Option<String>,
    /// The Linux user whose `ragon web` this instance answers with (§18.1, decision 3), and the only
    /// one who may set it up again, trust or remove it. None before §18: anyone with sudo may.
    pub user: Option<String>,
    /// How a turn is delivered: new messages (default), or edits of one message (§19.8).
    pub delivery: Delivery,
}

impl Config {
    pub fn to_json(&self) -> Value {
        let mode = match &self.mode {
            Mode::Dedicated => json!({ "kind": "dedicated" }),
            Mode::Linked { own_device } => json!({ "kind": "linked", "ownDevice": own_device }),
        };
        json!({
            "mode": mode,
            "account": self.account,
            "ownUuid": self.own_uuid,
            "owner": self.owner.as_ref().map(|o| json!({ "aci": o.aci, "fingerprint": o.fingerprint })),
            "binding": self.binding.as_ref().map(|b| json!({ "code": b.code, "expiresMs": b.expires_ms })),
            "port": self.port,
            "node": self.node,
            "signalCli": self.signal_cli,
            "signalCliArgs": self.signal_cli_args,
            "signalCliEnv": self.signal_cli_env.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            "signalCliVersion": self.signal_cli_version,
            "vision": self.vision,
            "instance": self.instance,
            "user": self.user,
            "delivery": self.delivery.name(),
        })
    }

    pub fn from_json(value: &Value) -> Result<Config, String> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        let mode = match value.pointer("/mode/kind").and_then(Value::as_str) {
            Some("dedicated") | None => Mode::Dedicated,
            Some("linked") => Mode::Linked { own_device: value.pointer("/mode/ownDevice").and_then(Value::as_u64).ok_or("linked mode names no device")? },
            Some(other) => return Err(format!("unknown mode {other}")),
        };
        let owner = value.get("owner").filter(|o| !o.is_null()).map(|o| -> Result<Owner, String> {
            Ok(Owner {
                aci: o.get("aci").and_then(Value::as_str).ok_or("the owner has no account id")?.to_string(),
                fingerprint: o.get("fingerprint").and_then(Value::as_str).ok_or("the owner has no fingerprint")?.to_string(),
            })
        });
        let binding = value.get("binding").filter(|b| !b.is_null()).and_then(|b| {
            Some(Binding { code: b.get("code")?.as_str()?.to_string(), expires_ms: b.get("expiresMs")?.as_u64()? })
        });
        Ok(Config {
            mode,
            account: text("account").ok_or("bridge.json names no account")?,
            own_uuid: text("ownUuid"),
            owner: owner.transpose()?,
            binding,
            port: value.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).unwrap_or(3100),
            node: text("node").unwrap_or_default(),
            signal_cli: PathBuf::from(text("signalCli").ok_or("bridge.json names no signal-cli")?),
            signal_cli_args: match value.get("signalCliArgs") {
                None => Vec::new(),
                Some(args) => args.as_array().ok_or("invalid signalCliArgs")?.iter()
                    .map(|arg| arg.as_str().map(str::to_owned).ok_or("invalid signalCliArgs"))
                    .collect::<Result<_, _>>()?,
            },
            signal_cli_env: value
                .get("signalCliEnv")
                .and_then(Value::as_array)
                .map(|pairs| {
                    pairs
                        .iter()
                        .filter_map(|pair| Some((pair.get(0)?.as_str()?.to_string(), pair.get(1)?.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default(),
            signal_cli_version: text("signalCliVersion").unwrap_or_default(),
            vision: value.get("vision").and_then(Value::as_bool).unwrap_or(false),
            instance: text("instance"),
            user: text("user"),
            delivery: match text("delivery") {
                None => Delivery::Messages,
                Some(name) => Delivery::parse(&name).ok_or(format!("unknown delivery {name}; messages or edit"))?,
            },
        })
    }

    pub fn load(state: &Path) -> Result<Config, String> {
        Self::load_with_port_revision(state).map(|(config, _)| config)
    }

    pub(crate) fn load_with_port_revision(state: &Path) -> Result<(Self, Option<String>), String> {
        let path = state.join("bridge.json");
        let text = std::fs::read_to_string(&path).map_err(|err| format!("{}: {err} (run `ragon signal setup`)", path.display()))?;
        let value: Value = serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))?;
        let revision = value.get("portRevision").and_then(Value::as_str).map(str::to_owned);
        Ok((Self::from_json(&value)?, revision))
    }

    pub fn save(&self, state: &Path) -> std::io::Result<()> {
        let revision = match Self::load_with_port_revision(state) {
            Ok((old, revision)) if old.port == self.port => revision,
            _ => Some(new_revision()),
        };
        let mut value = self.to_json();
        value["portRevision"] = json!(revision);
        write_private(&state.join("bridge.json"), serde_json::to_string_pretty(&value).unwrap_or_default().as_bytes())
    }
}

/// The file of an unbound bridge's conversation, in its state folder.
pub const CONVERSATION_FILE: &str = "conversation.json";

/// `conversation.json`: the thread in use, the recent ones, and what the gate remembers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Conversation {
    pub current: Option<String>,
    pub recent: Vec<ThreadRef>,
    pub seen: Vec<u64>,
    pub ignored: u64,
    pub identity_refusals: u64,
    /// When the conversation last moved (§19.2).
    pub last_activity_ms: Option<u64>,
    /// The last Night Shift report sent here (its file name, §19.7).
    pub night_seen: Option<String>,
    /// The last scheduled automation report stamp sent here (milliseconds, AUTOMATIONS §4.7).
    pub automation_seen: Option<i64>,
    /// A question was taken and not yet answered, so a restart has something to own up to.
    pub unanswered: bool,
    /// A card was open, or closed unanswered: after a restart an answer to it may still arrive.
    pub open_card: bool,
}

impl Conversation {
    pub fn to_json(&self) -> Value {
        json!({
            "current": self.current,
            "recent": self.recent.iter().map(|t| json!({ "id": t.id, "title": t.title })).collect::<Vec<_>>(),
            "seen": self.seen,
            "ignored": self.ignored,
            "identityRefusals": self.identity_refusals,
            "lastActivityMs": self.last_activity_ms,
            "nightSeen": self.night_seen,
            "automationSeen": self.automation_seen,
            "unanswered": self.unanswered,
            "openCard": self.open_card,
        })
    }

    pub fn from_json(value: &Value) -> Conversation {
        Conversation {
            current: value.get("current").and_then(Value::as_str).map(str::to_string),
            recent: value
                .get("recent")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|t| Some(ThreadRef { id: t.get("id")?.as_str()?.to_string(), title: t.get("title")?.as_str()?.to_string() }))
                        .collect()
                })
                .unwrap_or_default(),
            seen: value.get("seen").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_u64).collect()).unwrap_or_default(),
            ignored: value.get("ignored").and_then(Value::as_u64).unwrap_or(0),
            identity_refusals: value.get("identityRefusals").and_then(Value::as_u64).unwrap_or(0),
            last_activity_ms: value.get("lastActivityMs").and_then(Value::as_u64),
            night_seen: value.get("nightSeen").and_then(Value::as_str).map(str::to_string),
            automation_seen: value.get("automationSeen").and_then(Value::as_i64),
            unanswered: value.get("unanswered").and_then(Value::as_bool).unwrap_or(false),
            open_card: value.get("openCard").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    /// A missing or unreadable file is an empty conversation: nothing in it is worth refusing to start.
    pub fn load(state: &Path) -> Conversation {
        std::fs::read_to_string(state.join(CONVERSATION_FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .map(|value| Conversation::from_json(&value))
            .unwrap_or_default()
    }

    pub fn save(&self, state: &Path) -> std::io::Result<()> {
        write_private(&state.join(CONVERSATION_FILE), self.to_json().to_string().as_bytes())
    }

    /// Whether the bridge's folder still holds a conversation of its own (one from before the
    /// binding: a bound bridge keeps it in the account's home, through `ragon web`).
    pub fn on_disk(state: &Path) -> bool {
        state.join(CONVERSATION_FILE).exists()
    }

    /// Removes the folder's own copy once `ragon web` holds it.
    pub fn remove_from_disk(state: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(state.join(CONVERSATION_FILE)) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }
}

/// `binding.json`: the Ragon account this Signal account is bound to (specs/DREAMFERENCE_AUTH.md
/// §14.1) and the key the primary minted for the binding. With it the bridge reaches `ragon web`
/// as that account (`Authorization: Bearer`), not with the device cookie, which stays beside it
/// until `ragon signal migrate` has seen the binding answer a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountBinding {
    /// The node user's name.
    pub username: String,
    /// The binding's key (`sk-ragon-…`, named `bridge-…` at the primary).
    pub key: String,
    /// The chat identity the primary bound: this bridge's Signal account (E.164).
    pub identity: String,
}

impl AccountBinding {
    pub fn to_json(&self) -> Value {
        json!({ "username": self.username, "key": self.key, "identity": self.identity })
    }

    pub fn from_json(value: &Value) -> Option<AccountBinding> {
        let field = |name: &str| value.get(name).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        Some(AccountBinding { username: field("username")?, key: field("key")?, identity: field("identity")? })
    }

    /// The credential string the agent calls take (agent::credential_line).
    pub fn credential(&self) -> String {
        format!("{}{}", crate::agent::BEARER, self.key)
    }
}

/// The account binding, when the bridge has one.
pub fn load_binding(state: &Path) -> Option<AccountBinding> {
    load_binding_with_revision(state).map(|(binding, _)| binding)
}

pub(crate) fn load_binding_with_revision(state: &Path) -> Option<(AccountBinding, Option<String>)> {
    let text = std::fs::read_to_string(state.join("binding.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let revision = value.get("bindingRevision").and_then(Value::as_str).map(str::to_owned);
    Some((AccountBinding::from_json(&value)?, revision))
}

fn new_revision() -> String {
    format!("{:032x}", rand::random::<u128>())
}

pub fn save_binding(state: &Path, binding: &AccountBinding) -> std::io::Result<()> {
    let mut value = binding.to_json();
    value["bindingRevision"] = json!(new_revision());
    write_private(&state.join("binding.json"), value.to_string().as_bytes())
}

/// Identifies the settings an answer actually used. Older files lack revisions, so a new daemon
/// can attest to their binding and port, but an older daemon's bare timestamp cannot attest to it.
pub(crate) fn binding_generation(
    config: &Config,
    port_revision: Option<&str>,
    binding: &AccountBinding,
    binding_revision: Option<&str>,
) -> String {
    use sha2::{Digest, Sha256};
    let fields = json!([config.account, config.port, port_revision, binding.to_json(), binding_revision]);
    format!("{:x}", Sha256::digest(fields.to_string().as_bytes()))
}

pub(crate) const BINDING_ANSWER_FILE: &str = "binding-answer.json";

pub(crate) fn load_binding_answer(state: &Path, generation: &str) -> Option<u64> {
    let text = std::fs::read_to_string(state.join(BINDING_ANSWER_FILE)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    if value.get("generation")?.as_str()? != generation {
        return None;
    }
    value.get("answeredMs")?.as_u64().filter(|ms| *ms > 0)
}

pub(crate) fn save_binding_answer(state: &Path, generation: &str, answered: u64) -> std::io::Result<()> {
    let value = json!({ "generation": generation, "answeredMs": answered });
    write_private(&state.join(BINDING_ANSWER_FILE), value.to_string().as_bytes())
}

/// Removes the account binding (a migration rolled back); true when there was one.
pub fn remove_binding(state: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(state.join("binding.json")) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Removes the device cookie, once the old device is revoked in `ragon web`; true when there was one.
pub fn remove_cookie(state: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(state.join("device-cookie")) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// The `ragon web` device cookie (`ragon_device=…`).
pub fn load_cookie(state: &Path) -> Option<String> {
    std::fs::read_to_string(state.join("device-cookie")).ok().map(|c| c.trim().to_string()).filter(|c| !c.is_empty())
}

pub fn save_cookie(state: &Path, cookie: &str) -> std::io::Result<()> {
    write_private(&state.join("device-cookie"), cookie.as_bytes())
}

/// Writes `status.json` for `ragon signal status`, readable by anyone: no secret, no message text.
pub fn write_status(runtime: &Path, status: &Value) -> std::io::Result<()> {
    std::fs::create_dir_all(runtime)?;
    let path = runtime.join("status.json");
    let temporary = runtime.join(".status.json.tmp");
    std::fs::write(&temporary, status.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o644))?;
    }
    std::fs::rename(temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-signal-state-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample() -> Config {
        Config {
            mode: Mode::Linked { own_device: 4 },
            account: "+15550000".to_string(),
            own_uuid: Some("me".to_string()),
            owner: Some(Owner { aci: "me".to_string(), fingerprint: "05ab".to_string() }),
            binding: Some(Binding { code: "123456".to_string(), expires_ms: 9 }),
            port: 3100,
            node: "gx10".to_string(),
            signal_cli: PathBuf::from("/opt/ragon/signal-cli-0.14.9/bin/signal-cli"),
            signal_cli_args: Vec::new(),
            signal_cli_env: vec![("JAVA_HOME".to_string(), "/opt/ragon/jdk-25.0.4.1+1-jre".to_string())],
            signal_cli_version: "0.14.9".to_string(),
            vision: true,
            instance: Some("work".to_string()),
            user: Some("owner".to_string()),
            delivery: Delivery::Edit,
        }
    }

    #[test]
    fn delivery_defaults_to_messages_and_only_two_values_load() {
        let mut json = sample().to_json();
        assert_eq!(json["delivery"], "edit");
        json.as_object_mut().unwrap().remove("delivery");
        assert_eq!(Config::from_json(&json).unwrap().delivery, Delivery::Messages, "a bridge.json from before the setting");
        json["delivery"] = serde_json::json!("messages");
        assert_eq!(Config::from_json(&json).unwrap().delivery, Delivery::Messages);
        json["delivery"] = serde_json::json!("stream");
        assert!(Config::from_json(&json).is_err());
    }

    #[test]
    fn the_config_round_trips_and_is_private() {
        let dir = scratch("config");
        sample().save(&dir).unwrap();
        assert_eq!(Config::load(&dir).unwrap(), sample());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("bridge.json")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(Config::load(&dir.join("missing")).unwrap_err().contains("ragon signal setup"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bridge_json_from_before_several_accounts_still_loads() {
        // What `init` wrote before §18: no instance, no user. The live first bridge reads it after
        // `setup --refresh` installs this binary.
        let mut old = sample().to_json();
        let object = old.as_object_mut().unwrap();
        object.remove("signalCliArgs");
        object.remove("instance");
        object.remove("user");
        let config = Config::from_json(&old).unwrap();
        assert!(config.signal_cli_args.is_empty());
        assert_eq!((config.instance, config.user), (None, None));
        assert_eq!(config.account, "+15550000");
    }

    #[test]
    fn the_conversation_round_trips_and_a_bad_file_is_empty() {
        let dir = scratch("conversation");
        let conversation = Conversation {
            current: Some("t1".to_string()),
            recent: vec![ThreadRef { id: "t1".to_string(), title: "hello".to_string() }],
            seen: vec![1, 2, 3],
            ignored: 4,
            identity_refusals: 1,
            last_activity_ms: Some(1_792_000_000_000),
            night_seen: Some("2015-10-21.md".to_string()),
            automation_seen: Some(1_796_083_200_000),
            unanswered: true,
            open_card: true,
        };
        conversation.save(&dir).unwrap();
        assert_eq!(Conversation::load(&dir), conversation);
        assert_eq!(Conversation::from_json(&json!({"nightSeen": "2015-10-21.md"})).automation_seen, None);
        std::fs::write(dir.join("conversation.json"), "{broken").unwrap();
        assert_eq!(Conversation::load(&dir), Conversation::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_cookie_and_the_status() {
        let dir = scratch("cookie");
        assert_eq!(load_cookie(&dir), None);
        save_cookie(&dir, "ragon_device=abc\n").unwrap();
        assert_eq!(load_cookie(&dir).as_deref(), Some("ragon_device=abc"));
        write_status(&dir.join("run"), &json!({"running": true})).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("run/status.json")).unwrap(), r#"{"running":true}"#);
        #[cfg(unix)]
        {
            // The one file meant for the user, so not private like the others.
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("run/status.json")).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o644);
        }
        assert!(!dir.join("run/.status.json.tmp").exists(), "written under a temporary name, then renamed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".signal-")).collect()
    }

    #[test]
    fn write_private_replaces_the_file_and_leaves_no_temporary() {
        let dir = scratch("wp-ok");
        let path = dir.join("bridge.json");
        write_private(&path, b"one").unwrap();
        write_private(&path, b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        assert!(leftovers(&dir).is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn write_private_removes_its_temporary_when_the_rename_fails() {
        let dir = scratch("wp-fail");
        // A directory at the target makes the final rename fail.
        let path = dir.join("target");
        std::fs::create_dir_all(path.join("inner")).unwrap();
        assert!(write_private(&path, b"x").is_err());
        assert!(leftovers(&dir).is_empty());
        assert!(path.join("inner").is_dir());
    }

    #[test]
    fn signal_cli_args_round_trip_through_bridge_json() {
        let mut config = sample();
        config.signal_cli_args = vec!["-jar".to_string(), "signal cli.jar".to_string()];
        let back = Config::from_json(&config.to_json()).unwrap();
        assert_eq!(back.signal_cli_args, vec!["-jar".to_string(), "signal cli.jar".to_string()]);
    }

    #[test]
    fn invalid_signal_cli_args_are_refused() {
        for bad in [serde_json::json!("-jar"), serde_json::json!(["-jar", 7]), serde_json::json!({"a": 1})] {
            let mut value = sample().to_json();
            value.as_object_mut().unwrap().insert("signalCliArgs".to_string(), bad);
            assert!(Config::from_json(&value).is_err());
        }
    }

    #[test]
    fn signal_cli_args_must_be_a_list_of_strings() {
        let mut json = sample().to_json();
        json["signalCliArgs"] = serde_json::json!(["--a", "b"]);
        assert_eq!(Config::from_json(&json).unwrap().signal_cli_args, vec!["--a".to_string(), "b".to_string()]);
        assert_eq!(Config::from_json(&sample().to_json()).unwrap().signal_cli_args, Vec::<String>::new());
        json["signalCliArgs"] = serde_json::json!("--a");
        assert!(Config::from_json(&json).is_err(), "a bare string is not a list");
        json["signalCliArgs"] = serde_json::json!(["--a", 3]);
        assert!(Config::from_json(&json).is_err(), "every entry is a string");
    }

    #[test]
    fn a_failed_private_write_leaves_the_old_file_and_no_temporary() {
        let dir = scratch("failedwrite");
        let target = dir.join("bridge.json");
        write_private(&target, b"old").unwrap();
        // A directory in the way makes the final rename fail.
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(blocked.join("inner")).unwrap();
        assert!(write_private(&blocked, b"new").is_err());
        assert!(blocked.is_dir());
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        let stray: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".signal-")).collect();
        assert!(stray.is_empty(), "temporary left behind: {stray:?}");
        write_private(&target, b"new").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn port_revision_survives_an_ordinary_save_and_changes_on_a_port_round_trip() {
        let dir = std::env::temp_dir().join(format!("ragon-signal-port-revision-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = sample();
        config.save(&dir).unwrap();
        let original = Config::load_with_port_revision(&dir).unwrap().1.unwrap();
        config.save(&dir).unwrap();
        assert_eq!(Config::load_with_port_revision(&dir).unwrap().1.as_deref(), Some(original.as_str()));
        config.port += 1;
        config.save(&dir).unwrap();
        config.port -= 1;
        config.save(&dir).unwrap();
        assert_ne!(Config::load_with_port_revision(&dir).unwrap().1.as_deref(), Some(original.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
