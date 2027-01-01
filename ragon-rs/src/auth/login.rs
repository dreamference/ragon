//! Primary selection, trust confirmation and the launcher-owned sign-in flows.
use super::super::{prove, signin_rpc};
use super::*;

/// What `ragon login` says on a Mac without a primary, where no sign-in can work.
const NO_ACCOUNTS_HERE: &str = "This Mac keeps no accounts: use `ragon` in a terminal, or pair this Mac with a primary and sign in there.";

/// The system this program takes itself to run on; a test names another.
fn system() -> &'static str {
    #[cfg(test)]
    if let Some(named) = tests::SYSTEM.get() {
        return named;
    }
    std::env::consts::OS
}

/// This machine's place in the installation. A test that names its system has no node installed,
/// whatever the machine that builds it has.
fn role_here() -> Option<ragon_web_server::primary_only::Role> {
    use ragon_web_server::primary_only;
    #[cfg(test)]
    if tests::SYSTEM.get().is_some() {
        return Some(primary_only::Role::Single);
    }
    ragon_node_locator::home_dir().map(|home| primary_only::role(&home))
}

/// Whether `gate`, which did not answer, is a Mac's own: a Mac runs no accounts service, so one
/// without a primary has nothing to sign in to (`ragon web` says the same).
fn keeps_no_accounts_here(gate: &str, codex_home: &Path) -> bool {
    use ragon_web_server::primary_only::Role;
    system() == "macos"
        && std::env::var_os("RAGON_ACCOUNTS_URL").is_none()
        && ragon_node_locator::host_is_local(gate)
        && matches!(store::primary(codex_home), Ok(None))
        && matches!(role_here(), Some(Role::Single | Role::Primary))
}

pub(crate) struct Login {
    pub(crate) choice: Option<String>,
    fingerprint: Option<String>,
    replace: bool,
    /// The primary the user agreed to replace, by its id (`--replaces`).
    replaces: Option<String>,
    json: bool,
    cmd: Cmd,
}

impl Login {
    pub(crate) fn parse(args: &[String]) -> anyhow::Result<Self> {
        let (mut choice, mut fingerprint, mut replaces) = (None, None, None);
        let (mut replace, mut json, mut form, mut look) = (false, false, false, false);
        let mut rest = Vec::new();
        let mut words = args.iter();
        while let Some(word) = words.next() {
            match word.as_str() {
                "--primary" | "--fingerprint" | "--replaces" => {
                    let slot = match word.as_str() {
                        "--primary" => &mut choice,
                        "--fingerprint" => &mut fingerprint,
                        _ => &mut replaces,
                    };
                    let value = words
                        .next()
                        .filter(|v| !v.starts_with('-') && !v.trim().is_empty())
                        .with_context(|| format!("{word} needs a value."))?;
                    anyhow::ensure!(
                        slot.replace(value.clone()).is_none(),
                        "{word} was given twice."
                    );
                }
                "--json" => json = true,
                "--replace" => replace = true,
                "--look" => look = true,
                "--form-stdin" => form = true,
                _ => rest.push(word.clone()),
            }
        }
        anyhow::ensure!(replace || replaces.is_none(), "--replaces needs --replace.");
        let cmd = if look || form {
            anyhow::ensure!(
                look != form && rest.is_empty() && json,
                "Use --look or --form-stdin with --json."
            );
            anyhow::ensure!(
                !look || (!replace && fingerprint.is_none()),
                "--look only inspects the primary."
            );
            if look { Cmd::Look } else { Cmd::Form }
        } else if rest.is_empty() && (fingerprint.is_some() || json) {
            Cmd::Bind
        } else {
            if json && rest.first().is_some_and(|word| word == "status") {
                rest.push("--json".into());
            }
            parse_login(&rest).map_err(anyhow::Error::msg)?
        };
        // Every other form talks to the person at the terminal, which is no JSON line.
        anyhow::ensure!(
            !json || matches!(cmd, Cmd::Look | Cmd::Form | Cmd::Bind | Cmd::Key | Cmd::StatusJson),
            "--json does not go with this form of ragon login."
        );
        Ok(Self {
            choice,
            fingerprint,
            replace,
            replaces,
            json,
            cmd,
        })
    }

    /// Whether this is `login status --json`, which answers from the record when nothing is reached.
    pub(crate) fn is_status_json(&self) -> bool {
        self.cmd == Cmd::StatusJson
    }

    /// The primary could not be asked. `login status` still names the sign-in kept here.
    pub(crate) fn unreachable(&self, home: &Path, error: &anyhow::Error, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
        if self.cmd == Cmd::Status && let Some(line) = stored_line(home) {
            writeln!(io.out, "{line}")?;
        }
        self.failure(Some(signin_rpc::UNREACHABLE), format!("{error:#}"), io)
    }

    fn failure(&self, code: Option<i64>, message: String, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
        if self.json {
            let doc = if self.cmd == Cmd::Look {
                json!({"name":null,"id":null,"certificate":null,"fingerprint":null,"accounts":false,"passwordLogin":false,"setup":false,"current":null,"error":message})
            } else {
                json!({"ok":false,"code":code,"message":message})
            };
            writeln!(io.out, "{doc}")?;
            return Ok(Outcome::done(0));
        }
        writeln!(io.out, "{message}")?;
        Ok(Outcome::done(1))
    }

    pub(crate) async fn run(
        self,
        gate: &str,
        home: &Path,
        io: &mut Io<'_>,
    ) -> anyhow::Result<Outcome> {
        if self.cmd == Cmd::StatusJson {
            writeln!(io.out, "{}", status_json(gate, home, Lang::detect()).await)?;
            return Ok(Outcome::done(0));
        }
        let secure = (!matches!(self.cmd, Cmd::Status | Cmd::Sessions { .. }))
            .then(|| ragon_node_locator::over_tls(gate))
            .flatten();
        let primary = match connect(secure.as_deref().unwrap_or(gate), home).await {
            Ok(primary) => primary,
            // A gate that answered, and one the person named, keep their own error.
            Err(error) if self.choice.is_none() && error.is::<prove::Away>() && keeps_no_accounts_here(gate, home) => {
                return self.failure(Some(signin_rpc::UNREACHABLE), NO_ACCOUNTS_HERE.into(), io);
            }
            Err(error) => return self.unreachable(home, &error, io),
        };
        match self.execute(primary, home, io).await {
            Ok(outcome) => Ok(outcome),
            Err(error) => self.failure(None, format!("{error:#}"), io),
        }
    }

    async fn execute(&self, mut primary: Primary, home: &Path, io: &mut Io<'_>) -> anyhow::Result<Outcome> {
        if matches!(self.cmd, Cmd::Status | Cmd::Sessions { .. }) {
            return run_login(&primary, self.cmd.clone(), io).await;
        }
        let candidate = primary
            .candidate
            .clone()
            .context("The primary did not present a verifiable identity.")?;
        let info = candidate.info().clone();
        if self.cmd == Cmd::Look {
            let mut doc = candidate.description();
            let setup = primary.setup().await;
            doc["accounts"] = json!(info.accounts);
            doc["passwordLogin"] = json!(setup.as_ref().is_some_and(|s| s.password_login));
            // The first account is made on the primary itself: whether that is this computer is the primary's answer.
            doc["local"] = json!(setup.as_ref().is_some_and(|s| s.local));
            doc["setup"] = json!(setup.is_some_and(|s| s.open));
            doc["current"] = json!(
                primary
                    .previous
                    .as_ref()
                    .filter(|p| p.kind.is_some())
                    .map(|p| json!({"name":p.primary_name,"id":p.primary_id}))
            );
            doc["error"] = Value::Null;
            writeln!(io.out, "{doc}")?;
            return Ok(Outcome::done(0));
        }
        anyhow::ensure!(
            prove::environment_key()?.is_none(),
            strings::t(Key::EnvironmentKeySet)
        );
        let previous = primary.previous.clone();
        anyhow::ensure!(
            self.replaces.is_none() || self.replaces.as_deref() == previous.as_ref().map(|p| p.primary_id.as_str()),
            strings::t(Key::OtherSignInStored)
        );
        // `ragon login` without a form at a primary that has no accounts only binds it.
        let cmd = if self.cmd == Cmd::Screen && !info.accounts { Cmd::Bind } else { self.cmd.clone() };
        let signed_in = previous.as_ref().is_some_and(|p| p.kind.is_some());
        let trusted = previous
            .as_ref()
            .is_some_and(|bound| candidate.matches(bound));
        // The same person may sign in again at the same primary. Who comes from a form that names nobody
        // is known only after the grant, which is then compared with the stored account.
        let another_user = match &cmd {
            Cmd::Password { username, .. } => store::status(home)?.and_then(|s| s.user).as_ref() != Some(username),
            Cmd::Screen | Cmd::CreateScreen | Cmd::Device => io.tty && !self.json,
            Cmd::Bind => !info.accounts,
            _ => false,
        };
        // Only a stored credential can be lost, so only that needs the agreement.
        let replaces = signed_in && (!trusted || another_user);
        if let Some(bound) = previous.as_ref() {
            anyhow::ensure!(
                !candidate.door_unavailable(bound),
                "Cannot check the primary while its cluster door is unreachable."
            );
        }
        anyhow::ensure!(cmd == Cmd::Bind || info.accounts, strings::t(Key::NoAccounts));
        if cmd == Cmd::Bind && info.accounts && signed_in && !trusted {
            bail!(strings::fmt(Key::SignInToReplace, &[&previous.as_ref().unwrap().primary_name]));
        }

        let supplied = self
            .fingerprint
            .clone()
            .or_else(|| std::env::var("RAGON_CLUSTER_FINGERPRINT").ok());
        if let Some(fp) = &supplied {
            let full = candidate.description()["certificate"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let cleaned = fp.trim().replace(['-', ':'], "");
            anyhow::ensure!(
                cleaned.eq_ignore_ascii_case(&full) || cleaned.eq_ignore_ascii_case(&full[..20]),
                strings::fmt(Key::OtherFingerprint, &[&info.primary_name, &candidate.fingerprint()])
            );
        }
        let must_confirm =
            !trusted && supplied.is_none() && candidate.clone().confirm(None).is_err();
        let needs_agreement = replaces && !self.replace;
        if must_confirm || needs_agreement {
            let fingerprint = candidate.fingerprint();
            let mut flags = vec![format!("--fingerprint {fingerprint}")];
            if needs_agreement {
                flags.push("--replace".into());
            }
            anyhow::ensure!(
                io.tty && !self.json,
                strings::fmt(Key::ConfirmWithFlags, &[&info.primary_name, &fingerprint, &flags.join(" ")])
            );
            // The primary of the record with another identity is said as that, not as a first contact.
            let changed = previous.as_ref().filter(|bound| !trusted && bound.primary_id == info.node_id);
            if let Some(bound) = changed {
                writeln!(io.out, "{}", strings::fmt(Key::ReplacedTitle, &[&bound.primary_name]))?;
            }
            let mut question = Vec::new();
            if must_confirm {
                question.push(strings::fmt(Key::TrustAsk, &[&info.primary_name, &fingerprint]));
            }
            if needs_agreement && let Some(bound) = previous.as_ref() {
                question.push(strings::fmt(Key::ReplaceSignInAsk, &[&bound.primary_name]));
            }
            write!(io.out, "{} [y/N] ", question.join(" "))?;
            io.out.flush()?;
            anyhow::ensure!(
                matches!(read_line(io.input)?.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
                strings::t(Key::NothingChanged)
            );
        }
        let candidate_fingerprint = candidate.fingerprint();
        let proof = if let Some(bound) = previous.as_ref().filter(|_| trusted) {
            candidate.prove(bound.clone())?
        } else {
            let fp = candidate.fingerprint();
            candidate.confirm(Some(&fp))?
        };
        primary.agreed = self.replace || needs_agreement;
        primary.proof = Some(proof.clone());
        // The session at a former primary is ended there too, when that one still proves itself.
        let left = previous.as_ref().filter(|bound| !trusted && bound.primary_id != info.primary_id && bound.kind == Some(store::Kind::Account));
        let ending = match left {
            Some(bound) => session_to_end(&reached(crate::node::resolve_host(false)).await, home, bound).await,
            None => None,
        };
        let outcome = match cmd {
            Cmd::Form => {
                let form: Value = serde_json::from_str(&read_line(io.input)?)?;
                let text = |name: &str| form.get(name).and_then(Value::as_str);
                let create = match text("mode") {
                    Some("create") => true,
                    Some("signIn") => false,
                    _ => bail!("Unknown sign-in form."),
                };
                match signin_rpc::submit(
                    &primary,
                    create,
                    text("username").context("Missing username.")?,
                    text("password").context("Missing password.")?,
                    text("newPassword"),
                )
                .await
                {
                    Ok(_) => Outcome::done(0),
                    Err(error) => {
                        writeln!(
                            io.out,
                            "{}",
                            json!({"ok":false,"code":error.code,"message":error.message})
                        )?;
                        return Ok(Outcome::done(0));
                    }
                }
            }
            Cmd::Bind => {
                // At the primary it is signed in to nothing is to be stored anew.
                if !(signed_in && trusted && info.accounts) {
                    proof.bind(home, previous.as_ref(), primary.agreed)?;
                }
                if !self.json {
                    writeln!(io.out, "{}", strings::fmt(Key::PrimaryConfirmed, &[&info.primary_name, &candidate_fingerprint]))?;
                }
                Outcome::done(0)
            }
            cmd => run_login(&primary, cmd, io).await?,
        };
        if outcome.code == 0
            && let Err(error) = proof.follow_identity(home).await
        {
            eprintln!("{error:#}");
        }
        if outcome.code == 0 && let Some(bound) = left {
            let ended = match ending {
                Some(request) => request.send().await.is_ok_and(|answer| answer.status().is_success()),
                None => false,
            };
            if !ended {
                eprintln!("{}", strings::fmt(Key::FormerSessionStays, &[&bound.primary_name]));
            }
        }
        let unlinked = match proof.binding().generation.filter(|_| outcome.code == 0) {
            Some(generation) => store::unlinked(home, &generation)?,
            None => Vec::new(),
        };
        if !self.json && !unlinked.is_empty() {
            writeln!(io.out, "{}", strings::fmt(Key::UnlinkedList, &[&unlinked.join(", ")]))?;
        }
        if outcome.code == 0 && self.json {
            let identity = primary.identity();
            writeln!(
                io.out,
                "{}",
                json!({"ok":true,"name":info.primary_name,
                "username":identity.as_ref().map(|p| &p.0),"role":identity.as_ref().map(|p| &p.1),"unlinked":unlinked })
            )?;
        }
        let bound = outcome.code == 0;
        Ok(Outcome { bound, ..outcome })
    }
}

pub(crate) const NOT_A_KEY: &str = "Expected an sk-ragon- key.";

pub(crate) fn is_ragon_key(key: &str) -> bool {
    key.strip_prefix("sk-ragon-").is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_graphic()))
}

pub(super) async fn key(primary: &Primary, io: &mut Io<'_>) -> anyhow::Result<i32> {
    let value = read_line(io.input)?;
    let key = value.trim();
    let entry = json!({"auth_mode":"apikey","OPENAI_API_KEY":key});
    let peer = primary.proven()?;
    peer.accepts_key(key).await?;
    anyhow::ensure!(
        peer.save(&primary.home, primary.previous.as_ref(), &entry, primary.agreed).await?,
        strings::fmt(Key::OtherAccount, &[&primary.primary_name()])
    );
    Ok(0)
}

pub(super) async fn device(primary: &Primary, io: &mut Io<'_>) -> anyhow::Result<i32> {
    let peer = primary.proven()?;
    let post = |path| peer.request(reqwest::Method::POST, path);
    let issued: Value = post("/api/accounts/deviceauth/usercode")?
        .json(&json!({"client_id":CLIENT_ID}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let field = |key: &str| {
        issued
            .get(key)
            .and_then(Value::as_str)
            .context("The primary returned an incomplete device code.")
    };
    let user_code = field("user_code")?;
    let poll = json!({"device_auth_id":field("device_auth_id")?,"user_code":user_code});
    writeln!(
        io.out,
        "{}",
        strings::fmt(Key::DeviceCodeOpen, &[&format!("{}/codex/device", peer.gate()), user_code])
    )?;
    io.out.flush()?;
    let interval = issued["interval"]
        .as_str()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5u64)
        .clamp(1, 60);
    let approved: Value = tokio::time::timeout(Duration::from_secs(900), async {
        loop {
            let response = post("/api/accounts/deviceauth/token")?
                .json(&poll)
                .send()
                .await?;
            if response.status().as_u16() != 403 {
                return Ok::<Value, anyhow::Error>(response.error_for_status()?.json().await?);
            }
            tokio::time::sleep(Duration::from_secs(interval)).await;
        }
    })
    .await
    .context("The device code expired.")??;
    let grant = json!({"grant_type":"authorization_code","client_id":CLIENT_ID,
        "code":approved["authorization_code"].as_str().context("Missing authorization code.")?,
        "code_verifier":approved["code_verifier"].as_str().context("Missing code verifier.")?,
        "redirect_uri":format!("{}/deviceauth/callback", peer.gate())});
    primary
        .store(primary.token_request("/oauth/token", grant).await?)
        .await?
        .map_err(|why| anyhow::anyhow!(why.message()))?;
    Ok(0)
}

/// How long a sign-out looks for its primary.
const SIGN_OUT_WAIT: Duration = Duration::from_secs(5);

/// The request that ends the stored session at the primary it is bound to, once that one has proved
/// itself. `None` for a key, and when the primary is away or is another one.
pub(super) async fn session_to_end(gate: &str, home: &Path, record: &store::Primary) -> Option<reqwest::RequestBuilder> {
    if gate.is_empty() || record.kind != Some(store::Kind::Account) {
        return None;
    }
    let secure = ragon_node_locator::over_tls(gate);
    let found = Candidate::discover(home, secure.as_deref().unwrap_or(gate));
    let peer = tokio::time::timeout(SIGN_OUT_WAIT, found).await.ok()?.ok()?.prove(record.clone()).ok()?;
    let entry = store::read_bound(home, record).ok()??;
    peer.revocation(&entry)
}

/// [`session_to_end`] looks for the primary no longer than this either.
pub(crate) async fn reached(look: impl Future<Output = anyhow::Result<String>>) -> String {
    tokio::time::timeout(SIGN_OUT_WAIT, look).await.ok().and_then(Result::ok).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// The system a test says it runs on. Each test has a thread of its own.
        pub(super) static SYSTEM: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    }

    /// The system the test says it runs on, until this is dropped.
    struct RunsOn;

    impl Drop for RunsOn {
        fn drop(&mut self) {
            SYSTEM.set(None);
        }
    }

    /// Bug #5595: a Mac without a primary keeps no accounts, so `ragon login --create` there says
    /// so instead of blaming a primary that does not answer.
    #[tokio::test]
    async fn a_mac_without_a_primary_says_that_it_keeps_no_accounts() {
        SYSTEM.set(Some("macos"));
        let _mac = RunsOn;
        let home = std::env::temp_dir().join(format!("ragon-login-lone-mac-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let (mut input, mut out) = (std::io::empty(), Vec::new());
        let mut input = std::io::BufReader::new(&mut input);
        let mut io = Io { input: &mut input, out: &mut out, tty: false };
        let login = Login::parse(&["--create".to_string()]).unwrap();
        let outcome = login.run("http://127.0.0.1:1", &home, &mut io).await.unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let said = String::from_utf8_lossy(&out);
        assert!(said.contains("This Mac keeps no accounts"), "{said}");
        assert_eq!(outcome.code, 1);
    }

    /// A gate on loopback that says who it is over TLS and serves `authority` as its CA, if any.
    async fn local_gate(authority: Option<String>) -> String {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let made = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
        let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(tls));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let Ok(mut stream) = acceptor.accept(socket).await else { continue };
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let Ok(byte) = stream.read_u8().await else { break };
                    head.push(byte);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let (status, body) = if head.starts_with("GET /ragon/v1/info ") {
                    ("200 OK", r#"{"node_id":"gate","primary_id":"gate","accounts":true}"#.to_string())
                } else if let Some(pem) = authority.as_ref().filter(|_| head.starts_with("GET /ragon/v1/ca.pem ")) {
                    ("200 OK", pem.clone())
                } else {
                    ("404 Not Found", String::new())
                };
                let answer = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    /// Bug #5595: a local gate that answers and cannot prove who it is, and one the person named, are
    /// told as they are, not as a Mac that keeps no accounts.
    #[tokio::test]
    async fn a_mac_without_a_primary_keeps_the_error_of_a_gate_that_answers() {
        SYSTEM.set(Some("macos"));
        let _mac = RunsOn;
        let home = tempfile::tempdir().unwrap();
        let another = rcgen::generate_simple_self_signed(vec!["another".to_string()]).unwrap().cert.pem();
        let (silent, stranger) = (local_gate(None).await, local_gate(Some(another)).await);
        let dead = "http://127.0.0.1:1".to_string();
        let named = ["--primary", dead.as_str(), "--create"];
        let mut wrong = Vec::new();
        for (gate, args, expected) in [
            (&silent, &["--create"][..], "The primary did not present its authority."),
            (&stranger, &["--create"][..], "The primary could not prove its authority."),
            (&dead, &named[..], "The primary did not answer."),
        ] {
            let (mut input, mut out) = (std::io::BufReader::new(std::io::empty()), Vec::new());
            let mut io = Io { input: &mut input, out: &mut out, tty: false };
            let args: Vec<String> = args.iter().map(|word| word.to_string()).collect();
            let outcome = Login::parse(&args).unwrap().run(gate, home.path(), &mut io).await.unwrap();
            let said = String::from_utf8_lossy(&out).into_owned();
            if outcome.code != 1 || !said.contains(expected) || said.contains("keeps no accounts") {
                wrong.push(format!("expected {expected:?}, exit 1; got {said:?}, exit {}", outcome.code));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
