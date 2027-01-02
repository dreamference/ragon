//! `ragon update` end to end on a Linux client against a signed two-version release on loopback.
//!
//! This test executable doubles as the installed `ragon` launcher (like `node_update_command_host`):
//! copied into a disposable client installation directory as `bin/ragon`, it answers `--version` and
//! dispatches `update` to the real `ragon_launcher::update::run()` (compiled with `standin-release`).
//! `RAGON_STANDIN_RELEASE_API` points it at the loopback server and `RAGON_STANDIN_RELEASE_KEYS` adds
//! a stand-in trusted key file; only that feature reads either. Every HTTP fetch, SSHSIG Ed25519
//! signature check, per-target SHA-256 manifest verification, `.deb`
//! check, atomic binary swap, and `~/.local/bin` link runs through the production code path.
//!
//! Run in the Codex export with:
//! `RAGON_VERSION=0.9.1 cargo test --release -p ragon-launcher --features standin-release --test update_standin_release`

#[allow(unused_extern_crates)]
extern crate ragon_test_home_macros;

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("update_standin_release: Linux-only client update test (0 filtered out)");
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use ragon_launcher::release_signature::{
        RELEASE_NAMESPACE, SIGNATURE_ASSET, STANDIN_KEYS_ENV, SUMS_ASSET,
    };
    use ragon_launcher::update::{
        APP_RECORD, AppRecord, CODE_MODE_HOST, EXPORT_COMMAND, RAGON_VERSION, asset_names,
        format_app_record, linked_onto_path, optional_commands, parse_app_record, target,
    };
    use sha2::{Digest, Sha256};

    const V1: &str = "0.9.1";
    const V2: &str = "0.9.2";
    const API_ENV: &str = "RAGON_STANDIN_RELEASE_API";

    fn linux_optional_commands() -> impl Iterator<Item = &'static str> {
        optional_commands()
            .into_iter()
            .filter(|&command| command != EXPORT_COMMAND)
    }

    pub fn entry() {
        let mut args = std::env::args().skip(1);
        match args.next().as_deref() {
            Some("--version") if args.next().is_none() => {
                println!("ragon {}", RAGON_VERSION.unwrap_or(V1));
                return;
            }
            Some("update") if args.next().is_none() => {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("tokio runtime");
                if let Err(error) = runtime.block_on(ragon_launcher::update::run()) {
                    eprintln!("error: {error:#}");
                    std::process::exit(1);
                }
                return;
            }
            _ => {}
        }

        let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
        let tests: &[(&str, fn())] = &[
            ("public_update_with_rate_limited_api", public_update_with_rate_limited_api),
            ("public_update_refuses_unverified_release", public_update_refuses_unverified_release),
            (
                "two_version_loopback_release_updates_client_helpers_and_desktop_app_to_v2",
                two_version_loopback_release_updates_client_helpers_and_desktop_app_to_v2,
            ),
            (
                "an_app_that_could_not_be_looked_for_is_kept_and_named",
                an_app_that_could_not_be_looked_for_is_kept_and_named,
            ),
            (
                "tampered_binary_after_signing_fails_checksum_and_changes_nothing",
                tampered_binary_after_signing_fails_checksum_and_changes_nothing,
            ),
            (
                "rewritten_manifests_matching_tampered_binary_fail_signature_and_change_nothing",
                rewritten_manifests_matching_tampered_binary_fail_signature_and_change_nothing,
            ),
            (
                "release_signed_by_untrusted_key_fails_signature_and_changes_nothing",
                release_signed_by_untrusted_key_fails_signature_and_changes_nothing,
            ),
            (
                "unsigned_release_missing_signature_asset_changes_nothing",
                unsigned_release_missing_signature_asset_changes_nothing,
            ),
            (
                "tampered_desktop_deb_after_signing_changes_neither_binaries_nor_app",
                tampered_desktop_deb_after_signing_changes_neither_binaries_nor_app,
            ),
        ];

        let mut ran = 0usize;
        for (name, test_fn) in tests {
            if let Some(sub) = filter.as_deref()
                && !name.contains(sub)
            {
                continue;
            }
            print!("test {name} ... ");
            std::io::stdout().flush().ok();
            test_fn();
            println!("ok");
            ran += 1;
        }
        println!(
            "\ntest result: ok. {ran} passed; 0 failed; 0 ignored; 0 measured; {} filtered out",
            tests.len() - ran
        );
    }

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).expect("gzip write");
        encoder.finish().expect("gzip finish")
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn ragon_script(version: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho \"ragon {version}\"\n").into_bytes()
    }

    fn helper_script(name: &str, version: &str) -> Vec<u8> {
        format!("#!/bin/sh\necho \"{name} {version}\"\n").into_bytes()
    }

    fn deb_asset_name(version: &str) -> String {
        let deb_arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            other => panic!("unsupported Linux architecture for .deb test asset: {other}"),
        };
        format!("ragon_{version}_{deb_arch}.deb")
    }

    /// Builds a real minimal `.deb` package containing `/usr/lib/ragon/Ragon` via `dpkg-deb`.
    fn build_deb(scratch: &Path, version: &str) -> Vec<u8> {
        let pkg_root = scratch.join(format!("deb-root-{version}"));
        let debian = pkg_root.join("DEBIAN");
        let app_dir = pkg_root.join("usr/lib/ragon");
        std::fs::create_dir_all(&debian).expect("create DEBIAN");
        std::fs::create_dir_all(&app_dir).expect("create usr/lib/ragon");
        std::fs::set_permissions(&debian, std::fs::Permissions::from_mode(0o755))
            .expect("chmod DEBIAN");
        let control = format!(
            "Package: ragon\nVersion: {version}\nSection: devel\nPriority: optional\n\
             Architecture: all\nMaintainer: synthetic <synthetic@example.invalid>\n\
             Description: synthetic test package\n"
        );
        std::fs::write(debian.join("control"), control).expect("write control");
        let app_bin = app_dir.join("Ragon");
        std::fs::write(
            &app_bin,
            format!("#!/bin/sh\necho \"Ragon Desktop {version}\"\n"),
        )
        .expect("write Ragon binary");
        std::fs::set_permissions(&app_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod Ragon binary");

        let out_deb = scratch.join(deb_asset_name(version));
        let output = Command::new("/usr/bin/dpkg-deb")
            .args(["--root-owner-group", "-Zgzip", "-b"])
            .arg(&pkg_root)
            .arg(&out_deb)
            .output()
            .expect("run /usr/bin/dpkg-deb");
        assert!(
            output.status.success(),
            "dpkg-deb failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::fs::read(&out_deb).expect("read built .deb")
    }

    fn keygen(dir: &Path, name: &str) -> PathBuf {
        let key = dir.join(name);
        let status = Command::new("/usr/bin/ssh-keygen")
            .args([
                "-q",
                "-t",
                "ed25519",
                "-N",
                "",
                "-C",
                "synthetic-release",
                "-f",
            ])
            .arg(&key)
            .status()
            .expect("run /usr/bin/ssh-keygen");
        assert!(status.success(), "ssh-keygen keygen failed");
        key
    }

    fn sign_sums(dir: &Path, signer: &Path, all_sums: &str) -> Vec<u8> {
        let work = dir.join(format!("sign-{}", rand_nonce()));
        std::fs::create_dir_all(&work).expect("create sign dir");
        let sums_path = work.join(SUMS_ASSET);
        std::fs::write(&sums_path, all_sums).expect("write SHA256SUMS");
        let status = Command::new("/usr/bin/ssh-keygen")
            .args(["-q", "-Y", "sign", "-n", RELEASE_NAMESPACE, "-f"])
            .arg(signer)
            .arg(&sums_path)
            .status()
            .expect("run ssh-keygen -Y sign");
        assert!(status.success(), "ssh-keygen sign failed");
        std::fs::read(work.join(SIGNATURE_ASSET)).expect("read SHA256SUMS.sig")
    }

    fn rand_nonce() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        SEQ.fetch_add(1, Ordering::Relaxed)
    }

    #[derive(Clone)]
    struct ReleaseBundle {
        version: String,
        files: HashMap<String, Vec<u8>>,
    }

    /// Builds a complete signed release for `version` (`ragon`, `codex-code-mode-host`, all Linux
    /// optional commands, the Linux `.deb`, per-target `.sha256sums`, `SHA256SUMS`, `SHA256SUMS.sig`).
    fn signed_release(
        dir: &Path,
        signer: &Path,
        version: &str,
        include_helpers_and_deb: bool,
    ) -> ReleaseBundle {
        let triple = target().expect("Linux release target");
        let [ragon_asset, host_asset, sums_asset] = asset_names(&triple);
        assert!(host_asset.starts_with(CODE_MODE_HOST));

        let mut target_entries: Vec<(String, Vec<u8>)> = vec![
            (ragon_asset, gz(&ragon_script(version))),
            (host_asset, gz(&helper_script(CODE_MODE_HOST, version))),
        ];
        if include_helpers_and_deb {
            for cmd in linux_optional_commands() {
                let asset = format!("{cmd}-{triple}.gz");
                target_entries.push((asset, gz(&helper_script(cmd, version))));
            }
        }

        let mut target_sums = String::new();
        for (name, bytes) in &target_entries {
            target_sums.push_str(&format!("{}  {name}\n", sha256_hex(bytes)));
        }

        let mut all_files: HashMap<String, Vec<u8>> = HashMap::new();
        let mut all_sums = String::new();
        for (name, bytes) in target_entries {
            all_sums.push_str(&format!("{}  {name}\n", sha256_hex(&bytes)));
            all_files.insert(name, bytes);
        }
        if include_helpers_and_deb {
            let deb_name = deb_asset_name(version);
            let deb_bytes = build_deb(dir, version);
            all_sums.push_str(&format!("{}  {deb_name}\n", sha256_hex(&deb_bytes)));
            all_files.insert(deb_name, deb_bytes);
        }
        all_sums.push_str(&format!(
            "{}  {sums_asset}\n",
            sha256_hex(target_sums.as_bytes())
        ));
        all_files.insert(sums_asset, target_sums.into_bytes());

        let sig = sign_sums(dir, signer, &all_sums);
        all_files.insert(SUMS_ASSET.to_string(), all_sums.into_bytes());
        all_files.insert(SIGNATURE_ASSET.to_string(), sig);

        ReleaseBundle {
            version: version.to_string(),
            files: all_files,
        }
    }

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        path: String,
        has_authorization: bool,
    }

    struct ServerState {
        latest: String,
        releases: HashMap<String, ReleaseBundle>,
        requests: Vec<RecordedRequest>,
        public: Option<&'static str>,
    }

    struct LoopbackReleaseServer {
        api: String,
        state: Arc<Mutex<ServerState>>,
    }

    impl LoopbackReleaseServer {
        fn start_two_version(v1: ReleaseBundle, v2: ReleaseBundle, initial_latest: &str) -> Self {
            let mut releases = HashMap::new();
            releases.insert(v1.version.clone(), v1);
            releases.insert(v2.version.clone(), v2);
            Self::start(releases, initial_latest)
        }

        fn start_single(release: ReleaseBundle) -> Self {
            let ver = release.version.clone();
            let mut releases = HashMap::new();
            releases.insert(ver.clone(), release);
            Self::start(releases, &ver)
        }

        fn start(releases: HashMap<String, ReleaseBundle>, initial_latest: &str) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            let api = format!("http://{}/", listener.local_addr().expect("local_addr"));
            let state = Arc::new(Mutex::new(ServerState {
                latest: initial_latest.to_string(),
                releases,
                requests: Vec::new(),
                public: None,
            }));
            let thread_state = Arc::clone(&state);
            let thread_api = api.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let st = Arc::clone(&thread_state);
                    let base = thread_api.clone();
                    std::thread::spawn(move || handle_connection(stream, &base, &st));
                }
            });
            Self { api, state }
        }

        fn set_latest(&self, version: &str) {
            self.state.lock().expect("lock state").latest = version.to_string();
        }

        fn requests(&self) -> Vec<RecordedRequest> {
            self.state.lock().expect("lock state").requests.clone()
        }
    }

    fn read_http_headers(stream: &mut TcpStream) -> Option<String> {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = Vec::with_capacity(1024);
        let mut chunk = [0u8; 1024];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 32 * 1024 {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        (!buf.is_empty()).then(|| String::from_utf8_lossy(&buf).into_owned())
    }

    fn release_json(api: &str, bundle: &ReleaseBundle) -> Vec<u8> {
        let mut names: Vec<_> = bundle.files.keys().cloned().collect();
        names.sort();
        let assets: Vec<_> = names
            .iter()
            .map(|name| {
                let url = format!("{api}assets/{}/{name}", bundle.version);
                serde_json::json!({ "name": name, "url": url })
            })
            .collect();
        serde_json::json!({
            "tag_name": format!("v{}", bundle.version),
            "draft": false,
            "prerelease": false,
            "assets": assets,
        })
        .to_string()
        .into_bytes()
    }

    fn handle_connection(mut stream: TcpStream, api: &str, state: &Arc<Mutex<ServerState>>) {
        let Some(raw) = read_http_headers(&mut stream) else {
            return;
        };
        let first_line = raw.lines().next().unwrap_or_default();
        let path = first_line
            .split_whitespace()
            .nth(1)
            .unwrap_or("/")
            .to_string();
        let has_authorization = raw
            .lines()
            .any(|line| line.to_ascii_lowercase().starts_with("authorization:"));

        let mut location = String::new();
        let (status, content_type, body) = {
            let mut guard = state.lock().expect("lock state");
            guard.requests.push(RecordedRequest {
                path: path.clone(),
                has_authorization,
            });
            if let Some(fault) = guard.public {
                let tag = if fault == "wrong-tag" { "v0.9.3" } else { "v0.9.2" };
                if path == "/dreamference/ragon/releases/latest" {
                    if fault == "no-redirect" {
                        ("200 OK", "text/plain", Vec::new())
                    } else {
                        let origin = if fault == "wrong-host" { "https://example.invalid/" } else { api };
                        location = format!("Location: {origin}dreamference/ragon/releases/tag/{tag}\r\n");
                        ("302 Found", "text/plain", Vec::new())
                    }
                } else if path.starts_with("/repos/") {
                    ("403 Forbidden", "text/plain", b"rate limit".to_vec())
                } else if let Some(name) = path.strip_prefix(&format!("/dreamference/ragon/releases/download/{tag}/")) {
                    match guard.releases.get(V2).and_then(|b| b.files.get(name)) {
                        Some(bytes) => ("200 OK", "application/octet-stream", bytes.clone()),
                        None => ("404 Not Found", "text/plain", Vec::new()),
                    }
                } else {
                    ("404 Not Found", "text/plain", Vec::new())
                }
            } else if path.ends_with("/releases/latest") {
                let latest = guard.latest.clone();
                match guard.releases.get(&latest) {
                    Some(bundle) => ("200 OK", "application/json", release_json(api, bundle)),
                    None => ("404 Not Found", "application/json", b"{}".to_vec()),
                }
            } else if path.ends_with("/releases") {
                let mut versions: Vec<_> = guard.releases.keys().cloned().collect();
                versions.sort();
                versions.reverse();
                let list: Vec<serde_json::Value> = versions
                    .iter()
                    .filter_map(|ver| guard.releases.get(ver))
                    .filter_map(|b| serde_json::from_slice(&release_json(api, b)).ok())
                    .collect();
                (
                    "200 OK",
                    "application/json",
                    serde_json::to_vec(&list).expect("json vec"),
                )
            } else if let Some((_, tag)) = path.split_once("/releases/tags/") {
                let ver = tag.trim_start_matches('v');
                match guard.releases.get(ver) {
                    Some(bundle) => ("200 OK", "application/json", release_json(api, bundle)),
                    None => ("404 Not Found", "application/json", b"{}".to_vec()),
                }
            } else if let Some(rest) = path.strip_prefix("/assets/") {
                match rest.split_once('/') {
                    Some((ver, name)) => {
                        match guard.releases.get(ver).and_then(|b| b.files.get(name)) {
                            Some(bytes) => ("200 OK", "application/octet-stream", bytes.clone()),
                            None => ("404 Not Found", "text/plain", Vec::new()),
                        }
                    }
                    None => ("404 Not Found", "text/plain", Vec::new()),
                }
            } else {
                ("404 Not Found", "text/plain", Vec::new())
            }
        };

        let header = format!(
            "HTTP/1.1 {status}\r\n{location}Content-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&body);
        let _ = stream.flush();
    }

    struct ClientSnapshot {
        ragon: Vec<u8>,
        app_bin: Vec<u8>,
        app_record: String,
    }

    /// Puts a `pgrep` that does `end` in `tools`, the client's `PATH`.
    fn write_pgrep(tools: &Path, end: &str) {
        let pgrep = tools.join("pgrep");
        std::fs::write(&pgrep, format!("#!/bin/sh\n{end}\n")).expect("write the pgrep stand-in");
        std::fs::set_permissions(&pgrep, std::fs::Permissions::from_mode(0o755))
            .expect("chmod the pgrep stand-in");
    }

    struct Client {
        _temp: tempfile::TempDir,
        home: PathBuf,
        install_root: PathBuf,
        bin_dir: PathBuf,
        local_bin: PathBuf,
        tool_path: PathBuf,
        app_dir: PathBuf,
        app_record_file: PathBuf,
    }

    impl Client {
        /// Creates an isolated Linux client installation at `v0.9.1`:
        /// - `<home>/.local/share/dreamference/ragon/bin/ragon` (this compiled stand-in binary)
        /// - `<home>/.local/share/dreamference/ragon/desktop-app` + `<home>/app/Ragon` at `v0.9.1`
        /// - isolated `PATH` holding only `dpkg-deb`, its `tar`, and a `pgrep` that finds nothing (no
        ///   host `ragon-admin`, `gh`, or `pgrep`).
        fn v1() -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let home = temp.path().join("home");
            let install_root = home.join(".local/share/dreamference/ragon");
            let bin_dir = install_root.join("bin");
            let local_bin = home.join(".local/bin");
            let tool_path = temp.path().join("tools");
            let app_dir = home.join(".local/share/dreamference/app");
            std::fs::create_dir_all(&bin_dir).expect("create bin_dir");
            std::fs::create_dir_all(&local_bin).expect("create local_bin");
            std::fs::create_dir_all(&tool_path).expect("create tool_path");
            std::fs::create_dir_all(&app_dir).expect("create app_dir");

            // Expose only dpkg-deb and the tar it runs on the child PATH, so host ragon-admin, gh
            // and pgrep are unreachable.
            for tool in ["dpkg-deb", "tar"] {
                std::os::unix::fs::symlink(Path::new("/usr/bin").join(tool), tool_path.join(tool))
                    .expect("link the package tools");
            }
            write_pgrep(&tool_path, "exit 1");

            let self_exe = std::env::current_exe().expect("current_exe");
            let ragon_dst = bin_dir.join("ragon");
            std::fs::copy(&self_exe, &ragon_dst).expect("copy stand-in ragon");
            std::fs::set_permissions(&ragon_dst, std::fs::Permissions::from_mode(0o755))
                .expect("chmod stand-in ragon");

            let app_bin = app_dir.join("Ragon");
            std::fs::write(
                &app_bin,
                format!("#!/bin/sh\necho \"Ragon Desktop {V1}\"\n"),
            )
            .expect("write initial desktop app");
            std::fs::set_permissions(&app_bin, std::fs::Permissions::from_mode(0o755))
                .expect("chmod initial desktop app");

            let app_record_file = install_root.join(APP_RECORD);
            let record = AppRecord {
                path: app_dir.clone(),
                version: format!("v{V1}"),
            };
            std::fs::write(&app_record_file, format_app_record(&record))
                .expect("write desktop-app record");

            let client = Self {
                _temp: temp,
                home,
                install_root,
                bin_dir,
                local_bin,
                tool_path,
                app_dir,
                app_record_file,
            };
            assert_eq!(client.version(), format!("ragon {V1}"));
            client
        }

        fn snapshot(&self) -> ClientSnapshot {
            ClientSnapshot {
                ragon: std::fs::read(self.bin_dir.join("ragon")).expect("read ragon"),
                app_bin: std::fs::read(self.app_dir.join("Ragon")).expect("read app Ragon"),
                app_record: std::fs::read_to_string(&self.app_record_file)
                    .expect("read desktop-app"),
            }
        }

        fn update(&self, api: &str, trusted_keys: &Path) -> Output {
            self.update_with_extra_env(api, trusted_keys, &[])
        }

        fn update_with_extra_env(
            &self,
            api: &str,
            trusted_keys: &Path,
            extra_env: &[(&str, &str)],
        ) -> Output {
            let mut cmd = Command::new(self.bin_dir.join("ragon"));
            cmd.arg("update")
                .stdin(Stdio::null())
                .env_clear()
                .env("HOME", &self.home)
                .env("XDG_CONFIG_HOME", self.home.join(".config"))
                .env("CODEX_HOME", self.home.join(".ragon"))
                .env("TMPDIR", self._temp.path())
                .env("PATH", &self.tool_path)
                .env(API_ENV, api)
                .env(STANDIN_KEYS_ENV, trusted_keys);
            for (k, v) in extra_env {
                cmd.env(k, v);
            }
            cmd.output().expect("spawn ragon update")
        }

        fn version(&self) -> String {
            let out = Command::new(self.bin_dir.join("ragon"))
                .arg("--version")
                .stdin(Stdio::null())
                .env_clear()
                .env("HOME", &self.home)
                .env("PATH", "/bin:/usr/bin")
                .output()
                .expect("run ragon --version");
            assert!(
                out.status.success(),
                "ragon --version failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        fn app_version_output(&self) -> String {
            let out = Command::new(self.app_dir.join("Ragon"))
                .stdin(Stdio::null())
                .env_clear()
                .env("PATH", "/bin:/usr/bin")
                .output()
                .expect("run app/Ragon");
            assert!(out.status.success());
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        }

        /// Verifies a failed update left `ragon`, helpers, `~/.local/bin`, the desktop app, and
        /// `desktop-app` byte-for-byte untouched and left no `.update.` staging leftovers.
        fn assert_untouched(&self, before: &ClientSnapshot, out: &Output) {
            let combined = combined_output(out);
            assert!(
                !out.status.success(),
                "expected ragon update to fail, got success:\n{combined}"
            );
            assert_eq!(
                std::fs::read(self.bin_dir.join("ragon")).expect("read ragon"),
                before.ragon,
                "ragon binary was modified on failed update:\n{combined}"
            );
            assert_eq!(self.version(), format!("ragon {V1}"));
            assert!(
                !self.bin_dir.join(CODE_MODE_HOST).exists(),
                "helper {CODE_MODE_HOST} was installed on failed update:\n{combined}"
            );
            for cmd in optional_commands() {
                assert!(
                    !self.bin_dir.join(cmd).exists(),
                    "optional helper {cmd} was installed on failed update:\n{combined}"
                );
                assert!(
                    self.local_bin.join(cmd).symlink_metadata().is_err(),
                    "PATH symlink for {cmd} was created on failed update:\n{combined}"
                );
            }
            assert_eq!(
                std::fs::read(self.app_dir.join("Ragon")).expect("read app Ragon"),
                before.app_bin,
                "desktop app binary was modified on failed update:\n{combined}"
            );
            assert_eq!(
                std::fs::read_to_string(&self.app_record_file).expect("read desktop-app"),
                before.app_record,
                "desktop-app record was modified on failed update:\n{combined}"
            );
            let leftovers: Vec<_> = std::fs::read_dir(&self.bin_dir)
                .expect("read bin_dir")
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.contains(".update."))
                .collect();
            assert!(
                leftovers.is_empty(),
                "staging leftovers remained in {}: {leftovers:?}",
                self.install_root.display()
            );
        }
    }

    fn combined_output(out: &Output) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    fn setup_keys() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let release_key = keygen(dir.path(), "release");
        let trusted = dir.path().join("trusted.pub");
        std::fs::copy(dir.path().join("release.pub"), &trusted).expect("copy release.pub");
        (dir, release_key, trusted)
    }

    /// #6908: without an answer from `pgrep` the app may be open, so only `ragon` is updated.
    fn an_app_that_could_not_be_looked_for_is_kept_and_named() {
        let (dir, key, trusted) = setup_keys();
        for no_answer in ["no pgrep", "a pgrep that fails"] {
            let v1_bundle = signed_release(dir.path(), &key, V1, false);
            let v2_bundle = signed_release(dir.path(), &key, V2, true);
            let server = LoopbackReleaseServer::start_two_version(v1_bundle, v2_bundle, V1);
            server.set_latest(V2);
            let client = Client::v1();
            if no_answer == "no pgrep" {
                std::fs::remove_file(client.tool_path.join("pgrep")).expect("remove pgrep");
            } else {
                write_pgrep(&client.tool_path, "exit 3");
            }
            let before = client.snapshot();
            let out = client.update(&server.api, &trusted);
            let text = combined_output(&out);
            assert!(out.status.success(), "{no_answer}:\n{text}");
            assert_eq!(client.version(), format!("ragon {V2}"), "{no_answer}:\n{text}");
            let after = client.snapshot();
            assert!(
                after.app_bin == before.app_bin && after.app_record == before.app_record,
                "{no_answer}: the app was replaced although it may be open:\n{text}"
            );
            assert!(
                text.lines().any(|line| line.starts_with("⚠️")
                    && line.contains("The desktop app could not be looked for")
                    && line.contains("not updated")),
                "{no_answer}: not said:\n{text}"
            );
        }
    }

    fn public_update(fault: &'static str) {
        let (dir, key, trusted) = setup_keys();
        let mut bundle = signed_release(dir.path(), &key, V2, true);
        let mut sums = String::from_utf8(bundle.files[SUMS_ASSET].clone()).unwrap();
        let wheel = format!("dreamference-{V2}-py3-none-any.whl");
        sums.push_str(&format!("{}  {wheel}\n", sha256_hex(b"wheel")));
        let sig = if fault == "bad-signature" { b"invalid signature".to_vec() }
                  else { sign_sums(dir.path(), &key, &sums) };
        bundle.files.insert(SUMS_ASSET.into(), sums.into_bytes());
        bundle.files.insert(SIGNATURE_ASSET.into(), sig);
        let server = LoopbackReleaseServer::start_single(bundle);
        server.state.lock().unwrap().public = Some(fault);
        let client = Client::v1();
        let before = client.snapshot();
        let out = client.update_with_extra_env(&server.api, &trusted,
            &[("RAGON_STANDIN_RELEASE_WEB", &server.api)]);
        let text = combined_output(&out);
        if fault.is_empty() {
            assert!(out.status.success(), "{text}");
            assert_eq!(client.version(), format!("ragon {V2}"));
            assert!(!server.requests().iter().any(|r| r.path.starts_with("/repos/")));
        } else {
            assert!(!out.status.success() && text.contains("retry"), "{text}");
            let after = client.snapshot();
            assert_eq!(before.ragon, after.ragon);
            assert_eq!(before.app_bin, after.app_bin);
            assert_eq!(before.app_record, after.app_record);
        }
        let requests = server.requests();
        assert_eq!(requests[0].path, "/dreamference/ragon/releases/latest");
        assert!(!requests.iter().any(|r| r.path.contains("/releases/tag/")));
    }

    fn public_update_with_rate_limited_api() {
        public_update("");
    }

    fn public_update_refuses_unverified_release() {
        for fault in ["wrong-tag", "wrong-host", "no-redirect", "bad-signature"] {
            public_update(fault);
        }
    }

    fn two_version_loopback_release_updates_client_helpers_and_desktop_app_to_v2() {
        let (dir, key, trusted) = setup_keys();
        let v1_bundle = signed_release(dir.path(), &key, V1, false);
        let v2_bundle = signed_release(dir.path(), &key, V2, true);
        let server = LoopbackReleaseServer::start_two_version(v1_bundle, v2_bundle, V1);
        let client = Client::v1();

        // Step 1: When built stamped as V1 (RAGON_VERSION=0.9.1) and loopback's latest is V1,
        // `ragon update` checks the signed V1 manifest and keeps V1 untouched.
        if RAGON_VERSION == Some(V1) {
            let before = client.snapshot();
            let out_v1 = client.update(&server.api, &trusted);
            let text_v1 = combined_output(&out_v1);
            assert!(
                out_v1.status.success(),
                "v1 current check failed:\n{text_v1}"
            );
            assert!(
                text_v1.contains(&format!("Ragon {V1} is the latest release")),
                "unexpected v1 output:\n{text_v1}"
            );
            assert_eq!(
                std::fs::read(client.bin_dir.join("ragon")).expect("read ragon"),
                before.ragon
            );
        }

        // Step 2: Advance the two-version server's latest release to V2 (V1 remains served by tag).
        server.set_latest(V2);
        let out = client.update_with_extra_env(
            &server.api,
            &trusted,
            &[("GH_TOKEN", "synthetic-token-never-sent-to-standin")],
        );
        let text = combined_output(&out);
        assert!(out.status.success(), "v2 update failed:\n{text}");
        assert!(
            text.contains(&format!("{SUMS_ASSET} is signed by SHA256:")),
            "missing signature verification line:\n{text}"
        );
        assert!(
            text.contains(&format!("Ragon {V2} installed")),
            "missing install confirmation:\n{text}"
        );

        // Launcher binary atomically replaced with V2.
        assert_eq!(client.version(), format!("ragon {V2}"), "{text}");
        assert_eq!(
            std::fs::read(client.bin_dir.join("ragon")).expect("read ragon"),
            ragon_script(V2)
        );

        // Required code-mode host and all Linux optional helpers installed beside `ragon`,
        // and only PATH-linked commands linked into `~/.local/bin`.
        assert_eq!(
            std::fs::read(client.bin_dir.join(CODE_MODE_HOST)).expect("read host"),
            helper_script(CODE_MODE_HOST, V2)
        );
        for cmd in linux_optional_commands() {
            let installed = client.bin_dir.join(cmd);
            assert_eq!(
                std::fs::read(&installed).unwrap_or_else(|e| panic!("missing {cmd}: {e}")),
                helper_script(cmd, V2)
            );
            let link = client.local_bin.join(cmd);
            if linked_onto_path(cmd) {
                let target = std::fs::read_link(&link)
                    .unwrap_or_else(|e| panic!("expected symlink for {cmd}: {e}"));
                assert_eq!(target, installed, "wrong symlink target for {cmd}");
            } else {
                assert!(
                    link.symlink_metadata().is_err(),
                    "{cmd} must not be linked onto ~/.local/bin"
                );
            }
        }

        for dir in [&client.bin_dir, &client.local_bin] {
            let error = dir.join(EXPORT_COMMAND).symlink_metadata().unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        }

        // Recorded Linux desktop app unpacked from signed `.deb` and `desktop-app` updated to v0.9.2.
        assert_eq!(client.app_version_output(), format!("Ragon Desktop {V2}"));
        let updated_record = parse_app_record(
            &std::fs::read_to_string(&client.app_record_file).expect("read desktop-app"),
        )
        .expect("parse desktop-app");
        assert_eq!(updated_record.version, format!("v{V2}"));
        assert_eq!(updated_record.path, client.app_dir);

        // Loopback HTTP requests actually traversed latest -> signed manifests -> assets,
        // and never carried an Authorization header even with GH_TOKEN set.
        let requests = server.requests();
        assert!(
            requests
                .iter()
                .any(|r| r.path == "/repos/dreamference/ragon/releases/latest"),
            "missing /releases/latest request: {requests:?}"
        );
        assert!(
            requests
                .iter()
                .any(|r| r.path == format!("/assets/{V2}/{SUMS_ASSET}")),
            "missing SHA256SUMS fetch: {requests:?}"
        );
        assert!(
            requests
                .iter()
                .any(|r| r.path == format!("/assets/{V2}/{SIGNATURE_ASSET}")),
            "missing SHA256SUMS.sig fetch: {requests:?}"
        );
        assert!(
            requests.iter().all(|r| !r.has_authorization),
            "stand-in loopback server must never receive an Authorization header: {requests:?}"
        );
    }

    fn tampered_binary_after_signing_fails_checksum_and_changes_nothing() {
        let (dir, key, trusted) = setup_keys();
        let mut v2 = signed_release(dir.path(), &key, V2, true);
        let [ragon_asset, ..] = asset_names(&target().expect("Linux target"));
        v2.files.insert(
            ragon_asset.clone(),
            gz(b"#!/bin/sh\necho \"ragon 6.6.6\"\n"),
        );
        let server = LoopbackReleaseServer::start_single(v2);

        let client = Client::v1();
        let before = client.snapshot();
        let out = client.update(&server.api, &trusted);
        client.assert_untouched(&before, &out);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&format!("{ragon_asset} does not match its checksum")),
            "expected binary checksum error, got:\n{stderr}"
        );
    }

    fn rewritten_manifests_matching_tampered_binary_fail_signature_and_change_nothing() {
        let (dir, key, trusted) = setup_keys();
        let mut v2 = signed_release(dir.path(), &key, V2, true);
        let [ragon_asset, _, sums_asset] = asset_names(&target().expect("Linux target"));
        let evil = gz(b"#!/bin/sh\necho \"ragon 6.6.6\"\n");
        let evil_sha = sha256_hex(&evil);

        // Rewrite both the per-target `.sha256sums` and the top-level `SHA256SUMS` to match the
        // tampered binary while keeping the original `SHA256SUMS.sig`: if signature verification
        // in `update_release` were skipped, both checksum checks would pass and install `6.6.6`.
        let rewritten_target_sums = String::from_utf8_lossy(&v2.files[&sums_asset])
            .lines()
            .map(|line| {
                if line.ends_with(&ragon_asset) {
                    format!("{evil_sha}  {ragon_asset}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let target_sums_sha = sha256_hex(rewritten_target_sums.as_bytes());
        let rewritten_all_sums = String::from_utf8_lossy(&v2.files[SUMS_ASSET])
            .lines()
            .map(|line| {
                if line.ends_with(&ragon_asset) {
                    format!("{evil_sha}  {ragon_asset}")
                } else if line.ends_with(&sums_asset) {
                    format!("{target_sums_sha}  {sums_asset}")
                } else {
                    line.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";

        v2.files.insert(ragon_asset, evil);
        v2.files
            .insert(sums_asset, rewritten_target_sums.into_bytes());
        v2.files
            .insert(SUMS_ASSET.to_string(), rewritten_all_sums.into_bytes());
        let server = LoopbackReleaseServer::start_single(v2);

        let client = Client::v1();
        let before = client.snapshot();
        let out = client.update(&server.api, &trusted);
        client.assert_untouched(&before, &out);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("failed its signature check"),
            "expected signature check failure, got:\n{stderr}"
        );
    }

    fn release_signed_by_untrusted_key_fails_signature_and_changes_nothing() {
        let (dir, _trusted_key, trusted) = setup_keys();
        let attacker = keygen(dir.path(), "attacker");
        let v2 = signed_release(dir.path(), &attacker, V2, true);
        let server = LoopbackReleaseServer::start_single(v2);

        let client = Client::v1();
        let before = client.snapshot();
        let out = client.update(&server.api, &trusted);
        client.assert_untouched(&before, &out);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("failed its signature check") && stderr.contains("does not trust"),
            "expected untrusted key failure, got:\n{stderr}"
        );
    }

    fn unsigned_release_missing_signature_asset_changes_nothing() {
        let (dir, key, trusted) = setup_keys();
        let mut v2 = signed_release(dir.path(), &key, V2, true);
        v2.files.remove(SIGNATURE_ASSET);
        let server = LoopbackReleaseServer::start_single(v2);

        let client = Client::v1();
        let before = client.snapshot();
        let out = client.update(&server.api, &trusted);
        client.assert_untouched(&before, &out);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&format!("is not signed (it has no {SIGNATURE_ASSET})")),
            "expected missing signature failure, got:\n{stderr}"
        );
    }

    fn tampered_desktop_deb_after_signing_changes_neither_binaries_nor_app() {
        let (dir, key, trusted) = setup_keys();
        let mut v2 = signed_release(dir.path(), &key, V2, true);
        let deb_name = deb_asset_name(V2);
        v2.files
            .insert(deb_name.clone(), b"corrupted-deb-payload".to_vec());
        let server = LoopbackReleaseServer::start_single(v2);

        let client = Client::v1();
        let before = client.snapshot();
        let out = client.update(&server.api, &trusted);
        client.assert_untouched(&before, &out);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&format!(
                "{deb_name} does not match its checksum in {SUMS_ASSET}"
            )),
            "expected .deb checksum failure, got:\n{stderr}"
        );
    }
}

#[cfg(target_os = "linux")]
fn main() {
    linux::entry();
}
