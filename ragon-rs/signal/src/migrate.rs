//! `ragon signal migrate`: moves a running bridge from its `ragon web` device cookie onto an
//! account binding (AUTH §14.1), keeping everything it has (specs/DREAMFERENCE_RAGON_SIGNAL.md,
//! "Moving a bridge onto an account").
//!
//! The Signal side does not change at all: the same linked device, the same signal-cli store, the
//! same `conversation.json`, so Note to Self continues the thread it was in. What changes is how the
//! bridge reaches `ragon web`: `binding.json` (a per-binding key, sent as Bearer) instead of the
//! device cookie, and, with `--port`, which `ragon web` (another person's own, serving their root).
//!
//! The steps, each one printed before it runs and skipped when it is already done, so a second run
//! continues where the first stopped:
//! 1. read the bridge's credential (`ragon-signal credential`: binding user, cookie, number, port);
//! 2. stop the unit and back up its whole state folder to a root-only 0700
//!    `/var/backups/ragon-signal/<instance>-<UTC stamp>`, compared with `diff -r` before going on,
//!    and `ragon web`'s device list beside the user's own backups;
//! 3. bind the bridge's Signal number to the account on the primary (`ragon-admin node user bind`,
//!    the key piped to `ragon-signal account-bind`, never on a command line), and `set-port`;
//! 4. start the unit and probe: the binding key opens `/ws` and reads the current thread, and the
//!    bridge's status says it answers with the binding.
//!    A failure in 2-4 restores `bridge.json` and `binding.json` from the backup, and the
//!    `conversation.json` a first bound start handed over, unbinds on the primary and starts the
//!    unit again: the bridge is back on its cookie as it was.
//! 5. wait until the bridge has answered a message through the binding (`bindingAnsweredMs`), and
//!    only then revoke the old device in `ragon web` and delete the cookie. Without an answer within
//!    `--wait` minutes the cookie stays (the bridge falls back to it if the key is refused) and a
//!    second run finishes the job.

use std::time::Duration;

use serde_json::Value;

use crate::unit::Instance;

/// Where the bridge state backups go: root's, 0700.
pub const BACKUP_ROOT: &str = "/var/backups/ragon-signal";

/// Exit status when the binding works but has not answered a message yet: the old device stays.
pub const WAITING: i32 = 4;

/// What the migration runs on: commands, the bridge's public status, the clock and the output.
/// The node's own runs them; the tests script them.
pub trait Ops {
    /// Runs a command (stdin text, if any, goes to its stdin); its output on success.
    fn run(&mut self, command: &[String], stdin: Option<&str>) -> Result<String, String>;
    /// The bridge's public status file.
    fn status(&mut self) -> Option<Value>;
    /// Milliseconds since the epoch.
    fn now_ms(&self) -> u64;
    fn sleep(&mut self, duration: Duration);
    fn say(&mut self, line: &str);
}

/// What to migrate.
#[derive(Clone, Debug)]
pub struct Plan {
    pub instance: Instance,
    /// The account the bridge is bound to.
    pub username: String,
    /// The `ragon web` port to answer with, when it changes (another person's own).
    pub port: Option<u16>,
    /// How long to wait for the first answer through the binding.
    pub wait: Duration,
    pub dry_run: bool,
    /// `YYYYMMDDTHHMMSSZ`, for the backup folders.
    pub stamp: String,
    /// `ragon web`'s device list (`<codex_home>/web/devices.json`).
    pub devices: String,
    /// The user's own backup folder for it.
    pub user_backups: String,
    /// The `ragon-signal` binary as the bridge's account runs it.
    pub bridge: String,
}

/// What `ragon-signal credential` says of a bridge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Credential {
    pub bound_to: Option<String>,
    pub binding_generation: Option<String>,
    pub cookie: bool,
    pub number: String,
    pub port: u16,
}

impl Credential {
    pub fn parse(text: &str) -> Option<Credential> {
        let value: Value = serde_json::from_str(text.lines().rev().find(|l| l.trim_start().starts_with('{'))?).ok()?;
        Some(Credential {
            bound_to: value.pointer("/binding/username").and_then(Value::as_str).map(str::to_string),
            binding_generation: value.get("bindingGeneration").and_then(Value::as_str).map(str::to_owned),
            cookie: value.get("cookie").and_then(Value::as_bool).unwrap_or(false),
            number: value.get("account").and_then(Value::as_str)?.to_string(),
            port: value.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok())?,
        })
    }
}

fn words(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| (*p).to_string()).collect()
}

impl Plan {
    fn as_bridge(&self, parts: &[&str]) -> Vec<String> {
        let mut command = words(&["sudo", "-u", &self.instance.account(), &self.bridge]);
        command.extend(words(parts));
        command
    }

    fn state(&self) -> String {
        self.instance.state_dir()
    }

    fn backup_dir(&self) -> String {
        format!("{BACKUP_ROOT}/{}-{}", self.instance.name(), self.stamp)
    }

    fn unit(&self) -> String {
        self.instance.unit_name()
    }
}

/// Runs one step: prints it, runs it unless this is a dry run.
fn step(plan: &Plan, ops: &mut dyn Ops, what: &str, command: Vec<String>, stdin: Option<&str>) -> Result<String, String> {
    ops.say(&format!("  {what}: {}", command.join(" ")));
    if plan.dry_run {
        return Ok(String::new());
    }
    ops.run(&command, stdin).map_err(|err| format!("{what} failed: {}", err.trim()))
}

/// Runs the migration; the exit status.
pub fn migrate(plan: &Plan, ops: &mut dyn Ops) -> i32 {
    let state = plan.state();
    let before = match read_credential(plan, ops) {
        Ok(before) => before,
        Err(err) => {
            ops.say(&format!("❌ Could not read the bridge `{}`: {}", plan.instance.name(), err.trim()));
            return 1;
        }
    };
    let needs_bind = before.bound_to.as_deref() != Some(plan.username.as_str());
    let needs_port = plan.port.is_some_and(|port| port != before.port);
    if !needs_bind && !needs_port && !before.cookie {
        ops.say(&format!("✅ The bridge `{}` already answers as {} with its binding key; nothing to do.", plan.instance.name(), plan.username));
        return 0;
    }
    ops.say(&format!(
        "{} the bridge `{}` (Signal {}) onto the account {}{}:",
        if plan.dry_run { "Would move" } else { "Moving" },
        plan.instance.name(),
        before.number,
        plan.username,
        plan.port.map(|p| format!(", answering with the ragon web on port {p}")).unwrap_or_default()
    ));
    let switched = needs_bind || needs_port;
    let started = switched.then(|| ops.now_ms());
    if switched {
        if let Err(err) = switch(plan, ops, &before, needs_bind, needs_port) {
            ops.say(&format!("❌ {err}"));
            if !plan.dry_run {
                roll_back(plan, ops, &before, needs_bind);
            }
            return 1;
        }
    }
    if plan.dry_run {
        ops.say("  then, once Ragon has answered a message through the binding:");
        ops.say(&format!("  revoke the old device: ragon web revoke {}", plan.instance.device_name()));
        ops.say(&format!("  delete the cookie: {}", plan.as_bridge(&["forget-cookie", "--state", &state]).join(" ")));
        return 0;
    }
    if !before.cookie {
        ops.say(&format!("✅ The bridge `{}` answers as {} with its binding key.", plan.instance.name(), plan.username));
        return 0;
    }
    let current = if switched { read_credential(plan, ops).ok() } else { Some(before.clone()) };
    let generation = current
        .filter(|c| c.bound_to.as_deref() == Some(plan.username.as_str())
            && c.port == plan.port.unwrap_or(before.port) && c.number == before.number)
        .and_then(|c| c.binding_generation);
    finish(plan, ops, started, generation.as_deref())
}

fn read_credential(plan: &Plan, ops: &mut dyn Ops) -> Result<Credential, String> {
    let output = ops.run(&plan.as_bridge(&["credential", "--state", &plan.state()]), None)?;
    Credential::parse(&output).ok_or_else(|| "invalid bridge credential".to_string())
}

/// Steps 2-4: back up, bind, set the port, start, probe.
fn switch(plan: &Plan, ops: &mut dyn Ops, before: &Credential, needs_bind: bool, needs_port: bool) -> Result<(), String> {
    let (state, backup, unit) = (plan.state(), plan.backup_dir(), plan.unit());
    step(plan, ops, "stop the bridge (Signal keeps its messages meanwhile)", words(&["sudo", "systemctl", "stop", &unit]), None)?;
    step(plan, ops, "a root-only backup folder", words(&["sudo", "install", "-d", "-m", "0700", BACKUP_ROOT]), None)?;
    step(plan, ops, "back up the bridge's state", words(&["sudo", "cp", "-a", &state, &backup]), None)?;
    step(plan, ops, "check the backup", words(&["sudo", "diff", "-r", &state, &backup]), None)?;
    let user_backup = format!("{}/signal-migrate-{}-{}", plan.user_backups, plan.instance.name(), plan.stamp);
    step(plan, ops, "a backup folder for ragon web's devices", words(&["install", "-d", "-m", "0700", &user_backup]), None)?;
    step(plan, ops, "back up ragon web's devices", words(&["cp", "-a", &plan.devices, &user_backup]), None)?;
    if needs_bind {
        let bind = words(&["ragon-admin", "node", "user", "bind", &plan.username, "signal", &before.number]);
        let line = step(plan, ops, "bind the Signal number to the account on the primary", bind, None)?;
        let line = line.lines().find(|l| l.trim_start().starts_with('{')).unwrap_or_default().to_string();
        if !plan.dry_run && line.is_empty() {
            return Err("ragon-admin printed no binding".to_string());
        }
        step(plan, ops, "hand the binding key to the bridge (on its stdin)", plan.as_bridge(&["account-bind", "--state", &state]), Some(&format!("{line}\n")))?;
    }
    if let (true, Some(port)) = (needs_port, plan.port) {
        step(plan, ops, "answer with that ragon web", plan.as_bridge(&["set-port", "--state", &state, "--port", &port.to_string()]), None)?;
    }
    let restarted = ops.now_ms();
    step(plan, ops, "start the bridge", words(&["sudo", "systemctl", "start", &unit]), None)?;
    step(plan, ops, "probe ragon web with the binding key", plan.as_bridge(&["probe", "--state", &state]), None)?;
    if plan.dry_run {
        return Ok(());
    }
    // The restarted bridge's own word: connected to ragon web, with the binding key (after a
    // refusal it would say `device`, having fallen back to the cookie).
    for _ in 0..20 {
        let status = ops.status().unwrap_or(Value::Null);
        let fresh = status.get("updatedMs").and_then(Value::as_u64).is_some_and(|ms| ms >= restarted);
        let bound = status.get("credential").and_then(Value::as_str) == Some("binding");
        if fresh && bound && status.get("webConnected").and_then(Value::as_bool) == Some(true) {
            ops.say("  the bridge is connected with its binding key");
            return Ok(());
        }
        ops.sleep(Duration::from_secs(3));
    }
    Err("the restarted bridge did not report a connection with its binding key within a minute".to_string())
}

/// Puts back what [`switch`] changed: the bridge's settings and binding from the backup, the new
/// binding removed on the primary, the unit started.
fn roll_back(plan: &Plan, ops: &mut dyn Ops, before: &Credential, bound: bool) {
    let (state, backup, unit) = (plan.state(), plan.backup_dir(), plan.unit());
    ops.say("Rolling back:");
    let _ = step(plan, ops, "stop the bridge", words(&["sudo", "systemctl", "stop", &unit]), None);
    let _ = step(plan, ops, "its settings as they were", words(&["sudo", "cp", "-a", &format!("{backup}/bridge.json"), &format!("{state}/bridge.json")]), None);
    if before.bound_to.is_some() {
        let _ = step(plan, ops, "its binding as it was", words(&["sudo", "cp", "-a", &format!("{backup}/binding.json"), &format!("{state}/binding.json")]), None);
        let name = crate::state::BINDING_ANSWER_FILE;
        let saved_answer = format!("{backup}/{name}");
        if ops.run(&words(&["sudo", "test", "-f", &saved_answer]), None).is_ok() {
            let _ = step(plan, ops, "its saved binding answer", words(&["sudo", "cp", "-a", &saved_answer, &format!("{state}/{name}")]), None);
        }
    } else {
        let _ = step(plan, ops, "no binding, as before", plan.as_bridge(&["account-unbind", "--state", &state]), None);
        // A bound start hands the folder's conversation over to the account's home and removes it
        // (serve.rs open_conversation). A copy still in the folder is newer than the backup's.
        let name = crate::state::CONVERSATION_FILE;
        let (saved, current) = (format!("{backup}/{name}"), format!("{state}/{name}"));
        if ops.run(&words(&["sudo", "test", "-f", &saved]), None).is_ok() && ops.run(&words(&["sudo", "test", "!", "-e", &current]), None).is_ok() {
            let _ = step(plan, ops, "its conversation as it was", words(&["sudo", "cp", "-a", &saved, &current]), None);
        }
    }
    if bound {
        let _ = step(plan, ops, "the new binding removed on the primary", words(&["ragon-admin", "node", "user", "unbind", &plan.username, "signal", &before.number]), None);
    }
    let _ = step(plan, ops, "start the bridge", words(&["sudo", "systemctl", "start", &unit]), None);
    ops.say(&format!("The bridge answers as before. Its backup stays in {backup}."));
}

/// Step 5: waits for an answer through the binding, then retires the cookie.
fn finish(plan: &Plan, ops: &mut dyn Ops, started: Option<u64>, generation: Option<&str>) -> i32 {
    let minutes = plan.wait.as_secs().div_ceil(60);
    ops.say(&format!(
        "Send an ordinary question in Signal's Note to Self now. The old device is revoked once Ragon has answered it through the binding (waiting up to {minutes} min)."
    ));
    let deadline = ops.now_ms() + u64::try_from(plan.wait.as_millis()).unwrap_or(u64::MAX);
    loop {
        let answered = generation.is_some() && ops.status().is_some_and(|status| {
            status.get("credential").and_then(Value::as_str) == Some("binding")
                && status.get("webConnected").and_then(Value::as_bool) == Some(true)
                && status.get("bindingGeneration").and_then(Value::as_str) == generation
                && status.get("bindingAnsweredMs").and_then(Value::as_u64)
                    .is_some_and(|answered| answered > 0 && started.is_none_or(|start| answered >= start))
        });
        if answered && read_credential(plan, ops).is_ok_and(|credential| {
            credential.binding_generation.as_deref() == generation
        }) {
            break;
        }
        if ops.now_ms() >= deadline {
            ops.say(&format!(
                "⏸  No answer through the binding yet. The bridge works with its binding key and keeps its old device. Send an ordinary question in Note to Self, wait for the answer, then run `ragon signal migrate --name {}` again.",
                plan.instance.name()
            ));
            return WAITING;
        }
        ops.sleep(Duration::from_secs(3));
    }
    ops.say("  Ragon answered through the binding");
    let device = plan.instance.device_name();
    match ops.run(&words(&["ragon", "web", "revoke", &device]), None) {
        Ok(_) => ops.say(&format!("  revoked the old device {device} in ragon web")),
        Err(err) => ops.say(&format!("  the device {device} is not in ragon web's list any more ({})", err.trim())),
    }
    if let Err(err) = step(plan, ops, "delete the device cookie", plan.as_bridge(&["forget-cookie", "--state", &plan.state()]), None) {
        ops.say(&format!("❌ {err}"));
        return 1;
    }
    ops.say(&format!("✅ The bridge `{}` answers as {} with its own key; its old device is gone.", plan.instance.name(), plan.username));
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Scripted node: answers by the command's first words, records every command and stdin.
    struct Fake {
        credential: String,
        fail: Vec<&'static str>,
        statuses: Vec<Value>,
        ran: Vec<(String, Option<String>)>,
        said: Vec<String>,
        now: u64,
    }

    impl Fake {
        fn new(credential: Value) -> Fake {
            Fake { credential: credential.to_string(), fail: Vec::new(), statuses: Vec::new(), ran: Vec::new(), said: Vec::new(), now: 1_000 }
        }
        fn commands(&self) -> Vec<String> {
            self.ran.iter().map(|(c, _)| c.clone()).collect()
        }
        fn ran(&self, part: &str) -> bool {
            self.ran.iter().any(|(c, _)| c.contains(part))
        }
    }

    impl Ops for Fake {
        fn run(&mut self, command: &[String], stdin: Option<&str>) -> Result<String, String> {
            let line = command.join(" ");
            self.ran.push((line.clone(), stdin.map(str::to_string)));
            if let Some(part) = self.fail.iter().find(|part| line.contains(*part)) {
                return Err(format!("{part}: refused"));
            }
            if line.contains(" credential --state ") {
                return Ok(self.credential.clone());
            }
            if line.starts_with("ragon-admin node user bind ") {
                return Ok("{\"username\":\"erin\",\"key\":\"sk-ragon-secret\",\"identity\":\"+15550002\",\"id\":\"b1\"}\n".to_string());
            }
            if line.contains(" account-bind --state ") || line.contains(" set-port --state ") {
                let mut credential: Value = serde_json::from_str(&self.credential).unwrap();
                credential["binding"] = json!({ "username": "erin" });
                credential["bindingGeneration"] = json!("fixture-generation");
                if let Some(port) = line.split_once(" --port ").and_then(|(_, port)| port.parse::<u16>().ok()) {
                    credential["port"] = json!(port);
                }
                self.credential = credential.to_string();
            }
            Ok(String::new())
        }
        fn status(&mut self) -> Option<Value> {
            if self.statuses.len() > 1 { Some(self.statuses.remove(0)) } else { self.statuses.first().cloned() }
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn sleep(&mut self, duration: Duration) {
            self.now += u64::try_from(duration.as_millis()).unwrap();
        }
        fn say(&mut self, line: &str) {
            self.said.push(line.to_string());
        }
    }

    fn plan(port: Option<u16>) -> Plan {
        Plan {
            instance: Instance::parse("work").unwrap(),
            username: "erin".to_string(),
            port,
            wait: Duration::from_secs(60),
            dry_run: false,
            stamp: "20261202T010000Z".to_string(),
            devices: "/home/user/.ragon/web/devices.json".to_string(),
            user_backups: "/home/user/.local/share/dreamference/backups".to_string(),
            bridge: "/usr/local/lib/ragon/ragon-signal".to_string(),
        }
    }

    fn on_cookie() -> Value {
        json!({ "binding": null, "cookie": true, "account": "+15550002", "port": 8787 })
    }

    fn connected(at: u64, answered: Option<u64>) -> Value {
        json!({ "credential": "binding", "webConnected": true, "updatedMs": at, "bindingAnsweredMs": answered, "bindingGeneration": "fixture-generation" })
    }

    #[test]
    fn a_cookie_bridge_is_backed_up_bound_probed_and_its_device_revoked_only_after_an_answer() {
        let mut fake = Fake::new(on_cookie());
        fake.statuses = vec![connected(0, None), connected(5_000, None), connected(9_000, Some(9_000))];
        assert_eq!(migrate(&plan(Some(8790)), &mut fake), 0, "{:#?}", fake.said);
        let commands = fake.commands();
        let at = |part: &str| commands.iter().position(|c| c.contains(part)).unwrap_or_else(|| panic!("no {part} in {commands:#?}"));
        assert!(at("systemctl stop ragon-signal@work.service") < at("cp -a /var/lib/ragon-signal-work /var/backups/ragon-signal/work-20261202T010000Z"));
        assert!(at("cp -a /var/lib") < at("diff -r") && at("diff -r") < at("ragon-admin node user bind erin signal +15550002"));
        assert!(at("cp -a /home/user/.ragon/web/devices.json") < at("ragon-admin"));
        assert!(at("account-bind --state /var/lib/ragon-signal-work") < at("set-port --state /var/lib/ragon-signal-work --port 8790"));
        assert!(at("set-port") < at("systemctl start") && at("systemctl start") < at(" probe --state "));
        assert!(at(" probe --state ") < at("ragon web revoke signal-work") && at("ragon web revoke") < at("forget-cookie"));
        let bind = fake.ran.iter().find(|(c, _)| c.contains("account-bind")).unwrap();
        assert!(bind.0.starts_with("sudo -u ragon-signal-work /usr/local/lib/ragon/ragon-signal account-bind"));
        assert!(bind.1.as_deref().unwrap().contains("sk-ragon-secret"), "the key goes on stdin");
        assert!(!commands.iter().any(|c| c.contains("sk-ragon-secret")), "never on a command line");
        assert!(!fake.said.iter().any(|l| l.contains("sk-ragon-secret")), "never printed");
    }

    #[test]
    fn a_bridge_already_moved_is_left_alone_and_a_dry_run_only_reads() {
        let mut fake = Fake::new(json!({ "binding": { "username": "erin", "identity": "+15550002" }, "cookie": false, "account": "+15550002", "port": 8790 }));
        assert_eq!(migrate(&plan(Some(8790)), &mut fake), 0);
        assert_eq!(fake.commands().len(), 1, "{:?}", fake.commands());
        let mut fake = Fake::new(on_cookie());
        let dry = Plan { dry_run: true, ..plan(None) };
        assert_eq!(migrate(&dry, &mut fake), 0);
        assert_eq!(fake.commands().len(), 1, "a dry run runs nothing but the read: {:?}", fake.commands());
        assert!(fake.said.iter().any(|l| l.contains("ragon-admin node user bind erin signal +15550002")), "{:#?}", fake.said);
        assert!(fake.said.iter().any(|l| l.contains("ragon web revoke signal-work")));
    }

    #[test]
    fn a_failed_probe_rolls_back_to_the_cookie_and_revokes_nothing() {
        let mut fake = Fake::new(on_cookie());
        fake.fail = vec![" probe --state "];
        assert_eq!(migrate(&plan(Some(8790)), &mut fake), 1);
        let commands = fake.commands();
        let probe = commands.iter().position(|c| c.contains(" probe ")).unwrap();
        let after = &commands[probe + 1..];
        assert!(after[0].contains("systemctl stop"), "{after:#?}");
        assert!(after.iter().any(|c| c == "sudo cp -a /var/backups/ragon-signal/work-20261202T010000Z/bridge.json /var/lib/ragon-signal-work/bridge.json"));
        assert!(after.iter().any(|c| c.contains("account-unbind --state /var/lib/ragon-signal-work")));
        assert!(after.iter().any(|c| c == "ragon-admin node user unbind erin signal +15550002"));
        assert!(after.last().unwrap().contains("systemctl start"));
        assert!(!fake.ran("revoke") && !fake.ran("forget-cookie"));
    }

    #[test]
    fn a_bridge_that_falls_back_to_its_cookie_is_rolled_back() {
        let mut fake = Fake::new(on_cookie());
        fake.statuses = vec![json!({ "credential": "device", "webConnected": true, "updatedMs": 2_000 })];
        assert_eq!(migrate(&plan(None), &mut fake), 1);
        assert!(fake.ran("ragon-admin node user unbind") && !fake.ran("revoke"));
    }

    #[test]
    fn without_an_answer_the_cookie_stays_and_a_second_run_finishes() {
        let mut fake = Fake::new(on_cookie());
        fake.statuses = vec![connected(1_000, None)];
        assert_eq!(migrate(&plan(None), &mut fake), WAITING);
        assert!(fake.said.iter().any(|line| line.starts_with("Send an ordinary question")), "{:#?}", fake.said);
        assert!(fake.said.iter().any(|line| line.contains("Send an ordinary question in Note to Self")), "{:#?}", fake.said);
        assert!(fake.ran("account-bind") && !fake.ran("revoke") && !fake.ran("forget-cookie"));
        let mut again = Fake::new(json!({ "binding": { "username": "erin", "identity": "+15550002" }, "bindingGeneration": "fixture-generation", "cookie": true, "account": "+15550002", "port": 8787 }));
        again.now = 50_000;
        again.statuses = vec![connected(50_000, Some(40_000)), connected(52_000, Some(51_000))];
        assert_eq!(migrate(&plan(None), &mut again), 0, "{:#?}", again.said);
        assert!(!again.ran("ragon-admin") && !again.ran("systemctl"), "nothing is bound again: {:?}", again.commands());
        assert!(again.ran("ragon web revoke signal-work") && again.ran("forget-cookie"));
    }

    /// A node whose root's `sudo cp`, `test`, `diff` and `install` really run, on the folders under
    /// `root`; everything else is [`Fake`]'s.
    #[cfg(unix)]
    struct OnDisk {
        fake: Fake,
        root: std::path::PathBuf,
        /// The bound bridge's first start hands `conversation.json` over to the account's home.
        hands_over: bool,
    }

    #[cfg(unix)]
    impl OnDisk {
        const BEFORE: &str = r#"{"current":"thread-1","recent":[{"id":"thread-1","title":"Trip"}],"lastActivityMs":900}"#;

        fn new(name: &str, hands_over: bool) -> OnDisk {
            let root = std::env::temp_dir().join(format!("ragon-signal-migrate-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let mut fake = Fake::new(on_cookie());
            fake.fail = vec![" probe --state "];
            let node = OnDisk { fake, root, hands_over };
            std::fs::create_dir_all(node.state()).unwrap();
            std::fs::create_dir_all(node.root.join("var/backups")).unwrap();
            std::fs::write(node.state().join("bridge.json"), "{}").unwrap();
            std::fs::write(node.conversation(), OnDisk::BEFORE).unwrap();
            node
        }
        fn state(&self) -> std::path::PathBuf {
            self.root.join("var/lib/ragon-signal-work")
        }
        fn conversation(&self) -> std::path::PathBuf {
            self.state().join(crate::state::CONVERSATION_FILE)
        }
    }

    #[cfg(unix)]
    impl Drop for OnDisk {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    impl Ops for OnDisk {
        fn run(&mut self, command: &[String], stdin: Option<&str>) -> Result<String, String> {
            let output = self.fake.run(command, stdin)?;
            let parts: Vec<&str> = command.iter().map(String::as_str).collect();
            match parts.as_slice() {
                ["sudo", program @ ("cp" | "test" | "diff" | "install"), rest @ ..] => {
                    let here = |arg: &&str| if arg.starts_with("/var/") { format!("{}{arg}", self.root.display()) } else { (*arg).to_string() };
                    let done = std::process::Command::new(program).args(rest.iter().map(here)).output().unwrap();
                    if !done.status.success() {
                        return Err(String::from_utf8_lossy(&done.stderr).into_owned());
                    }
                }
                ["sudo", "systemctl", "start", _] if self.fake.credential.contains("fixture-generation") && !self.fake.ran(" probe ") => {
                    if self.hands_over {
                        std::fs::remove_file(self.conversation()).unwrap();
                    } else {
                        // The key was refused: the bridge goes on in its folder, on the cookie.
                        std::fs::write(self.conversation(), r#"{"current":"thread-2"}"#).unwrap();
                    }
                }
                _ => {}
            }
            Ok(output)
        }
        fn status(&mut self) -> Option<Value> {
            self.fake.status()
        }
        fn now_ms(&self) -> u64 {
            self.fake.now_ms()
        }
        fn sleep(&mut self, duration: Duration) {
            self.fake.sleep(duration);
        }
        fn say(&mut self, line: &str) {
            self.fake.say(line);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_rolled_back_bridge_has_the_conversation_it_handed_over() {
        let mut node = OnDisk::new("handed-over", true);
        assert_eq!(migrate(&plan(None), &mut node), 1);
        assert!(node.fake.commands().last().unwrap().contains("systemctl start"), "{:#?}", node.fake.commands());
        let conversation = std::fs::read_to_string(node.conversation()).ok();
        assert_eq!(conversation.as_deref(), Some(OnDisk::BEFORE), "the bridge starts without its conversation: {:#?}", node.fake.said);
    }

    #[cfg(unix)]
    #[test]
    fn a_rolled_back_bridge_keeps_a_conversation_that_went_on_in_its_folder() {
        let mut node = OnDisk::new("went-on", false);
        assert_eq!(migrate(&plan(None), &mut node), 1);
        assert_eq!(std::fs::read_to_string(node.conversation()).unwrap(), r#"{"current":"thread-2"}"#, "{:#?}", node.fake.said);
    }
}
