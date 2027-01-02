//! A bearer can be used at a gate only after the gate proves the authority bound to it.

use super::strings::{self, Key};
use super::{Info, pin, store};
use anyhow::{Context, bail};
use reqwest::{Client, Method, RequestBuilder};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::sync::{Arc, Mutex, RwLock};

/// An identity reached by TLS. Only public documents were fetched to construct it.
#[derive(Clone)]
pub struct Candidate {
    gate: String,
    client: Client,
    info: Info,
    authority: String,
    machine: String,
    attested_machine: Option<String>,
    /// Reached at its VPN name, under the CA that was proven there.
    overlay: bool,
    renewed: Option<(store::Primary, store::Primary)>,
}

impl Candidate {
    /// Read the public identity, then read it again over TLS under the presented CA alone.
    pub async fn discover(home: &Path, gate: &str) -> anyhow::Result<Self> {
        let overlay = crate::proxy::overlay_binding().filter(|bound| bound.covers(gate));
        let candidate = Self::discover_with_overlay(home, gate, overlay.clone()).await?;
        if let Some(mut bound) = overlay
            && !pin::same(&String::from_utf8_lossy(&bound.ca_pem), &candidate.machine)
            && crate::proxy::overlay_binding().as_ref() == Some(&bound)
            && pin::read_file(&bound.ca_path).ok().flatten().is_some_and(|pem| pin::same(&String::from_utf8_lossy(&pem), &candidate.machine))
        {
            bound.ca_pem = candidate.machine.as_bytes().to_vec();
            crate::proxy::bind_overlay(Some(bound));
        }
        Ok(candidate)
    }

    async fn discover_with_overlay(home: &Path, gate: &str, overlay: Option<crate::proxy::OverlayBinding>) -> anyhow::Result<Self> {
        let initial = reqwest::Url::parse(gate)?;
        anyhow::ensure!(initial.scheme() == "https", "This primary requires HTTPS.");
        anyhow::ensure!(initial.username().is_empty() && initial.password().is_none() && initial.path() == "/" && initial.query().is_none() && initial.fragment().is_none(), "Expected a gate origin.");
        let gate = gate.trim_end_matches('/');
        let route = crate::destination::require_direct(gate, home)?;
        let base = || route.apply(Client::builder()).no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(super::start_timeout(gate));
        let overlay = overlay.filter(|bound| bound.covers(gate));
        if crate::proxy::is_overlay_host(gate) && overlay.is_none() {
            bail!("{}", super::NO_PIN_OVERLAY);
        }
        let public = match &overlay {
            Some(bound) => bound.apply(base()),
            None => base().danger_accept_invalid_certs(true),
        }.build()?;
        let info = super::fetch_info(&public, gate).await.ok_or(Away)?;
        let machine = super::fetch(&public, &format!("{gate}/ragon/v1/ca.pem")).await
            .filter(|pem| pin::is_certificate(pem)).context("The primary did not present its authority.")?;
        pin::check_authority_dates(&machine)?;
        let builder = match &overlay {
            Some(bound) => {
                anyhow::ensure!(pin::same_authority(&String::from_utf8_lossy(&bound.ca_pem), &machine),
                    "The primary's identity changed. If it was set up anew, confirm it with ragon login --replace on the home network, or import a new join file.");
                let current = crate::proxy::OverlayBinding { ca_pem: machine.as_bytes().to_vec(), ..bound.clone() };
                current.apply(base())
            }
            None => crate::proxy::trusting(base(), &pin::trust(machine.as_bytes(), &info.node_id, gate)),
        };
        let client = builder.build()?;
        let verified = super::fetch_info(&client, gate).await
            .with_context(|| format!("The primary could not prove its authority.{}", pin::by_name_hint(&super::node_label(gate))))?;
        anyhow::ensure!(verified.node_id == info.node_id && verified.primary_id == info.primary_id
            && overlay.as_ref().is_none_or(|bound| bound.node_id == verified.node_id), "The primary's identity changed.");
        anyhow::ensure!(verified.node_id == verified.primary_id && verified.follows.is_none(), "This node follows another primary.");
        let previous = store::primary(home)?;
        let id = previous.as_ref().filter(|p| p.primary_id == verified.primary_id)
            .map_or(verified.node_id.as_str(), |p| p.primary_id.as_str());
        let mut authority = machine.clone();
        let mut attested_machine = None;
        if overlay.is_none() && pin::shows_door(gate) {
            let door = super::Door { gate: gate.into(), info: verified.clone(), presented: authority.clone() };
            // A cluster-bound record needs only the primary's cluster certificate at the door.
            // Remember a machine authority only after both sides confirm the association.
            attested_machine = door.attested_machine(id).await.ok();
        } else if overlay.is_none() && !pin::is_door(gate)
            && let Some(mut door) = super::door_shown(gate, home, &verified.node_name).await
            // Behind a relay the door at this address is another machine's, and says nothing about this one.
            && door.info.node_id == verified.node_id
            && let Some(at) = ragon_node_locator::door_of(gate)
        {
            // The door is asked on the route just taken: a name of the node may not resolve from here.
            door.gate = at;
            let attested = door.attested_machine(id).await?;
            // The gate shows the machine's own certificate, or its cluster's as the door does.
            anyhow::ensure!(pin::same(&attested, &machine) || pin::same(&door.presented, &machine), "The cluster did not confirm the gate's authority.");
            attested_machine = Some(attested);
            authority = door.presented;
        }
        let mut candidate = Self {
            gate: gate.into(), client, info: verified, authority, machine, attested_machine, overlay: overlay.is_some(), renewed: None,
        };
        if let Some(previous) = previous.filter(|p| p.primary_id == candidate.info.node_id) {
            candidate.renew_binding(home, previous).await?;
        }
        if let Some(bound) = overlay
            && !pin::same(&String::from_utf8_lossy(&bound.ca_pem), &candidate.machine)
            && candidate.renewed.is_none()
        {
            candidate.confirm_machine().await?;
            pin::refresh_known(home, &candidate.info.node_id, &bound.ca_path, &candidate.machine)?;
        }
        Ok(candidate)
    }

    async fn renew_binding(&mut self, home: &Path, previous: store::Primary) -> anyhow::Result<()> {
        let machine = self.attested_machine.as_deref().or_else(|| (self.overlay || !pin::shows_door(&self.gate)).then_some(self.machine.as_str()));
        let advances = |digest: &str, presented: &str| -> anyhow::Result<bool> {
            Ok(pin::bound_authority(home, &previous.primary_id, digest)?
                .is_some_and(|held| !pin::same(&held, presented) && pin::same_authority(&held, presented)))
        };
        let presented = pin::fingerprint(&self.authority);
        let authority_advanced = !presented.eq_ignore_ascii_case(&previous.authority_sha256)
            && advances(&previous.authority_sha256, &self.authority)?;
        let machine_advanced = match (&previous.machine_sha256, machine) {
            (Some(digest), Some(presented)) => advances(digest, presented)?,
            _ => false,
        };
        // The VPN proves the machine. A cluster digest stays bound to its own authority.
        let authority = if self.overlay && !authority_advanced {
            previous.authority_sha256.clone()
        } else {
            presented
        };
        if !authority_advanced && !machine_advanced {
            if !self.overlay && authority.eq_ignore_ascii_case(&previous.authority_sha256) && self.matches(&previous) {
                for pem in [Some(self.authority.as_str()), machine].into_iter().flatten() {
                    pin::renew_held(home, &previous.primary_id, pem)?;
                }
            }
            return Ok(());
        }
        if (!authority_advanced && !authority.eq_ignore_ascii_case(&previous.authority_sha256))
            || matches!((&previous.machine_sha256, machine), (Some(digest), Some(pem))
                if !machine_advanced && !pin::fingerprint(pem).eq_ignore_ascii_case(digest))
        {
            return Ok(());
        }

        // The text used to establish this connection must still be the text the gate shows.
        self.confirm_machine().await?;
        for pem in [Some(self.authority.as_str()), machine].into_iter().flatten() {
            Proven::cache_certificate(home, pem)?;
            pin::renew_held(home, &previous.primary_id, pem)?;
        }
        let machine = machine.map(pin::fingerprint).or_else(|| previous.machine_sha256.clone())
            .unwrap_or_else(|| pin::fingerprint(&self.machine));
        let updated = match store::update_authority(home, &previous, authority.clone(), machine.clone()) {
            Ok(updated) => updated,
            Err(error) => {
                let current = store::primary(home)?;
                current.filter(|binding| binding.generation == previous.generation
                    && binding.primary_id == previous.primary_id
                    && binding.authority_sha256 == authority
                    && binding.machine_sha256.as_ref() == Some(&machine))
                    .ok_or(error)?
            }
        };
        self.renewed = Some((previous, updated));
        Ok(())
    }

    async fn confirm_machine(&self) -> anyhow::Result<()> {
        let shown = super::fetch(&self.client, &format!("{}/ragon/v1/ca.pem", self.gate)).await;
        anyhow::ensure!(shown.is_some_and(|pem| pin::same(&pem, &self.machine)), "The primary changed its authority during the connection. Try again.");
        Ok(())
    }

    pub(super) fn public_client(&self) -> Client { self.client.clone() }

    pub fn binding(&self) -> store::Primary {
        store::Primary {
            primary_id: self.info.primary_id.clone(), primary_name: self.info.primary_name.clone(),
            authority_sha256: pin::fingerprint(&self.authority), machine_sha256: self.attested_machine.as_deref().map(pin::fingerprint), kind: None, key_mark: None, generation: None,
        }
    }

    pub fn fingerprint(&self) -> String {
        short_fingerprint(&pin::fingerprint(&self.authority))
    }

    pub fn info(&self) -> &Info { &self.info }

    pub fn matches(&self, binding: &store::Primary) -> bool {
        if self.info.node_id != binding.primary_id { return false; }
        if self.renewed.as_ref().is_some_and(|(former, _)| former == binding) {
            return true;
        }
        if let (Some(digest), Some(pem)) = (&binding.machine_sha256, &self.attested_machine)
            && !pin::fingerprint(pem).eq_ignore_ascii_case(digest)
        {
            return false;
        }
        let machine = pin::fingerprint(&self.machine);
        if self.overlay {
            // A record made before the primary had a cluster names the machine's authority itself.
            return binding.machine_sha256.as_ref() == Some(&machine) || binding.authority_sha256.eq_ignore_ascii_case(&machine);
        }
        if crate::host_is_local(&self.gate) && self.attested_machine.is_none() &&
            (binding.machine_sha256.as_ref() == Some(&machine) || (self.own_authority() && self.local_cluster_is(&binding.authority_sha256))) {
            return true;
        }
        binding.authority_sha256.eq_ignore_ascii_case(&pin::fingerprint(&self.authority))
            || self.attested_machine.as_ref().is_some_and(|cert| binding.authority_sha256.eq_ignore_ascii_case(&pin::fingerprint(cert)))

    }

    fn local_cluster_is(&self, authority: &str) -> bool {
        let Some(home) = ragon_node_locator::home_dir() else { return false };
        let Ok(bundle) = std::fs::read_to_string(home.join(".local/share/dreamference/cluster-tls/trust.pem")) else { return false };
        let Some((first, _)) = bundle.split_once("-----END CERTIFICATE-----") else { return false };
        let pem = format!("{first}-----END CERTIFICATE-----");
        pin::fingerprint(&pem).eq_ignore_ascii_case(authority)
    }

    /// The local node trusts the authority it installed itself, only for its own gate.
    fn own_authority(&self) -> bool {
        let Some(id) = ragon_node_locator::node_id_file().and_then(|p| std::fs::read_to_string(p).ok()) else { return false };
        if !crate::host_is_local(&self.gate) || self.info.node_id != id.trim() { return false; }
        let Some(home) = ragon_node_locator::home_dir() else { return false };
        let data = home.join(".local/share/dreamference");
        let matches = |file: &Path, pem: &str| std::fs::read_to_string(file).is_ok_and(|text| pin::same(&text, pem));
        matches(&data.join("tls/ca.pem"), &self.machine)
            && (pin::same(&self.authority, &self.machine) || self.local_cluster_is(&pin::fingerprint(&self.authority)))
    }

    /// Confirm a first contact using the displayed fingerprint or the local node's installed trust.
    pub fn confirm(self, fingerprint: Option<&str>) -> anyhow::Result<Proven> {
        anyhow::ensure!(!self.overlay, "Confirm the machine authority at the cluster door before using its VPN name.");
        let fp = fingerprint.map(|s| s.trim().replace([':', '-'], ""));
        // The machine's own authority counts too once it has vouched for its cluster's, as in `matches`.
        let confirmed = fp.as_deref().is_some_and(|s| [Some(&self.authority), self.attested_machine.as_ref()].into_iter().flatten().any(|pem| {
            let full = pin::fingerprint(pem);
            s.eq_ignore_ascii_case(&full) || s.eq_ignore_ascii_case(&full[..20])
        }));
        anyhow::ensure!(confirmed || (fp.is_none() && self.own_authority()), "Confirm {} ({}) before signing in.", self.info.primary_name, self.fingerprint());
        let binding = self.binding();
        let binding = self.renewed.as_ref().filter(|(former, _)| former == &binding)
            .map_or(binding, |(_, updated)| updated.clone());
        Ok(Proven { peer: self, binding: Arc::new(RwLock::new(binding)) })
    }

    pub(super) fn description(&self) -> serde_json::Value {
        serde_json::json!({"name":self.info.primary_name, "id":self.info.primary_id,
            "certificate": pin::fingerprint(&self.authority), "fingerprint": self.fingerprint()})
    }

    pub(super) fn door_unavailable(&self, binding: &store::Primary) -> bool {
        !self.matches(binding) && self.info.node_id == binding.primary_id
            && binding.machine_sha256.is_some() && self.attested_machine.is_none()
            && pin::same(&self.authority, &self.machine) && !pin::shows_door(&self.gate)
    }

    pub fn prove(self, binding: store::Primary) -> anyhow::Result<Proven> {
        if self.door_unavailable(&binding)
        {
            bail!("Cannot check the primary while its cluster door is unreachable.");
        }
        if !self.matches(&binding) {
            // A record of the cluster that never learned the machine's authority cannot tell the two apart.
            let unseen = self.info.node_id == binding.primary_id && binding.machine_sha256.is_none()
                && self.attested_machine.is_none() && !pin::is_door(&self.gate);
            anyhow::ensure!(!unseen, "Cannot check the primary while its cluster door is unreachable; the machine there shows {}. If the primary was set up anew, confirm it with ragon login --replace.", self.fingerprint());
            bail!("The cluster's identity changed: {}. If the primary was set up anew, confirm it with ragon login --replace.", self.fingerprint());
        }
        let binding = self.renewed.as_ref().filter(|(former, _)| former == &binding)
            .map_or(binding, |(_, updated)| updated.clone());
        Ok(Proven { peer: self, binding: Arc::new(RwLock::new(binding)) })
    }
}

/// Display the first 80 bits of a SHA-256 certificate fingerprint.
pub fn short_fingerprint(full: &str) -> String {
    full.as_bytes().chunks_exact(4).take(5).map(|part| String::from_utf8_lossy(part).to_ascii_uppercase()).collect::<Vec<_>>().join("-")
}

/// A credential transport with one immutable origin, identity and TLS trust root.
#[derive(Clone)]
pub struct Proven {
    peer: Candidate,
    binding: Arc<RwLock<store::Primary>>,
}

static SESSION: Mutex<Option<(PathBuf, Proven)>> = Mutex::new(None);

pub(super) fn set_session(home: &Path, peer: Option<Proven>) {
    store::confirm_session(home, peer.clone().map(|peer| {
        let (home, asked) = (home.to_owned(), peer.clone());
        let check = move |key: &str| asked.accepts_key_now(key);
        let save = move |stored: Option<&store::Primary>, entry: &serde_json::Value| peer.first_sign_in(&home, stored, entry);
        (Arc::new(check) as store::KeyCheck, Arc::new(save) as store::FirstSignIn)
    }));
    *SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = peer.map(|peer| (home.to_owned(), peer));
}

pub(crate) fn session(home: &Path, gate: &str) -> Option<Proven> {
    let held = SESSION.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (path, peer) = held.as_ref()?;
    (path == home && peer.gate() == gate.trim_end_matches('/')).then(|| peer.clone())
}

impl Proven {
    pub fn binding(&self) -> store::Primary {
        self.binding.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
    pub(crate) fn configure_tls(&self) -> anyhow::Result<()> {
        let url = reqwest::Url::parse(self.gate())?;
        let host = url.host_str().context("Missing primary host.")?;
        let trust = pin::trust(self.pem(), &self.info().node_id, self.gate());
        let tls = trust.config_at(host, crate::exec_server::callers_authorities(), true).map_err(anyhow::Error::msg)?;
        codex_http_client::ragon_set_primary(host, Some(Arc::new(tls)));
        crate::proxy::trust_session_at(self.gate(), trust);
        Ok(())
    }

    pub(super) fn remember_authority(&self, home: &Path) -> anyhow::Result<()> {
        let previous = self.binding();
        let authority = pin::fingerprint(&self.peer.authority);
        if let Some(machine) = self.peer.attested_machine.as_deref().map(pin::fingerprint)
            && (previous.authority_sha256 != authority || previous.machine_sha256.as_ref() != Some(&machine))
        {
            self.cache_authorities(home)?;
            let updated = store::update_authority(home, &previous, authority, machine)?;
            *self.binding.write().unwrap_or_else(std::sync::PoisonError::into_inner) = updated;
        }
        Ok(())
    }

    pub(super) fn bind(&self, home: &Path, expected: Option<&store::Primary>, agreed: bool) -> anyhow::Result<()> {
        self.cache_authorities(home)?;
        let saved = store::bind(home, expected, self.peer.binding(), agreed)?;
        *self.binding.write().unwrap_or_else(std::sync::PoisonError::into_inner) = saved;
        Ok(())
    }

    pub fn install(&self, home: &Path, expected: Option<&store::Primary>, entry: &serde_json::Value, agreed: bool) -> anyhow::Result<()> {
        let mut binding = self.peer.binding();
        if let Some(bound) = expected.filter(|p| self.peer.matches(p)) {
            // At a local or VPN address the gate may show only its machine certificate.
            if self.peer.attested_machine.is_none() {
                binding = bound.clone();
            }
        }
        self.cache_authorities(home)?;
        let saved = store::replace(home, expected, binding, entry, agreed)?;
        if let Some(running) = session(home, self.gate()).filter(|p| self.peer.matches(&p.binding())) {
            *running.binding.write().unwrap_or_else(std::sync::PoisonError::into_inner) = saved.clone();
            store::adopt_session(home, &saved, entry);
        }
        *self.binding.write().unwrap_or_else(std::sync::PoisonError::into_inner) = saved;
        Ok(())
    }

    /// Refuses a key that this primary does not know. Every way in asks this before it saves a key: a
    /// mistyped one must not take the place of a sign-in that works, or look like one.
    pub(super) async fn accepts_key(&self, key: &str) -> anyhow::Result<()> {
        anyhow::ensure!(super::commands::is_ragon_key(key), super::commands::NOT_A_KEY);
        let request = self.request(Method::GET, "/ragon/v1/users/me")?.bearer_auth(key);
        let status = request.send().await.map_err(|_| Away)?.status();
        anyhow::ensure!(status.is_success(), strings::fmt(Key::KeyRefused, &[&self.info().primary_name, status.as_str()]));
        Ok(())
    }

    /// [`Self::accepts_key`] for a caller that cannot wait: Codex saves a sign-in from inside its own
    /// runtime, which cannot block on another future, so this has a thread and a runtime of its own.
    fn accepts_key_now(&self, key: &str) -> std::io::Result<()> {
        let answer = std::thread::scope(|scope| {
            let asked = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
                runtime.block_on(self.accepts_key(key))
            });
            asked.join().unwrap_or_else(|_| bail!("The key could not be checked."))
        });
        answer.map_err(|error| std::io::Error::new(std::io::ErrorKind::PermissionDenied, format!("{error:#}")))
    }

    /// Save a sign-in that Codex completed while none was here. `stored` is the record now: one of another
    /// primary, account or key came after this process started, and stays.
    fn first_sign_in(&self, home: &Path, stored: Option<&store::Primary>, entry: &serde_json::Value) -> std::io::Result<()> {
        let refused = |text: String| std::io::Error::new(std::io::ErrorKind::PermissionDenied, text);
        if environment_key().map_err(|error| refused(format!("{error:#}")))?.is_some() {
            return Err(refused(strings::t(Key::EnvironmentKeySet).to_owned()));
        }
        if let Some(bound) = stored.filter(|bound| !self.peer.matches(bound)) {
            return Err(refused(strings::fmt(Key::PrimaryConfirmed, &[&bound.primary_name, &short_fingerprint(&bound.authority_sha256)])));
        }
        if let Some(key) = entry["OPENAI_API_KEY"].as_str() {
            self.accepts_key_now(key)?;
        }
        if let Some(bound) = stored.filter(|bound| bound.kind.is_some())
            && !store::read_bound(home, bound)?.is_some_and(|former| store::same_identity(&former, entry))
        {
            return Err(refused(strings::fmt(Key::OtherAccount, &[&bound.primary_name])));
        }
        self.install(home, stored, entry, false).map_err(|error| refused(format!("{error:#}")))
    }

    /// Save what this primary just granted; `false` when another account is signed in here and the user
    /// did not agree to replace it. A grant that is not saved is ended at the primary again, and so is
    /// the session of an account that it replaces.
    pub(super) async fn save(&self, home: &Path, expected: Option<&store::Primary>, entry: &serde_json::Value, agreed: bool) -> anyhow::Result<bool> {
        let former = match expected.filter(|bound| self.peer.matches(bound)) {
            Some(bound) => store::read_bound(home, bound)?.filter(|former| !store::same_identity(former, entry)),
            None => None,
        };
        let saved = if former.is_some() && !agreed { Ok(false) } else { self.install(home, expected, entry, agreed).map(|()| true) };
        let over = if matches!(saved, Ok(true)) { former.as_ref() } else { Some(entry) };
        if let Some(request) = over.and_then(|entry| self.revocation(entry)) {
            let _ = request.send().await;
        }
        saved
    }

    /// The request that ends the session of `entry` at this primary; `None` for a key.
    pub(super) fn revocation(&self, entry: &serde_json::Value) -> Option<RequestBuilder> {
        let token = entry.pointer("/tokens/refresh_token")?.as_str().filter(|token| !token.is_empty())?;
        let body = serde_json::json!({"token":token,"token_type_hint":"refresh_token","client_id":super::commands::CLIENT_ID});
        Some(self.request(Method::POST, "/oauth/revoke").ok()?.timeout(Duration::from_secs(5)).json(&body))
    }

    /// [`Self::follow_identity`] where this computer does not know the primary by what it shows yet. A
    /// node's own gate and a VPN name are known without it.
    pub(super) async fn remember(&self, home: &Path) -> anyhow::Result<()> {
        let peer = &self.peer;
        let host = super::node_label(&peer.gate);
        if peer.overlay || peer.own_authority() || (pin::trusted_at(home, &host)?.as_deref() == Some(peer.info.node_id.as_str())
            && pin::is_known_at(home, &host, &peer.machine)?)
        {
            return Ok(());
        }
        self.follow_identity(home).await
    }

    /// The certificates remembered for public pages follow the identity a sign-in was just saved for.
    pub(super) async fn follow_identity(&self, home: &Path) -> anyhow::Result<()> {
        let peer = &self.peer;
        let refused = match super::meet_at(home, &peer.gate, &peer.info, &peer.machine, true).await {
            Err(error) if error.is::<pin::Replaced>() => error,
            met => return met.map(drop),
        };
        let own = peer.attested_machine.as_ref().unwrap_or(&peer.machine);
        let host = refused.downcast_ref::<pin::Replaced>().map_or_else(|| super::node_label(&peer.gate), |r| r.host.clone());
        super::trust_replaced(home, &pin::Replaced {
            former: pin::trusted_at(home, &host)?.filter(|id| *id != peer.info.node_id),
            host, node_id: peer.info.node_id.clone(), node_name: peer.info.node_name.clone(), presented: own.clone(),
            cluster: (!pin::same(&peer.authority, own)).then(|| peer.authority.clone()),
        })
    }
    pub fn pem(&self) -> &[u8] { self.peer.machine.as_bytes() }
    pub fn info(&self) -> &Info { &self.peer.info }
    pub fn gate(&self) -> &str { &self.peer.gate }

    /// A request under this proof can only go to this peer. The caller supplies a fixed route.
    pub fn request(&self, method: Method, path: &str) -> anyhow::Result<RequestBuilder> {
        anyhow::ensure!(path.starts_with('/') && !path.starts_with("//"), "Invalid primary route.");
        Ok(self.peer.client.request(method, format!("{}{path}", self.peer.gate)))
    }

    pub fn entry(&self, home: &Path) -> Option<serde_json::Value> {
        if std::env::var("RAGON_API_KEY").is_ok_and(|key| !key.trim().is_empty()) { return None; }
        store::read_bound(home, &self.binding()).ok().flatten()
    }

    pub fn bearer(&self, home: &Path) -> Option<String> {
        if !self.info().accounts { return None; }
        if let Ok(key) = std::env::var("RAGON_API_KEY")
            && !key.trim().is_empty() {
            return key.trim().starts_with("sk-ragon-").then(|| key.trim().to_owned());
        }
        super::local::bearer_of_entry(&self.entry(home)?)
    }

    /// Renews the stored sign-in at this primary; false when there is none or it cannot be renewed.
    pub(super) async fn refresh(&self, home: &Path) -> bool {
        let expected = self.binding();
        let Some(mut entry) = self.entry(home) else { return false };
        let Some(refresh) = entry.pointer("/tokens/refresh_token").and_then(Value::as_str).map(str::to_string) else { return false };
        let body = json!({ "grant_type": "refresh_token", "refresh_token": refresh, "client_id": super::commands::CLIENT_ID });
        let Ok(request) = self.request(Method::POST, "/oauth/token") else { return false };
        let Ok(response) = request.json(&body).send().await else { return false };
        if !response.status().is_success() {
            return false;
        }
        let Ok(tokens) = response.json::<Value>().await else { return false };
        // The refresh token rotates: keep the successor, or the next refresh signs the session out.
        for key in ["id_token", "access_token", "refresh_token"] {
            if let Some(value) = tokens.get(key).filter(|v| v.as_str().is_some_and(|text| !text.is_empty())).cloned() {
                entry["tokens"][key] = value;
            }
        }
        super::fill_account_id(&mut entry);
        entry["last_refresh"] = Value::String(chrono::Utc::now().to_rfc3339());
        store::renew_bound(home, &expected, &entry).is_ok()
    }

    fn cache_authorities(&self, home: &Path) -> anyhow::Result<()> {
        for pem in [Some(self.peer.authority.as_str()), self.peer.attested_machine.as_deref()].into_iter().flatten() {
            Self::cache_certificate(home, pem)?;
        }
        self.ca_file(home)?;
        Ok(())
    }

    fn cache_certificate(home: &Path, pem: &str) -> anyhow::Result<PathBuf> {
        let path = pin::authority_cache(home, &pin::fingerprint(pem));
        if std::fs::read(&path).ok().as_deref() != Some(pem.as_bytes()) {
            ragon_supervisor::private_file::write(&path, pem.as_bytes())?;
        }
        Ok(path)
    }

    pub fn ca_file(&self, home: &Path) -> anyhow::Result<PathBuf> {
        Self::cache_certificate(home, &self.peer.machine)
    }

}

/// Nothing answers at the primary's address.
#[derive(Debug)]
pub struct Away;

impl std::fmt::Display for Away {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("The primary did not answer.") }
}

impl std::error::Error for Away {}

/// A run-scoped service key must be a Ragon key before it can override the file.
pub fn environment_key() -> anyhow::Result<Option<String>> {
    match std::env::var("RAGON_API_KEY") {
        Ok(value) if !value.trim().is_empty() => {
            anyhow::ensure!(value.trim().starts_with("sk-ragon-"), "RAGON_API_KEY requires an sk-ragon- key.");
            Ok(Some(value.trim().to_owned()))
        }
        Ok(_) | Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Resolve a stored or unattended sign-in. An environment key never opens auth.json.
pub async fn prove(home: &Path, gate: &str) -> anyhow::Result<Proven> {
    let tls = ragon_node_locator::over_tls(gate);
    let candidate = Candidate::discover(home, tls.as_deref().unwrap_or(gate)).await?;
    // A bound primary may have its accounts switched off: it is proven all the same, and gets no bearer.
    if let Some(binding) = store::primary(home)? {
        return candidate.prove(binding);
    }
    anyhow::ensure!(candidate.info.accounts, "This primary has no accounts.");
    let fp = std::env::var("RAGON_CLUSTER_FINGERPRINT").ok();
    candidate.confirm(fp.as_deref()).context("Set RAGON_CLUSTER_FINGERPRINT to confirm this primary.")
}

#[cfg(test)]
#[path = "prove_tests.rs"]
mod tests;
