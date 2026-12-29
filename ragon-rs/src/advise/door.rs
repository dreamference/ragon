//! The cluster's advisor, asked through the primary (specs/DREAMFERENCE_FRONTDOOR.md R34, tracker
//! #1122). A client signs in at the primary and knows no advisor machine: neither its address nor a
//! credential of it. A setup recorded on this box goes first, so half 0's own box and a pair without a
//! cluster ask on loopback as before.
//!
//! The launcher looks once, at the start of a session, and hands the session's hooks the gate and the
//! primary's id. The CA is that id's pin, from this machine's own store: no variable names it (AD1 F3).

use std::path::{Path, PathBuf};
use std::time::Duration;

use ragon_advise::resolve::{Peer, Resolved, Source};
use ragon_advise::{Env, Level, client, setup};

/// The gate has just answered the launcher, so this ends early only when it stops answering.
const LOOK: Duration = Duration::from_secs(2);

/// The primary of a cluster that has an advisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Door {
    gate: String,
    /// The primary's id; empty for this machine's own plain gate.
    node: String,
}

impl Door {
    /// The one that this process's session was handed.
    pub(super) fn handed() -> Option<Door> {
        let var = |name: &str| std::env::var(name).ok().filter(|text| !text.trim().is_empty());
        Some(Door { gate: var(setup::DOOR)?, node: var(setup::DOOR_NODE).unwrap_or_default() })
    }

    /// Asks `gate`, whom this process already trusts, whether its cluster has an advisor.
    async fn at(gate: &str) -> Option<Door> {
        let gate = gate.trim().trim_end_matches('/');
        let asked = crate::proxy::direct_client(LOOK).ok()?.get(format!("{gate}{}", ragon_node_locator::INFO_PATH));
        let info: serde_json::Value = asked.send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
        let node = crate::proxy::trust_at(gate).and_then(|trust| trust.node).unwrap_or_default();
        (info["advisor"] == true).then(|| Door { gate: gate.to_string(), node })
    }

    /// Fills in what a consult needs. It changes nothing for a gate that a consult may not call: one
    /// without a pinned CA, a plain one on another machine, or one outside the local network at
    /// air-gap `on`.
    pub(super) fn bind(&self, env: &mut Env, codex_home: Option<&Path>, bearer: Option<String>) {
        // A consult takes plain http only at an address, never at a name that something could resolve.
        let url = self.gate.replacen("http://localhost", "http://127.0.0.1", 1);
        let Some(gate) = client::parse_url(&url, None) else { return };
        let ca_file = if gate.https { codex_home.and_then(|home| self.authority(home)) } else { None };
        let callable = if gate.https { ca_file.is_some() } else { client::is_loopback(&gate.host) };
        if !callable || (env.airgap && !ragon_advise::is_local_gate(&gate.host, gate.port)) {
            return;
        }
        env.url = Some(url);
        env.node = Some(self.node.clone()).filter(|id| !id.is_empty());
        env.token = bearer;
        env.ca_file = ca_file;
        (env.set_up, env.paired, env.door) = (true, true, true);
    }

    /// Re-prove the handed address in this process before an advisor is asked anything there. Only where
    /// no primary is confirmed and no key is set may it be a server without accounts, which proves nothing.
    pub(super) fn bind_handed(&self, env: &mut Env, home: &Path) {
        let (gate, directory) = (self.gate.clone(), home.to_owned());
        let peer = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
            rt.block_on(crate::auth::prove::prove(&directory, &gate)).ok()
        }).join().ok().flatten();
        let Some(peer) = peer else {
            let nobody = matches!(crate::auth::store::primary(home), Ok(None)) && matches!(crate::auth::prove::environment_key(), Ok(None));
            if nobody { self.bind(env, Some(home), None); }
            return;
        };
        if peer.info().primary_id != self.node { return }
        let Some(url) = client::parse_url(peer.gate(), None) else { return };
        if env.airgap && !ragon_advise::is_local_gate(&url.host, url.port) { return }
        let Ok(path) = peer.ca_file(home) else { return };
        env.url = Some(peer.gate().to_owned());
        env.node = Some(self.node.clone());
        env.ca_file = Some(path);
        env.token = peer.bearer(home);
        (env.set_up, env.paired, env.door) = (true, true, true);
    }

    /// The pinned authority of the primary, or this machine's own when it is the primary.
    fn authority(&self, codex_home: &Path) -> Option<PathBuf> {
        if self.node.trim().is_empty() {
            return None;
        }
        let pin = crate::auth::pin::path_at(codex_home, &self.node, &self.gate);
        if pin.is_file() {
            return Some(pin);
        }
        let own = std::fs::read_to_string(ragon_node_locator::node_id_file()?).ok()?;
        let file = ragon_node_locator::home_dir()?.join(".local/share/dreamference/tls/ca.pem");
        (own.trim() == self.node && file.is_file()).then_some(file)
    }
}

/// How the cluster's advisor is named to the user, who knows no machine of it.
pub(super) fn advisor(env: &Env) -> Resolved {
    let peer = Peer { name: "the cluster".into(), url: env.url.clone().unwrap_or_default(), advisor: true };
    Resolved { peer, source: Source::Cluster }
}

/// What a consult here starts from; `None` when this box has an advisor of its own.
fn wanted() -> Option<Env> {
    let recorded = super::recorded_setup(super::settings_now);
    let handed: std::collections::BTreeMap<_, _> = setup::exports(&recorded).into_iter().collect();
    let mut env = Env::from_vars(Some(recorded.clone()), &|name| handed.get(name).cloned());
    super::apply_config(&mut env, &super::settings_now(), |name| std::env::var(name).ok());
    super::recorded_advisor(&env, &recorded).is_none().then_some(env)
}

/// Finds out at the start of a session whether the cluster behind `gate` has an advisor, unless this
/// box has its own or the level is `off`. Without one nothing is set and nothing is said (ADV-N2).
pub async fn meet(gate: &str) {
    if let Some(env) = wanted().filter(|env| env.level != Level::Off) {
        hand_over(gate, env).await;
    }
}

/// Sets the variables of [`Door::handed`] when the cluster behind `gate` has an advisor that may be asked.
async fn hand_over(gate: &str, mut env: Env) {
    let Some(door) = Door::at(gate).await else { return };
    env.airgap = super::air_gap_on();
    door.bind(&mut env, ragon_airgapped::codex_home().as_deref(), None);
    if env.door {
        // SAFETY: as `export_setup_env_for`: before the session's own threads and child processes.
        unsafe {
            std::env::set_var(setup::DOOR, &door.gate);
            std::env::set_var(setup::DOOR_NODE, &door.node);
        }
    }
}

/// [`meet`] for a question asked by hand and for `--status`, which no session handed anything: at the
/// primary this machine knows, whatever the environment names, and also at the level `off`. It never browses the network, and asks
/// nobody when this box has an advisor of its own.
pub async fn meet_known(args: &[String]) {
    let by_hand = args.first().is_some_and(|first| first == "--status" || !first.starts_with("--"));
    if !by_hand {
        return;
    }
    // SAFETY: as in `meet`.
    unsafe {
        std::env::remove_var(setup::DOOR);
        std::env::remove_var(setup::DOOR_NODE);
    }
    let Some(env) = wanted() else { return };
    let (Some(home), Ok(gate)) = (ragon_airgapped::codex_home(), crate::node::known_host().await) else { return };
    if crate::auth::trust_pinned_ca(&gate, &home).await.is_ok() {
        hand_over(&gate, env).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0f8b5a52-3f0e-4d0c-9a51-6f7c1f2d3e4a";

    fn door(gate: &str) -> Door {
        Door { gate: gate.into(), node: ID.into() }
    }

    fn bound(door: &Door, home: &Path, airgap: bool) -> Env {
        let mut env = Env::new(home);
        env.set_up = false;
        env.airgap = airgap;
        door.bind(&mut env, Some(home), Some("account".into()));
        env
    }

    #[test]
    fn a_gate_is_called_with_the_primarys_own_pin_and_the_account() {
        let home = tempfile::tempdir().unwrap();
        let door = door("https://192.168.1.5:9443");
        let none = bound(&door, home.path(), false);
        assert_eq!((none.set_up, none.door, none.url), (false, false, None), "nobody vouches for it");

        let pin = crate::auth::pin::path(home.path(), ID);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, "pem").unwrap();
        let env = bound(&door, home.path(), false);
        assert!(env.set_up && env.door && env.paired);
        assert_eq!((env.url.as_deref(), env.ca_file), (Some("https://192.168.1.5:9443"), Some(pin)));
        assert_eq!((env.node.as_deref(), env.token.as_deref()), (Some(ID), Some("account")));

        let far = Door { gate: "https://8.8.8.8:9443".into(), ..door };
        assert!(bound(&far, home.path(), false).door && !bound(&far, home.path(), true).door);
    }

    #[test]
    fn a_handed_door_is_asked_only_as_the_confirmed_primary() {
        use crate::auth::test_sign_in::{account_entry, sign_in};
        let info = serde_json::json!({"node_id": ID, "primary_id": ID, "accounts": true, "follows": null});
        let gate = crate::test_tls_gate::TlsGate::with_info("http://127.0.0.1:9", Some(info.to_string()));
        let handed = |home: &Path| {
            let mut env = Env::new(home);
            env.set_up = false;
            door(&gate.gate).bind_handed(&mut env, home);
            (env.door, env.url, env.token)
        };
        let here = (true, Some(gate.gate.clone()));

        let home = tempfile::tempdir().unwrap();
        sign_in(home.path(), ID, &gate.ca_pem, Some(&account_entry(ID, "account", "refresh")));
        assert_eq!(handed(home.path()), (here.0, here.1.clone(), Some("account".into())));

        let signed_out = tempfile::tempdir().unwrap();
        sign_in(signed_out.path(), ID, &gate.ca_pem, None);
        assert_eq!(handed(signed_out.path()), (here.0, here.1.clone(), None));

        // Another primary is confirmed here; what is still held of this one opens nothing.
        let elsewhere = tempfile::tempdir().unwrap();
        let other = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap().cert.pem();
        sign_in(elsewhere.path(), "other-primary", &other, Some(&account_entry("other-primary", "theirs", "refresh")));
        let pin = crate::auth::pin::path(elsewhere.path(), ID);
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        std::fs::write(&pin, &gate.ca_pem).unwrap();
        assert_eq!(handed(elsewhere.path()), (false, None, None));
    }

    #[test]
    fn plain_http_is_for_this_machine() {
        let home = tempfile::tempdir().unwrap();
        let env = bound(&door("http://localhost:8000"), home.path(), true);
        assert_eq!((env.door, env.url.as_deref()), (true, Some("http://127.0.0.1:8000")));
        assert!(!bound(&door("http://192.168.1.5:8000"), home.path(), false).door);
    }

    #[test]
    fn a_consult_and_the_status_take_what_was_bound_and_never_browse() {
        let home = tempfile::tempdir().unwrap();
        let mut env = bound(&door("http://127.0.0.1:8000"), home.path(), false);
        let nothing = setup::Setup::default();
        super::super::bind_record(&mut env, &nothing, None, || unreachable!("no browse"));
        assert_eq!(env.url.as_deref(), Some("http://127.0.0.1:8000"));
        let status = super::super::status(&env, &nothing, None, || unreachable!("no browse"));
        assert!(status.starts_with("advisor node: the cluster (asked through the cluster's primary)"), "{status}");
        let found = super::super::session_advisor(&env, &nothing).unwrap();
        assert_eq!(found.source, Source::Cluster);
        env.level = Level::Off;
        assert!(super::super::session_advisor(&env, &nothing).is_none());
    }
}
