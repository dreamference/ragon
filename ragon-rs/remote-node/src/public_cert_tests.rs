//! The public certificate's tests, on recorded answers only: no lego download, no ACME server, no
//! Cloudflare. The fakes record every call, so the order of the CAA swap and lego's exact command
//! lines are checked.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Scratch {
    root: PathBuf,
    dirs: RemoteDirs,
}

impl Scratch {
    fn new() -> Scratch {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("ragon-remote-public-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let dirs = RemoteDirs::unix(&root);
        // The installer's private folders (on Windows the code refuses to make them itself).
        fs::create_dir_all(&dirs.state).unwrap();
        fs::create_dir_all(&dirs.server).unwrap();
        Scratch { root, dirs }
    }

    fn token(&self) -> PathBuf {
        let path = token_file(&self.dirs, false);
        fs::write(&path, "cf-secret-value\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn zip_with(name: &str, content: &[u8]) -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("LICENSE", options).unwrap();
        writer.write_all(b"licence").unwrap();
        writer.start_file(name, options).unwrap();
        writer.write_all(content).unwrap();
        writer.finish().unwrap();
    }
    buffer.into_inner()
}

fn tar_gz_with(name: &str, content: &[u8]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append_data(&mut header, name, content).unwrap();
    builder.into_inner().unwrap().finish().unwrap()
}

fn pin_for(data: &[u8], zip: bool) -> LegoArchive {
    // A leaked string keeps the test pin's `&'static str` shape.
    let sha: &'static str = Box::leak(hex(&Sha256::digest(data)).into_boxed_str());
    LegoArchive { os: if zip { "windows" } else { "linux" }, arch: "amd64", sha256: sha, member: if zip { "lego.exe" } else { "lego" }, zip }
}

struct FakeFetch {
    data: Vec<u8>,
    asked: Vec<String>,
}

impl Fetch for FakeFetch {
    fn fetch(&mut self, url: &str) -> Result<Vec<u8>, String> {
        self.asked.push(url.to_string());
        Ok(self.data.clone())
    }
}

/// lego as a fake: `accounts register` writes account.json, `run` writes the certificate.
struct FakeLego {
    dirs: RemoteDirs,
    seen: Vec<(Vec<String>, Vec<(String, String)>)>,
    certificate: Vec<u8>,
    fail_run: bool,
}

impl Run for FakeLego {
    fn run(&mut self, argv: &[String], env: &[(String, String)], timeout: Duration) -> RunOutput {
        assert_eq!(timeout, LEGO_TIMEOUT);
        self.seen.push((argv.to_vec(), env.to_vec()));
        let staging = argv.iter().any(|a| a == ACME_STAGING);
        if argv[1] == "accounts" {
            let host = if staging { "acme-staging-v02.api.letsencrypt.org" } else { "acme-v02.api.letsencrypt.org" };
            let path = folder(&self.dirs, staging).join("accounts").join(host).join(ACCOUNT_ID);
            fs::create_dir_all(&path).unwrap();
            fs::write(
                path.join("account.json"),
                r#"{"email":"","registration":{"body":{"status":"valid"},"accountURL":"https://acme-v02.api.letsencrypt.org/acme/acct/42"}}"#,
            )
            .unwrap();
            return RunOutput::default();
        }
        if self.fail_run {
            return RunOutput { code: 1, stdout: String::new(), stderr: "x\nusing token cf-secret-value\nerror: rate limited".into() };
        }
        let (certificate, key) = files(&self.dirs, "remote.example.org", staging);
        fs::create_dir_all(certificate.parent().unwrap()).unwrap();
        fs::write(&certificate, &self.certificate).unwrap();
        fs::write(&key, b"-----BEGIN EC PRIVATE KEY-----\n-----END EC PRIVATE KEY-----\n").unwrap();
        RunOutput::default()
    }
}

/// Cloudflare as a recording: each call takes the next answer.
struct Recorded {
    answers: VecDeque<(u16, &'static str)>,
    seen: Vec<(String, String, Option<String>)>,
}

impl Recorded {
    fn new(answers: &[(u16, &'static str)]) -> Recorded {
        Recorded { answers: answers.iter().copied().collect(), seen: Vec::new() }
    }
}

impl Cloudflare for Recorded {
    fn call(&mut self, method: &str, path: &str, body: Option<&str>) -> (u16, String) {
        self.seen.push((method.into(), path.into(), body.map(str::to_string)));
        let (status, body) = self.answers.pop_front().expect("an answer for every call");
        (status, body.to_string())
    }
}

const ACCOUNT: &str = "https://acme-v02.api.letsencrypt.org/acme/acct/42";

fn wanted_caa_list() -> String {
    format!(
        r#"{{"result":[{{"id":"a","data":{{"flags":0,"tag":"issue","value":"letsencrypt.org; validationmethods=dns-01; accounturi={ACCOUNT}"}}}},{{"id":"b","data":{{"flags":0,"tag":"issuewild","value":";"}}}}],"result_info":{{"page":1,"per_page":100,"count":2,"total_count":2,"total_pages":1}}}}"#
    )
}

#[test]
fn the_pins_are_the_releases() {
    let windows = LegoArchive::for_platform("windows", "x86_64").unwrap();
    assert_eq!(windows.url(), "https://github.com/go-acme/lego/releases/download/v5.5.2/lego_v5.5.2_windows_amd64.zip");
    assert_eq!(windows.sha256, "fc544130a2716329cad73a47b674e3aeea019c4753c3963d259bd45d946bbd34");
    assert_eq!(windows.member, "lego.exe");
    // The Linux pins are remote_settings.py's.
    let linux = LegoArchive::for_platform("linux", "aarch64").unwrap();
    assert_eq!(linux.url(), "https://github.com/go-acme/lego/releases/download/v5.5.2/lego_v5.5.2_linux_arm64.tar.gz");
    assert_eq!(linux.sha256, "15b14ec2ab14fde69cc8396eb0204c5ce4327e31a486953225a6059b26db3e8c");
    assert_eq!(LegoArchive::for_platform("linux", "x86_64").unwrap().sha256, "2a35505089e7772c92e1e9ac144df91151ef2eca8568630db0ff91fca06d9bef");
    assert!(LegoArchive::for_platform("windows", "x86").is_none());
    assert!(LegoArchive::for_platform("macos", "aarch64").is_none());
}

#[test]
fn lego_is_checked_unpacked_and_kept() {
    let scratch = Scratch::new();
    let data = zip_with("lego.exe", b"MZ fake lego");
    let pin = pin_for(&data, true);
    let mut fetch = FakeFetch { data: data.clone(), asked: Vec::new() };
    let binary = lego(&scratch.dirs, &pin, &mut fetch).unwrap();
    assert_eq!(binary, folder(&scratch.dirs, false).join("bin").join("lego-5.5.2.exe"));
    assert_eq!(fs::read(&binary).unwrap(), b"MZ fake lego");
    assert_eq!(fetch.asked, [pin.url()]);
    lego(&scratch.dirs, &pin, &mut fetch).unwrap();
    assert_eq!(fetch.asked.len(), 1, "downloaded once");

    let other = Scratch::new();
    let mut tampered = FakeFetch { data: zip_with("lego.exe", b"something else"), asked: Vec::new() };
    let error = lego(&other.dirs, &pin, &mut tampered).unwrap_err();
    assert!(error.contains("not the pinned"), "{error}");
    assert!(!folder(&other.dirs, false).join("bin").exists(), "nothing written for a wrong archive");

    let empty = zip_with("README.md", b"no binary");
    let mut fetch = FakeFetch { data: empty.clone(), asked: Vec::new() };
    assert!(lego(&other.dirs, &pin_for(&empty, true), &mut fetch).unwrap_err().contains("holds no `lego.exe`"));
}

#[test]
fn the_linux_archive_unpacks_too() {
    let data = tar_gz_with("lego", b"\x7fELF fake");
    assert_eq!(unpack(&data, &pin_for(&data, false)).unwrap(), b"\x7fELF fake");
    let nested = tar_gz_with("dir/lego", b"\x7fELF fake");
    assert!(unpack(&nested, &pin_for(&nested, false)).is_none(), "only the top-level member");
}

#[cfg(unix)]
#[test]
fn lego_is_private_on_unix() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let data = tar_gz_with("lego", b"\x7fELF fake");
    let binary = lego(&scratch.dirs, &pin_for(&data, false), &mut FakeFetch { data, asked: Vec::new() }).unwrap();
    assert_eq!(binary.file_name().unwrap(), "lego-5.5.2");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&binary), 0o700);
    assert_eq!(mode(&folder(&scratch.dirs, false)), 0o700);
}

#[test]
fn lego_gets_the_token_file_never_the_token() {
    let env = lego_env(
        [("PATH", "/usr/bin"), ("CF_API_KEY", "x"), ("cloudflare_email", "y"), ("LEGO_EMAIL", "z"), ("HOME", "/h")]
            .map(|(k, v)| (k.to_string(), v.to_string())),
        Path::new("/h/.config/dreamference/cloudflare-token"),
    );
    let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["PATH", "HOME", "CF_DNS_API_TOKEN_FILE", "LEGO_LOG_FORMAT"]);
    assert_eq!(env[2].1, "/h/.config/dreamference/cloudflare-token");
    assert_eq!(env[3].1, "text");
}

#[test]
fn the_token_file_and_its_checks() {
    let scratch = Scratch::new();
    assert_eq!(token_file(&scratch.dirs, false), scratch.root.join(".config/dreamference/cloudflare-token"));
    let windows = RemoteDirs::windows(Path::new(r"C:\ProgramData\Ragon"));
    assert_eq!(token_file(&windows, true), windows.state.join("cloudflare-token"));
    let path = token_file(&scratch.dirs, false);
    assert!(token(&path).unwrap_err().starts_with("No Cloudflare token"));
    let path = scratch.token();
    assert_eq!(token(&path).unwrap(), "cf-secret-value");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let error = token(&path).unwrap_err();
        assert!(error.contains("may be read by others") && !error.contains("cf-secret"), "{error}");
    }
}

#[test]
fn lego_command_lines_match_the_python() {
    // Token by token, with the paths built here from their parts, so the check holds with the
    // platform's separator (a Windows test binary joins with backslashes).
    let home = Path::new("h");
    let dirs = RemoteDirs::unix(home);
    let binary = Path::new("b").join("lego");
    let state = home.join(".config").join("dreamference").join("remote");
    let text = |path: PathBuf| path.to_string_lossy().into_owned();
    let expected = |command: &[&str], server: &str, path: PathBuf| -> Vec<String> {
        let mut argv = vec![text(binary.clone())];
        argv.extend(command.iter().map(|part| part.to_string()));
        argv.extend(["--accept-tos", "--server", server, "--path"].map(String::from));
        argv.push(text(path));
        argv.extend(["--account-id", "ragon-node", "--key-type", "EC256"].map(String::from));
        argv
    };
    assert_eq!(
        lego_argv(&binary, &["accounts", "register"], &dirs, false, ACCOUNT_ID),
        expected(&["accounts", "register"], "https://acme-v02.api.letsencrypt.org/directory", state.join("acme"))
    );
    assert_eq!(
        lego_argv(&binary, &["run"], &dirs, true, ACCOUNT_ID),
        expected(&["run"], "https://acme-staging-v02.api.letsencrypt.org/directory", state.join("acme-staging"))
    );
    // The node's own layout on Windows takes the same folders under its remote state.
    let windows = RemoteDirs::windows(Path::new("ragon-node"));
    assert_eq!(lego_argv(&binary, &["run"], &windows, false, ACCOUNT_ID)[6], text(windows.state.join("acme")));
}

#[test]
fn the_caa_set_names_only_our_accounts() {
    let set = caa_records(&[ACCOUNT.to_string(), "https://staging/acct/1".into(), ACCOUNT.to_string()]);
    let values: Vec<String> = set.iter().map(|c| format!("{} {} {}", c.flags, c.tag, c.value)).collect();
    assert_eq!(
        values,
        [
            format!("0 issue letsencrypt.org; validationmethods=dns-01; accounturi={ACCOUNT}"),
            "0 issue letsencrypt.org; validationmethods=dns-01; accounturi=https://staging/acct/1".to_string(),
            "0 issuewild ;".to_string(),
        ]
    );
}

/// `ensure_caa` over one listing fails, names the box and asks Cloudflare for nothing but reads.
#[track_caller]
fn stops_before_any_change(listing: String) {
    let listing: &'static str = Box::leak(listing.into_boxed_str());
    // The answers after the listing are there for a change that must not be asked for.
    let yes = (200, r#"{"success":true}"#);
    let mut cloudflare = Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, listing), yes, yes, yes, yes]);
    let result = ensure_caa("remote.example.org", &[ACCOUNT.to_string()], &mut cloudflare);
    let methods: Vec<&str> = cloudflare.seen.iter().map(|(method, _, _)| method.as_str()).collect();
    assert_eq!(methods, ["GET", "GET"], "{listing}");
    let why = result.expect_err(listing);
    assert!(why.contains("remote.example.org") && why.contains("nothing was changed"), "{why}");
}

const STALE: &str = r#"{"id":"old1","data":{"flags":0,"tag":"issue","value":"evil-ca.example"}}"#;

#[test]
fn a_caa_listing_not_known_to_be_whole_ends_it_before_any_change() {
    stops_before_any_change(format!(r#"{{"result":[{STALE}]}}"#));
    stops_before_any_change(format!(r#"{{"success":false,"result":[{STALE}],"result_info":{{"total_count":1}}}}"#));
    for info in [
        "null",
        r#""1 of 1""#,
        "{}",
        r#"{"page":1,"per_page":1,"total_pages":2}"#,
        r#"{"count":1,"per_page":1,"cursor":"next"}"#,
        r#"{"page":1,"per_page":1,"count":1,"total_count":2}"#,
        r#"{"total_count":0}"#,
        r#"{"total_count":"1"}"#,
        r#"{"total_count":true}"#,
        r#"{"total_count":null}"#,
        r#"{"total_count":1,"total_pages":2}"#,
        r#"{"total_count":1,"page":2}"#,
        r#"{"total_count":1,"count":2}"#,
    ] {
        stops_before_any_change(format!(r#"{{"result":[{STALE}],"result_info":{info}}}"#));
    }
}

#[test]
fn a_listed_caa_record_that_cannot_be_read_ends_it_before_any_change() {
    for odd in [
        r#""junk entry""#,
        "null",
        r#"{"id":"odd"}"#,
        r#"{"id":"odd","data":null}"#,
        r#"{"id":"odd","data":"0 issue x"}"#,
        r#"{"id":"odd","data":{"tag":"issue","value":"x"}}"#,
        r#"{"id":"odd","data":{"flags":"0","tag":"issue","value":"x"}}"#,
        r#"{"id":"odd","data":{"flags":1.5,"tag":"issue","value":"x"}}"#,
        r#"{"id":"odd","data":{"flags":256,"tag":"issue","value":"x"}}"#,
        r#"{"id":"odd","data":{"flags":-1,"tag":"issue","value":"x"}}"#,
        r#"{"id":"odd","data":{"flags":0,"value":"x"}}"#,
        r#"{"id":"odd","data":{"flags":0,"tag":"is sue","value":"x"}}"#,
        r#"{"id":"odd","data":{"flags":0,"tag":"issue"}}"#,
        r#"{"id":"odd","data":{"flags":0,"tag":"issue","value":7}}"#,
        r#"{"data":{"flags":0,"tag":"issue","value":"x"}}"#,
        r#"{"id":"","data":{"flags":0,"tag":"issue","value":"x"}}"#,
        r#"{"id":7,"data":{"flags":0,"tag":"issue","value":"x"}}"#,
        r#"{"id":"odd","type":"A","data":{"flags":0,"tag":"issue","value":"x"}}"#,
        r#"{"id":"odd","name":"other.example.org","data":{"flags":0,"tag":"issue","value":"x"}}"#,
    ] {
        stops_before_any_change(format!(r#"{{"result":[{STALE},{odd}],"result_info":{{"total_count":2}}}}"#));
    }
}

/// The certificate's issue ends there too: lego registers the account and is never asked for more.
#[test]
fn obtain_stops_at_a_caa_listing_that_names_more_pages() {
    let scratch = Scratch::new();
    let token_path = scratch.token();
    let data = zip_with("lego.exe", b"MZ fake lego");
    let pin = pin_for(&data, true);
    let mut fetch = FakeFetch { data, asked: Vec::new() };
    let mut run = FakeLego { dirs: scratch.dirs.clone(), seen: Vec::new(), certificate: b"cert".to_vec(), fail_run: false };
    let listing = format!(r#"{{"result":[{STALE}],"result_info":{{"page":1,"per_page":1,"total_pages":2}}}}"#);
    let yes = (200, r#"{"success":true}"#);
    let mut cloudflare = Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, Box::leak(listing.into_boxed_str())), yes, yes, yes]);
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    let result = obtain(&scratch.dirs, "remote.example.org", false, &pin, &token_path, Vec::new(), seams);
    assert!(cloudflare.seen.iter().all(|(method, _, _)| method == "GET"), "{:?}", cloudflare.seen);
    assert!(result.unwrap_err().contains("nothing was changed"));
    assert_eq!(run.seen.len(), 1, "no certificate is asked for");
}

#[test]
fn obtain_registers_swaps_the_caa_and_runs_lego() {
    let scratch = Scratch::new();
    let token_path = scratch.token();
    let data = zip_with("lego.exe", b"MZ fake lego");
    let pin = pin_for(&data, true);
    let mut fetch = FakeFetch { data, asked: Vec::new() };
    let mut run = FakeLego { dirs: scratch.dirs.clone(), seen: Vec::new(), certificate: b"cert".to_vec(), fail_run: false };
    let mut cloudflare = Recorded::new(&[
        (200, r#"{"result":[]}"#),                    // zones?name=remote.example.org
        (200, r#"{"result":[{"id":"zone1"}]}"#),      // zones?name=example.org
        (200, r#"{"result":[{"id":"old1","data":{"flags":0,"tag":"issue","value":"letsencrypt.org"}}],"result_info":{"total_count":1}}"#),
        (200, r#"{"success":true}"#),                 // POST issue
        (200, r#"{"success":true}"#),                 // POST issuewild
        (200, r#"{"success":true}"#),                 // DELETE old1
    ]);
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    obtain(&scratch.dirs, "remote.example.org", false, &pin, &token_path, [("PATH".to_string(), "/usr/bin".to_string())], seams).unwrap();

    let calls: Vec<String> = cloudflare.seen.iter().map(|(m, p, _)| format!("{m} {p}")).collect();
    assert_eq!(
        calls,
        [
            "GET /zones?name=remote.example.org",
            "GET /zones?name=example.org",
            "GET /zones/zone1/dns_records?type=CAA&name=remote.example.org",
            "POST /zones/zone1/dns_records",
            "POST /zones/zone1/dns_records",
            "DELETE /zones/zone1/dns_records/old1",
        ]
    );
    let posted = json::parse(cloudflare.seen[3].2.as_deref().unwrap()).unwrap();
    assert_eq!(posted.get("type").and_then(Value::as_str), Some("CAA"));
    assert_eq!(posted.get("ttl").and_then(Value::as_u64), Some(300));
    assert_eq!(
        posted.get("data").and_then(|d| d.get("value")).and_then(Value::as_str),
        Some(format!("letsencrypt.org; validationmethods=dns-01; accounturi={ACCOUNT}").as_str())
    );

    assert_eq!(run.seen.len(), 2);
    assert_eq!(&run.seen[0].0[1..3], ["accounts", "register"]);
    let lego_run = run.seen[1].0.join(" ");
    assert!(lego_run.contains(" run --dns cloudflare --domains remote.example.org --renew-days 30 --no-random-sleep --accept-tos"), "{lego_run}");
    let env = &run.seen[1].1;
    assert!(env.contains(&("CF_DNS_API_TOKEN_FILE".to_string(), token_path.to_string_lossy().into_owned())));
    assert!(!env.iter().any(|(_, v)| v.contains("cf-secret-value")), "the token is never in lego's environment");
    assert!(!run.seen.iter().flat_map(|(argv, _)| argv).any(|a| a.contains("cf-secret-value")), "nor on its command line");

    // A second run: the account is kept, the CAA set is already exact.
    let mut cloudflare = Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, Box::leak(wanted_caa_list().into_boxed_str()))]);
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    obtain(&scratch.dirs, "remote.example.org", false, &pin, &token_path, Vec::new(), seams).unwrap();
    assert_eq!(cloudflare.seen.len(), 2, "no write when the CAA set is exact");
    assert_eq!(run.seen.len(), 3, "no second registration");
    assert_eq!(fetch.asked.len(), 1);
}

#[test]
fn an_account_record_that_cannot_be_used_registers_nothing_and_leaves_the_caa_set() {
    for (staging, host) in [(false, "acme-v02.api.letsencrypt.org"), (true, "acme-staging-v02.api.letsencrypt.org")] {
        let scratch = Scratch::new();
        let token_path = scratch.token();
        let data = zip_with("lego.exe", b"MZ fake lego");
        let pin = pin_for(&data, true);
        let account = folder(&scratch.dirs, staging).join("accounts").join(host).join(ACCOUNT_ID).join("account.json");
        fs::create_dir_all(account.parent().unwrap()).unwrap();
        let bad: [&[u8]; 6] = [
            br#"{"registration":{"accountURL":"https://acme"#,
            b"",
            b"[]",
            &[0xff, 0xfe],
            br#"{"registration":{}}"#,
            br#"{"registration":{"accountURL":"https://acme-v02.api.letsencrypt.org/acme/acct/42"},"x":NaN}"#,
        ];
        for bytes in bad {
            fs::write(&account, bytes).unwrap();
            let mut fetch = FakeFetch { data: data.clone(), asked: Vec::new() };
            let mut run = FakeLego { dirs: scratch.dirs.clone(), seen: Vec::new(), certificate: b"cert".to_vec(), fail_run: false };
            // Answers enough for a run that goes on: what is asked is judged below.
            let mut cloudflare = Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, r#"{"result":[]}"#), (200, r#"{"success":true}"#), (200, r#"{"success":true}"#)]);
            let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
            // The certificate is the production one: a broken staging account matters for the CAA set.
            let result = obtain(&scratch.dirs, "remote.example.org", false, &pin, &token_path, Vec::new(), seams);
            assert!(run.seen.is_empty(), "lego ran: {:?}", run.seen);
            assert!(cloudflare.seen.is_empty(), "the CAA set was touched: {:?}", cloudflare.seen);
            let why = result.unwrap_err();
            assert!(why.contains(&account.display().to_string()), "{why}");
            assert_eq!(fs::read(&account).unwrap(), bytes, "left as it was");
        }
    }
}

#[test]
fn obtain_stops_without_a_token_or_on_a_refusal() {
    let scratch = Scratch::new();
    let data = zip_with("lego.exe", b"MZ");
    let pin = pin_for(&data, true);
    let mut fetch = FakeFetch { data, asked: Vec::new() };
    let mut run = FakeLego { dirs: scratch.dirs.clone(), seen: Vec::new(), certificate: Vec::new(), fail_run: true };
    let mut cloudflare = Recorded::new(&[]);
    let missing = token_file(&scratch.dirs, false);
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    assert!(obtain(&scratch.dirs, "remote.example.org", false, &pin, &missing, Vec::new(), seams).is_err());
    assert!(fetch.asked.is_empty() && run.seen.is_empty(), "nothing runs without a token");

    let token_path = scratch.token();
    let mut cloudflare = Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, r#"{"result":[],"result_info":{"total_count":0}}"#), (403, r#"{"errors":[{"message":"forbidden"}]}"#)]);
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    let error = obtain(&scratch.dirs, "remote.example.org", false, &pin, &token_path, Vec::new(), seams).unwrap_err();
    assert!(error.contains("refused a CAA record") && error.contains("forbidden"), "{error}");
    assert_eq!(run.seen.len(), 1, "lego run never starts without the CAA set");

    let mut cloudflare = Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, Box::leak(wanted_caa_list().into_boxed_str()))]);
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    let error = obtain(&scratch.dirs, "remote.example.org", false, &pin, &token_path, Vec::new(), seams).unwrap_err();
    assert!(error.contains("rate limited"), "{error}");
    assert!(!error.contains("cf-secret-value") && !error.contains("token"), "lines naming the token are dropped: {error}");

    let mut cloudflare = Recorded::new(&[(200, r#"{"result":[]}"#), (200, r#"{"result":[]}"#)]);
    let error = zone_id("remote.example.org", &mut cloudflare);
    assert!(error.is_none());
}

struct FakePlane {
    running: bool,
    restarts: usize,
    /// How many of the next restarts fail (the service manager refuses or times out).
    fail_restarts: usize,
    served: VecDeque<Option<Vec<u8>>>,
}

impl ControlPlane for FakePlane {
    fn running(&mut self) -> bool {
        self.running
    }
    fn restart(&mut self) -> bool {
        self.restarts += 1;
        if self.fail_restarts > 0 {
            self.fail_restarts -= 1;
            return false;
        }
        true
    }
    fn served_der(&mut self, server_name: &str) -> Option<Vec<u8>> {
        assert_eq!(server_name, "remote.example.org");
        self.served.pop_front().unwrap_or(None)
    }
}

fn leaf_pem(scratch: &Scratch, label: &str) -> Vec<u8> {
    crate::ca::ensure(&scratch.dirs, &["remote.example.org", "relay.example.org"]).unwrap();
    let (certificate, _) = crate::ca::issue(&scratch.dirs, label, &["remote.example.org"]).unwrap();
    fs::read(certificate).unwrap()
}

#[test]
fn serve_restarts_and_waits_for_the_new_certificate() {
    let scratch = Scratch::new();
    let new = leaf_pem(&scratch, "a");
    let old = leaf_pem(&scratch, "b");
    let der = |pem: &[u8]| pem_der(pem, "CERTIFICATE").unwrap();

    let mut stopped = FakePlane { running: false, restarts: 0, fail_restarts: 0, served: VecDeque::new() };
    serve(&scratch.dirs, "remote.example.org", &new, b"key", &mut stopped, Duration::ZERO, Duration::ZERO).unwrap();
    assert_eq!(stopped.restarts, 0, "a stopped control plane reads the files at its next start");
    assert_eq!(fs::read(scratch.dirs.server_certificate()).unwrap(), new);
    assert_eq!(fs::read(scratch.dirs.server_key()).unwrap(), b"key");

    let mut plane = FakePlane { running: true, restarts: 0, fail_restarts: 0, served: [None, Some(der(&old)), Some(der(&new))].into_iter().collect() };
    serve(&scratch.dirs, "remote.example.org", &new, b"key", &mut plane, Duration::from_secs(5), Duration::ZERO).unwrap();
    assert_eq!(plane.restarts, 1);
    assert!(plane.served.is_empty(), "it waited until the new one was served");

    let mut stuck = FakePlane { running: true, restarts: 0, fail_restarts: 0, served: VecDeque::new() };
    let error = serve(&scratch.dirs, "remote.example.org", &new, b"key", &mut stuck, Duration::ZERO, Duration::ZERO).unwrap_err();
    assert!(error.contains("did not come back"), "{error}");
}

#[cfg(unix)]
#[test]
fn the_served_key_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let mut stopped = FakePlane { running: false, restarts: 0, fail_restarts: 0, served: VecDeque::new() };
    serve(&scratch.dirs, "remote.example.org", b"c", b"k", &mut stopped, Duration::ZERO, Duration::ZERO).unwrap();
    assert_eq!(fs::metadata(scratch.dirs.server_key()).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&scratch.dirs.server).unwrap().permissions().mode() & 0o777, 0o700);
}

#[test]
fn due_describe_and_fingerprint() {
    let scratch = Scratch::new();
    let pem = leaf_pem(&scratch, "control-plane");
    let (lego_certificate, _) = files(&scratch.dirs, "remote.example.org", false);
    assert!(!due(&scratch.dirs, "remote.example.org") || !lego_certificate.exists());
    fs::create_dir_all(lego_certificate.parent().unwrap()).unwrap();
    fs::write(&lego_certificate, &pem).unwrap();
    fs::write(lego_certificate.with_extension("key"), b"k").unwrap();
    assert!(due(&scratch.dirs, "remote.example.org"), "lego holds one the control plane does not serve");
    let mut stopped = FakePlane { running: false, restarts: 0, fail_restarts: 0, served: VecDeque::new() };
    serve(&scratch.dirs, "remote.example.org", &pem, b"k", &mut stopped, Duration::ZERO, Duration::ZERO).unwrap();
    assert!(!due(&scratch.dirs, "remote.example.org"));

    let described = describe(&lego_certificate, SystemTime::now()).unwrap();
    assert_eq!(described.issuer, "Ragon Ragon node CA");
    assert!(described.days == 824 || described.days == 825, "{described:?}");
    let der = pem_der(&pem, "CERTIFICATE").unwrap();
    assert_eq!(fingerprint(&pem), fingerprint(&der));
    assert_eq!(fingerprint(&pem).unwrap().len(), 64);
    assert!(fingerprint(b"-----BEGIN CERTIFICATE-----\n!!\n-----END CERTIFICATE-----\n").is_none());
}

#[test]
fn renewal_serves_only_a_new_certificate() {
    let scratch = Scratch::new();
    let token_path = scratch.token();
    let pem = leaf_pem(&scratch, "control-plane");
    let data = zip_with("lego.exe", b"MZ");
    let pin = pin_for(&data, true);
    let mut fetch = FakeFetch { data, asked: Vec::new() };
    let mut run = FakeLego { dirs: scratch.dirs.clone(), seen: Vec::new(), certificate: pem.clone(), fail_run: false };
    let answers = || Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, Box::leak(wanted_caa_list().into_boxed_str()))]);
    let der = pem_der(&pem, "CERTIFICATE").unwrap();
    let mut plane = FakePlane { running: true, restarts: 0, fail_restarts: 0, served: [Some(der.clone()), Some(der)].into_iter().collect() };

    let mut cloudflare = answers();
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    let first = renew_control_plane(&scratch.dirs, "remote.example.org", &pin, &token_path, Vec::new(), seams, &mut plane).unwrap();
    assert_eq!(first, Renewal::Renewed);
    assert_eq!(plane.restarts, 1);

    let mut cloudflare = answers();
    let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
    let second = renew_control_plane(&scratch.dirs, "remote.example.org", &pin, &token_path, Vec::new(), seams, &mut plane).unwrap();
    assert!(matches!(second, Renewal::NotDue(Some(824 | 825))), "{second:?}");
    assert_eq!(plane.restarts, 1, "no restart when nothing changed");
}

/// Tracker #6205: a reload that failed under an older version left no marker, and files that match.
#[test]
fn a_live_certificate_that_is_not_the_one_on_disk_is_reloaded_without_a_marker() {
    let scratch = Scratch::new();
    let token_path = scratch.token();
    let (pem, old) = (leaf_pem(&scratch, "control-plane"), leaf_pem(&scratch, "old"));
    let der = |pem: &[u8]| pem_der(pem, "CERTIFICATE").unwrap();
    let data = zip_with("lego.exe", b"MZ");
    let pin = pin_for(&data, true);
    let mut fetch = FakeFetch { data, asked: Vec::new() };
    let mut run = FakeLego { dirs: scratch.dirs.clone(), seen: Vec::new(), certificate: pem.clone(), fail_run: false };
    let mut renew = |plane: &mut FakePlane| {
        let mut cloudflare = Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, Box::leak(wanted_caa_list().into_boxed_str()))]);
        let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
        renew_control_plane(&scratch.dirs, "remote.example.org", &pin, &token_path, Vec::new(), seams, plane).unwrap()
    };
    let mut stopped = FakePlane { running: false, restarts: 0, fail_restarts: 0, served: VecDeque::new() };
    assert_eq!(renew(&mut stopped), Renewal::Renewed);
    assert!(!due(&scratch.dirs, "remote.example.org"), "both files match and there is no marker");
    assert!(matches!(renew(&mut stopped), Renewal::NotDue(_)), "one that is stopped reads the files when it starts");

    let mut plane = FakePlane { running: true, restarts: 0, fail_restarts: 0, served: [Some(der(&old)), Some(der(&pem))].into_iter().collect() };
    assert_eq!(renew(&mut plane), Renewal::Renewed);
    assert_eq!(plane.restarts, 1);
    plane.served.push_back(Some(der(&pem)));
    assert!(matches!(renew(&mut plane), Renewal::NotDue(_)));
    assert_eq!(plane.restarts, 1, "no restart once it presents the certificate");
}

#[test]
fn a_failed_reload_stays_due_until_the_live_certificate_matches() {
    let scratch = Scratch::new();
    let token_path = scratch.token();
    let pem = leaf_pem(&scratch, "control-plane");
    let der = pem_der(&pem, "CERTIFICATE").unwrap();
    let data = zip_with("lego.exe", b"MZ");
    let pin = pin_for(&data, true);
    let mut fetch = FakeFetch { data, asked: Vec::new() };
    let mut run = FakeLego { dirs: scratch.dirs.clone(), seen: Vec::new(), certificate: pem.clone(), fail_run: false };
    let answers = || Recorded::new(&[(200, r#"{"result":[{"id":"zone1"}]}"#), (200, Box::leak(wanted_caa_list().into_boxed_str()))]);
    let mut renew = |plane: &mut FakePlane| {
        let mut cloudflare = answers();
        let seams = Seams { fetch: &mut fetch, run: &mut run, cloudflare: &mut cloudflare };
        renew_control_plane(&scratch.dirs, "remote.example.org", &pin, &token_path, Vec::new(), seams, plane)
    };

    // The restart fails after both files are in place; the files do not change before the next run.
    let mut plane = FakePlane { running: true, restarts: 0, fail_restarts: 1, served: VecDeque::new() };
    let error = renew(&mut plane).unwrap_err();
    assert!(error.contains("did not restart"), "{error}");
    let served = fs::read(scratch.dirs.server_certificate()).unwrap();
    assert_eq!(served, pem, "the files were published before the restart failed");
    assert!(due(&scratch.dirs, "remote.example.org"), "the reload is still pending");

    // A reload that restarts but still serves the old leaf past the wait (the same serve a renewal
    // runs, with no wait here instead of RELOAD_WAIT) leaves it pending too.
    let key = fs::read(scratch.dirs.server_key()).unwrap();
    let error = serve(&scratch.dirs, "remote.example.org", &pem, &key, &mut plane, Duration::ZERO, Duration::ZERO).unwrap_err();
    assert!(error.contains("did not come back"), "{error}");
    assert_eq!(plane.restarts, 2);
    assert_eq!(fs::read(scratch.dirs.server_certificate()).unwrap(), served, "same files");
    assert!(due(&scratch.dirs, "remote.example.org"), "pending until the live leaf matches");

    // Then the service presents the new leaf: renewed, and nothing is pending any more.
    plane.served.extend([Some(der.clone()), Some(der)]);
    assert_eq!(renew(&mut plane).unwrap(), Renewal::Renewed);
    assert_eq!(plane.restarts, 3);
    assert!(!due(&scratch.dirs, "remote.example.org"));
    assert!(matches!(renew(&mut plane).unwrap(), Renewal::NotDue(Some(824 | 825))));
    assert_eq!(plane.restarts, 3, "no restart once the live certificate is the new one");
    let mut left: Vec<_> = fs::read_dir(&scratch.dirs.server).unwrap().map(|e| e.unwrap().file_name()).collect();
    left.sort();
    assert_eq!(left, ["tls.crt", "tls.key"], "no marker or staged file left");
}

#[test]
fn tail_drops_token_lines() {
    let output = RunOutput { code: 1, stdout: "ignored".into(), stderr: "a\nb\nCF token abc\nc".into() };
    assert_eq!(tail(&output), "b | c");
}

#[cfg(unix)]
#[test]
fn system_run_gives_exactly_the_environment_and_a_deadline() {
    let argv = |script: &str| vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()];
    let env = vec![("ONLY".to_string(), "this".to_string())];
    let output = SystemRun.run(&argv("echo \"$ONLY ${HOME:-none}\"; echo err >&2; exit 3"), &env, Duration::from_secs(10));
    assert_eq!(output, RunOutput { code: 3, stdout: "this none\n".into(), stderr: "err\n".into() });
    let started = Instant::now();
    let output = SystemRun.run(&argv("exec sleep 30"), &env, Duration::from_millis(300));
    assert_eq!(output.code, 127);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(SystemRun.run(&["/nonexistent/lego".to_string()], &env, Duration::from_secs(1)).code, 127);
}

#[test]
fn an_interrupted_install_is_due_again_and_completed_by_the_next() {
    let scratch = Scratch::new();
    let name = "remote.example.org";
    let pem = leaf_pem(&scratch, "control-plane");
    let (lego_certificate, lego_key) = files(&scratch.dirs, name, false);
    fs::create_dir_all(lego_certificate.parent().unwrap()).unwrap();
    fs::write(&lego_certificate, &pem).unwrap();
    fs::write(&lego_key, b"new key").unwrap();
    let mut stopped = FakePlane { running: false, restarts: 0, fail_restarts: 0, served: VecDeque::new() };
    serve(&scratch.dirs, name, b"old certificate", b"old key", &mut stopped, Duration::ZERO, Duration::ZERO).unwrap();
    // The certificate cannot replace the served one (a non-empty folder stands in for a file the
    // control plane holds open on Windows): the key moved, the certificate did not.
    let (served_certificate, served_key) = served_files(&scratch.dirs);
    fs::remove_file(&served_certificate).unwrap();
    fs::create_dir(&served_certificate).unwrap();
    fs::write(served_certificate.join("held"), b"x").unwrap();
    let error = install(&scratch.dirs, name, &mut stopped).unwrap_err();
    assert!(error.contains("installs the certificate again"), "{error}");
    assert_eq!(fs::read(&served_key).unwrap(), b"new key");
    fs::remove_dir_all(&served_certificate).unwrap();
    fs::write(&served_certificate, b"old certificate").unwrap();
    assert!(due(&scratch.dirs, name), "a served pair that is not lego's is due");
    // A served certificate that is lego's beside a key that is not: due as well.
    fs::write(&served_certificate, &pem).unwrap();
    fs::write(&served_key, b"old key").unwrap();
    assert!(due(&scratch.dirs, name));
    install(&scratch.dirs, name, &mut stopped).unwrap();
    assert!(!due(&scratch.dirs, name));
    let mut left: Vec<_> = fs::read_dir(&scratch.dirs.server).unwrap().map(|e| e.unwrap().file_name()).collect();
    left.sort();
    assert_eq!(left, ["tls.crt", "tls.key"], "no staged file left");
}

#[test]
fn on_windows_lego_and_the_served_pair_need_the_installers_folders() {
    // The Windows rule of ca::private_folder (the provisioned root is never created here) as
    // lego's and serve's folders use it; on Unix both folders are made as on Linux.
    let scratch = Scratch::new();
    let mut stopped = FakePlane { running: false, restarts: 0, fail_restarts: 0, served: VecDeque::new() };
    fs::remove_dir_all(&scratch.dirs.state).unwrap();
    let result = serve(&scratch.dirs, "remote.example.org", b"c", b"k", &mut stopped, Duration::ZERO, Duration::ZERO);
    if cfg!(windows) {
        assert!(result.unwrap_err().contains("install"));
        assert!(!scratch.dirs.server.exists());
    } else {
        result.unwrap();
    }
}

#[cfg(unix)]
#[test]
fn system_run_does_not_wait_for_a_process_left_holding_the_pipes() {
    let argv = vec!["/bin/sh".to_string(), "-c".to_string(), "echo done; sleep 30 & exit 0".to_string()];
    let started = Instant::now();
    let output = SystemRun.run(&argv, &[], Duration::from_secs(60));
    assert_eq!(output.code, 0);
    assert_eq!(output.stdout, "done\n");
    assert!(started.elapsed() < Duration::from_secs(15), "waited {:?}", started.elapsed());
}
