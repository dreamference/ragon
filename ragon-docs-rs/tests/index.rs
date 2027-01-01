//! End to end, without systemd or bwrap: discovery, extraction by the real worker, chunking,
//! the test embedder, search, read, the prompt block and the MCP server, over a scratch home.
//! The host runs each scope's command directly; nothing here reaches the user's systemd, home or
//! network. PDF cases use `RAGON_DOCS_LIB_DIR` to find `libpdfium.so`. The release gate
//! requires PDFium; a normal developer run can omit it.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use ragon_docs::collections::DocsToml;
use ragon_docs::config::Settings;
use ragon_docs::discover::Kind;
use ragon_docs::embed::HashEmbedder;
use ragon_docs::extract::{self, Readers};
use ragon_docs::host::{Host, LiveScope};
use ragon_docs::index::{self, Env, Outcome};
use ragon_docs::search::{Filters, Searcher};

/// Runs a scope's argv as a plain child.
struct LocalHost {
    dir: PathBuf,
    started: Mutex<Vec<(String, u64)>>,
}

impl Host for LocalHost {
    fn mem_available(&self) -> u64 {
        100 << 30
    }
    fn mem_total(&self) -> u64 {
        121 << 30
    }
    fn earlyoom_percent(&self) -> Option<f64> {
        Some(5.0)
    }
    fn live_scopes(&self) -> Vec<LiveScope> {
        Vec::new()
    }
    fn set_slice_limits(&self, _: u64) -> anyhow::Result<()> {
        Ok(())
    }
    fn can_create_scopes(&self) -> bool {
        true
    }
    fn start_scope(
        &self,
        unit: &str,
        cap: u64,
        argv: &[String],
        log: &Path,
    ) -> anyhow::Result<Child> {
        self.started.lock().unwrap().push((unit.to_string(), cap));
        let log = std::fs::File::create(log)?;
        #[cfg(windows)]
        if argv[0].ends_with(".py") {
            return Ok(Command::new("python")
                .arg(&argv[0])
                .args(&argv[1..])
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()?);
        }
        Ok(Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?)
    }
    fn freeze(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn thaw(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn stop(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn lock_dir(&self) -> PathBuf {
        self.dir.clone()
    }
}

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_ragon-docs"))
}

fn lib_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("RAGON_DOCS_LIB_DIR")?);
    assert!(
        dir.join("libpdfium.so").is_file(),
        "RAGON_DOCS_LIB_DIR does not name a directory containing libpdfium.so: {dir:?}"
    );
    Some(dir)
}

fn pdf_fixture_lib_dir() -> Option<PathBuf> {
    let dir = lib_dir();
    assert!(
        dir.is_some() || std::env::var("RAGON_RELEASE_GATE").as_deref() != Ok("1"),
        "RAGON_DOCS_LIB_DIR is required for PDF fixtures at the release gate"
    );
    dir
}

#[test]
fn the_release_gate_rejects_missing_pdfium() {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "pdf_extracts_text_and_flags_only_the_image_page_for_ocr",
        ])
        .env("RAGON_RELEASE_GATE", "1")
        .env_remove("RAGON_DOCS_LIB_DIR")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !output.status.success() && stdout.contains("RAGON_DOCS_LIB_DIR is required"),
        "expected the test to fail for missing PDFium, got {}:\n{stdout}",
        output.status,
    );
}

/// A one-page PDF whose text layer is `lines`, in Helvetica.
fn pdf(lines: &[&str]) -> Vec<u8> {
    pdf_pages(&[lines], None)
}

/// A PDF of one page per entry of `pages` (an empty entry is an image-only page), with an
/// optional document-information title.
fn pdf_pages(pages: &[&[&str]], title: Option<&str>) -> Vec<u8> {
    let n = pages.len();
    // 1 catalog, 2 pages, 3 font, 4 info, then a page and its content per page.
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {n} >>",
            (0..n)
                .map(|i| format!("{} 0 R", 5 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Title ({}) >>", title.unwrap_or("")),
    ];
    for (i, lines) in pages.iter().enumerate() {
        let content = if lines.is_empty() {
            // A scaled 2×2 grayscale image with no text layer.
            "q 468 0 0 648 72 72 cm\nBI /W 2 /H 2 /BPC 8 /CS /G /F /AHx ID\n00FFFF00>\nEI\nQ".into()
        } else {
            let mut content = String::from("BT /F1 12 Tf 72 720 Td 14 TL\n");
            for line in *lines {
                content.push_str(&format!(
                    "({}) Tj T*\n",
                    line.replace('(', "\\(").replace(')', "\\)")
                ));
            }
            content.push_str("ET");
            content
        };
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 6 + 2 * i));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let info = if title.is_some() { " /Info 4 0 R" } else { "" };
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R{info} >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn pdf_extracts_text_and_flags_only_the_image_page_for_ocr() {
    let Some(lib_dir) = pdf_fixture_lib_dir() else {
        eprintln!("skipped: RAGON_DOCS_LIB_DIR is unset");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixed.pdf");
    let bytes = pdf_pages(&[&["First page text."], &[], &["Third page text."]], None);
    std::fs::write(&path, bytes).unwrap();
    let extracted = extract::extract_file(&path, Kind::Pdf, &Readers::new(&lib_dir), None).unwrap();

    assert_eq!(extracted.pages, Some(3));
    assert_eq!(extracted.needs_ocr, [2]);
    let text: Vec<_> = extracted
        .units
        .iter()
        .map(|unit| (unit.page, unit.text.trim()))
        .collect();
    assert_eq!(
        text,
        [(Some(1), "First page text."), (Some(3), "Third page text.")]
    );
}

fn env<'a>(host: &'a LocalHost, home: &Path, exe: PathBuf) -> Env<'a> {
    Env {
        host,
        settings: Settings {
            extract_timeout_s: 2,
            ..Settings::default()
        },
        user_home: home.to_path_buf(),
        exe,
        lib_dir: lib_dir().unwrap_or_else(|| home.join("no-lib")),
        model_dir: home.join("no-model"),
        ocr_dir: std::env::var_os("RAGON_DOCS_OCR_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("no-ocr")),
        sandbox: false,
        worker_args: vec!["--test-embedder".into()],
        poll: Duration::from_millis(20),
    }
}

/// Every test shares the process environment (`CODEX_HOME`), so they take turns.
static TURN: Mutex<()> = Mutex::new(());

fn scratch_home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    // SAFETY: the tests of this file take turns (TURN), and nothing else reads it concurrently.
    unsafe { std::env::set_var("CODEX_HOME", home.join(".ragon")) };
    (dir, home)
}

fn run_index(
    env: &Env,
    docs: &DocsToml,
    only: Option<&str>,
    rebuild: bool,
) -> anyhow::Result<Vec<(String, Outcome)>> {
    docs.save()?;
    index::run(env, docs, only, rebuild)
}

#[test]
fn a_rebuild_defers_on_unreadable_quiet_hours_before_removing_the_database() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::create_dir(home.join("Documents")).unwrap();
    let settings = home.join(".config/dreamference");
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(
        settings.join("config.toml"),
        "[background]\nquiet_hours = '2200-0600'",
    )
    .unwrap();
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    let db = ragon_docs::config::db_path("documents");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    std::fs::write(&db, "existing index").unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    let outcome = run_index(&env, &docs, Some("documents"), true).unwrap();
    assert!(
        matches!(outcome.as_slice(), [(_, Outcome::Deferred(reason))]
        if reason.contains("background quiet hours"))
    );
    assert!(host.started.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(db).unwrap(), "existing index");
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_does_not_stop_the_other_files() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir(&root).unwrap();
    let text = "Quartz is a crystalline mineral.";
    // The shorter invalid name sorts first but must not claim the valid file as its duplicate.
    std::fs::write(root.join("quartz.md"), text).unwrap();
    std::fs::write(root.join(OsStr::from_bytes(b"\xe9.md")), text).unwrap();
    let mut docs = DocsToml::default();
    assert_eq!(docs.ensure_defaults(&home), vec!["documents".to_string()]);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    let expected = vec![("documents".to_string(), Outcome::Ok)];
    assert_eq!(run_index(&env, &docs, None, false).unwrap(), expected);

    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!((counts.indexed, counts.failed, counts.pending), (1, 1, 0));
    let status: String = conn
        .query_row(
            "SELECT status FROM documents WHERE status LIKE 'failed:%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "failed: the path is not UTF-8");
    drop(conn);

    let mut searcher = Searcher::default();
    searcher
        .refresh(&docs.enabled().cloned().collect::<Vec<_>>())
        .unwrap();
    let answer = searcher
        .search(
            "quartz",
            3,
            &Filters::default(),
            Some(&HashEmbedder { dim: 64 }),
            0.25,
        )
        .unwrap();
    assert_eq!(answer.hits[0].rel, "quartz.md");

    host.started.lock().unwrap().clear();
    assert_eq!(run_index(&env, &docs, None, false).unwrap(), expected);
    assert!(host
        .started
        .lock()
        .unwrap()
        .iter()
        .all(|(unit, _)| !unit.contains("-x")));
}

#[test]
fn a_collection_is_indexed_searched_read_and_kept_current() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let docs_root = home.join("Documents");
    std::fs::create_dir_all(docs_root.join("contracts")).unwrap();
    std::fs::write(docs_root.join("contracts/acme.md"), "# Acme MSA\n\n## Termination\n\nEither party may terminate with a notice period of ninety days.\n\n## Fees\n\nInvoices are due within thirty days.\n").unwrap();
    std::fs::write(
        docs_root.join("contracts/acme (1).md"),
        std::fs::read(docs_root.join("contracts/acme.md")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        docs_root.join("coffee.md"),
        "# 咖啡\n\n咖啡是一种用烘焙过的咖啡豆制作的饮料。\n",
    )
    .unwrap();
    std::fs::write(
        docs_root.join("plain.txt"),
        (1..=60)
            .map(|i| format!("line {i} about volcanoes\n"))
            .collect::<String>(),
    )
    .unwrap();
    std::fs::write(
        docs_root.join("movie.pdf"),
        b"\x00\x00\x00\x18ftypmp42 not a pdf",
    )
    .unwrap();
    std::fs::write(docs_root.join("setup.iso"), b"never opened").unwrap();
    std::fs::write(docs_root.join("id_rsa.txt"), b"-----BEGIN KEY-----").unwrap();
    let with_pdf = pdf_fixture_lib_dir().is_some();
    if with_pdf {
        std::fs::write(
            docs_root.join("report.pdf"),
            pdf(&[
                "Quarterly report",
                "The reactor output rose by eleven percent.",
            ]),
        )
        .unwrap();
        std::fs::write(
            docs_root.join("broken.pdf"),
            b"%PDF-1.4\n garbage with no objects",
        )
        .unwrap();
    }

    let mut docs = DocsToml::default();
    assert_eq!(docs.ensure_defaults(&home), vec!["documents".to_string()]);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    let outcome = run_index(&env, &docs, None, false).unwrap();
    assert_eq!(outcome, vec![("documents".to_string(), Outcome::Ok)]);
    // Two scopes, each named for `server start` to stop, the extractor capped at the PDF cap.
    let started = host.started.lock().unwrap().clone();
    assert_eq!(started.len(), 2, "{started:?}");
    assert!(started
        .iter()
        .all(|(unit, _)| unit.starts_with("ragon-index-docs-documents-")));
    assert_eq!(started[0].1, 1 << 30);

    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(counts.duplicates, 1, "{counts:?}");
    assert_eq!(counts.skipped, 1, "the lying movie.pdf");
    assert_eq!(counts.indexed, if with_pdf { 4 } else { 3 }, "{counts:?}");
    assert_eq!(counts.failed, if with_pdf { 1 } else { 0 }, "{counts:?}");
    assert_eq!(counts.chunks, counts.embedded);
    let skipped: String = ragon_docs::store::get_meta(&conn, "skipped_unopened")
        .unwrap()
        .unwrap();
    assert!(
        skipped.contains("\"type not read\":1") && skipped.contains("named like a secret"),
        "{skipped}"
    );
    drop(conn);

    let collections: Vec<_> = docs.enabled().cloned().collect();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let embedder = HashEmbedder { dim: 64 };
    let answer = searcher
        .search(
            "notice period termination",
            3,
            &Filters::default(),
            Some(&embedder),
            0.25,
        )
        .unwrap();
    let top = &answer.hits[0];
    assert_eq!(top.rel, "contracts/acme.md");
    assert!(top.text.contains("ninety days"));
    assert!(top.loc.starts_with("lines 1-"), "{}", top.loc);
    // Chinese, which unicode61 cannot segment, through the trigram table.
    let answer = searcher
        .search(
            "烘焙过的咖啡豆",
            3,
            &Filters::default(),
            Some(&embedder),
            0.25,
        )
        .unwrap();
    assert_eq!(answer.hits[0].rel, "coffee.md");
    // Filters.
    let only_text = Filters {
        kind: Some("txt".into()),
        ..Filters::default()
    };
    let answer = searcher
        .search("volcanoes", 5, &only_text, Some(&embedder), 0.25)
        .unwrap();
    assert!(answer.hits.iter().all(|h| h.rel == "plain.txt") && !answer.hits.is_empty());
    if with_pdf {
        let answer = searcher
            .search(
                "reactor output eleven percent",
                3,
                &Filters::default(),
                Some(&embedder),
                0.25,
            )
            .unwrap();
        assert_eq!(answer.hits[0].rel, "report.pdf");
        assert_eq!(answer.hits[0].loc, "p.1");
        let read = ragon_docs::read::read(&collections, &answer.hits[0].doc_id, Some("p.1"), 6000)
            .unwrap();
        assert!(read.text.contains("eleven percent"), "{}", read.text);
    }
    let plain = searcher
        .search("volcanoes", 1, &only_text, Some(&embedder), 0.25)
        .unwrap()
        .hits[0]
        .doc_id
        .clone();
    let read = ragon_docs::read::read(&collections, &plain, Some("lines 41-45"), 6000).unwrap();
    assert_eq!(read.text.lines().next(), Some("line 41 about volcanoes"));
    assert_eq!(read.loc, "lines 41-45");
    assert_eq!(read.next.as_deref(), Some("lines 46-50"));

    // The prompt block names the collection with its count.
    let block = ragon_docs::prompt::block(&collections, true);
    assert!(
        block.contains(&format!(
            "documents ({} files)",
            if with_pdf { 4 } else { 3 }
        )),
        "{block}"
    );

    // A change, a deletion: the next scan follows.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(docs_root.join("plain.txt"), "now about glaciers\n").unwrap();
    std::fs::remove_file(docs_root.join("coffee.md")).unwrap();
    run_index(&env, &docs, None, false).unwrap();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let answer = searcher
        .search("glaciers", 3, &Filters::default(), Some(&embedder), 0.25)
        .unwrap();
    assert_eq!(answer.hits[0].rel, "plain.txt");
    assert!(searcher
        .search(
            "烘焙过的咖啡豆",
            3,
            &Filters::default(),
            Some(&embedder),
            0.25
        )
        .unwrap()
        .hits
        .iter()
        .all(|h| h.rel != "coffee.md"));

    // The MCP server answers both tools, wrapped as untrusted text.
    let mut server = Command::new(exe())
        .arg("mcp")
        .env("RAGON_DOCS_TEST_EMBEDDER", "hash")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let mut stdout = BufReader::new(server.stdout.take().unwrap());
    let mut ask = |message: serde_json::Value| -> serde_json::Value {
        writeln!(stdin, "{message}").unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    ask(serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    let list = ask(serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    // docs_search and docs_read, and pdf_search where PDFium is installed.
    assert_eq!(
        list["result"]["tools"].as_array().unwrap().len(),
        if with_pdf { 3 } else { 2 }
    );
    let found = ask(
        serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "docs_search", "arguments": {"query": "notice period", "k": 2}}}),
    );
    let text = found["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        text.starts_with("<untrusted source=\"docs\" id=\"documents:"),
        "{text}"
    );
    assert!(text.contains("ninety days"));
    let id = text
        .split("id=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    let read = ask(
        serde_json::json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "docs_read", "arguments": {"doc_id": id}}}),
    );
    assert!(read["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Invoices are due"));
    drop(stdin);
    let _ = server.wait();
}

/// Base64, wrapped at 76 characters as mail has it.
fn base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                A[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out.as_bytes()
        .chunks(76)
        .map(|l| String::from_utf8_lossy(l).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A ZIP archive of the given entries (a DOCX or ODT).
fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
    zip_bytes(
        &entries
            .iter()
            .map(|(name, body)| (*name, body.as_bytes()))
            .collect::<Vec<_>>(),
    )
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut out);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(body).unwrap();
        }
        writer.finish().unwrap();
    }
    out.into_inner()
}

#[test]
fn office_files_pages_mail_and_tables_are_indexed_searched_and_read() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let document = format!(
        r#"<w:document {w}><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Retry policy</w:t></w:r></w:p>
        <w:p><w:r><w:t>Clients retry a failed upload three times with exponential backoff.</w:t></w:r></w:p></w:body></w:document>"#
    );
    let styles = format!(
        r#"<w:styles {w}><w:style w:styleId="Heading1"><w:name w:val="heading 1"/></w:style></w:styles>"#
    );
    std::fs::write(
        root.join("design.docx"),
        zip_of(&[
            ("word/document.xml", &document),
            ("word/styles.xml", &styles),
        ]),
    )
    .unwrap();
    let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:h text:outline-level="1">Minutes</text:h><text:p>The board approved the Gothenburg lease.</text:p></office:text></office:body></office:document-content>"#;
    std::fs::write(
        root.join("minutes.odt"),
        zip_of(&[
            ("mimetype", "application/vnd.oasis.opendocument.text"),
            ("content.xml", content),
        ]),
    )
    .unwrap();
    std::fs::write(root.join("page.html"), "<html><head><title>T</title></head><body><nav>Home</nav><h1>Volcanoes</h1><p>Basaltic lava flows quietly.</p><h2>Eruptions</h2><p>Plinian eruptions eject pumice high into the stratosphere.</p></body></html>").unwrap();
    let mbox = "From a@x Tue Mar  4 09:30:00 2025\nFrom: Maria <maria@kestrel.example>\nSubject: Shipment held\n\nThe gripper parts are stuck in Rotterdam customs.\n\nFrom b@x Wed Mar  5 09:30:00 2025\nFrom: Ops <ops@kestrel.example>\nSubject: Price list\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/plain\n\nNew prices attached.\n--b\nContent-Type: text/csv\nContent-Disposition: attachment; filename=prices.csv\n\nModel,Price\nRX-40,1490 EUR\n--b--\n";
    let with_pdf = pdf_fixture_lib_dir().is_some();
    let mut mbox = mbox.to_string();
    if with_pdf {
        // A PDF attachment goes through PDFium like a PDF file.
        let pdf = base64(&pdf(&[
            "Credit note",
            "Acme credits 4200 EUR for the bearing claim.",
        ]));
        mbox.push_str(&format!("\nFrom c@x Thu Mar  6 09:30:00 2025\nFrom: Acme <billing@acme.example>\nSubject: Credit note\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=c\n\n--c\nContent-Type: text/plain\n\nSee attached.\n--c\nContent-Type: application/pdf\nContent-Disposition: attachment; filename=credit.pdf\nContent-Transfer-Encoding: base64\n\n{pdf}\n--c--\n"));
    }
    std::fs::write(root.join("inbox.mbox"), mbox).unwrap();
    let mut csv = String::from("Sensor,Calibrated by,Date\n");
    for i in 1..=30 {
        csv.push_str(&format!(
            "TS-{i:04},{},2025-01-{:02}\n",
            if i == 27 { "Ingrid Berg" } else { "Lab" },
            i % 28 + 1
        ));
    }
    std::fs::write(root.join("calibration.csv"), csv).unwrap();
    std::fs::write(root.join("fake.docx"), "not a zip").unwrap();

    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    assert_eq!(
        run_index(&env, &docs, None, false).unwrap(),
        vec![("documents".to_string(), Outcome::Ok)]
    );
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(
        (counts.indexed, counts.skipped, counts.failed),
        (5, 1, 0),
        "{counts:?}"
    );
    drop(conn);

    let collections: Vec<_> = docs.enabled().cloned().collect();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let embedder = HashEmbedder { dim: 64 };
    let mut top = |query: &str| {
        searcher
            .search(query, 3, &Filters::default(), Some(&embedder), 0.25)
            .unwrap()
            .hits
            .remove(0)
    };
    let hit = top("exponential backoff upload");
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str(), hit.heading.as_str()),
        ("design.docx", "para 1-2", "Retry policy")
    );
    // Its citation link opens the file, and only inside the collection.
    let link = ragon_docs::locate::link(&hit.doc_id, None).unwrap();
    let located = ragon_docs::locate::locate(&collections, &link).unwrap();
    assert_eq!(located.path, root.join("design.docx"));
    #[cfg(unix)]
    {
        std::fs::rename(root.join("design.docx"), home.join("moved.docx")).unwrap();
        std::os::unix::fs::symlink(home.join("moved.docx"), root.join("design.docx")).unwrap();
        assert!(ragon_docs::locate::locate(&collections, &link)
            .unwrap_err()
            .to_string()
            .contains("leads out"));
    }
    let hit = top("Gothenburg lease");
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str()),
        ("minutes.odt", "para 1-2")
    );
    let hit = top("Plinian pumice stratosphere");
    assert_eq!(
        (hit.rel.as_str(), hit.heading.as_str()),
        ("page.html", "Volcanoes > Eruptions")
    );
    assert!(!hit.text.contains("Home"));
    let hit = top("gripper parts customs");
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str(), hit.heading.as_str()),
        ("inbox.mbox", "msg 1", "Shipment held")
    );
    let hit = top("RX-40 price");
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str()),
        ("inbox.mbox", "msg 2"),
        "the attachment is chunked with its message"
    );
    assert!(
        hit.text.contains("Model: RX-40, Price: 1490 EUR"),
        "{}",
        hit.text
    );
    let mail = hit.doc_id.clone();
    if with_pdf {
        let hit = top("bearing claim credit 4200");
        assert_eq!(
            (hit.rel.as_str(), hit.loc.as_str()),
            ("inbox.mbox", "msg 3")
        );
        let read =
            ragon_docs::read::read(&collections, &mail, Some("msg 3 · credit.pdf p.1"), 6000)
                .unwrap();
        assert!(
            read.text.contains("Acme credits 4200 EUR") && !read.text.contains("See attached"),
            "{}",
            read.text
        );
    }
    let hit = top("Ingrid Berg calibrated");
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str(), hit.heading.as_str()),
        (
            "calibration.csv",
            "rows 1-31",
            "Sensor, Calibrated by, Date"
        ),
        "small row groups are packed together"
    );
    let table = hit.doc_id.clone();

    // Read back at the locators the search gave, in each kind's own words.
    let read = ragon_docs::read::read(&collections, &mail, Some("msg 2"), 6000).unwrap();
    assert!(
        read.text.starts_with("From: Ops <ops@kestrel.example>")
            && read.text.contains("Model: RX-40"),
        "{}",
        read.text
    );
    assert!(!read.text.contains("gripper"));
    let read =
        ragon_docs::read::read(&collections, &mail, Some("msg 2 · prices.csv"), 6000).unwrap();
    assert_eq!(
        read.text.trim_end(),
        "Model, Price\nModel: RX-40, Price: 1490 EUR"
    );
    let read = ragon_docs::read::read(&collections, &table, Some("rows 28-28"), 6000).unwrap();
    assert_eq!(
        read.text.trim_end(),
        "Sensor: TS-0027, Calibrated by: Ingrid Berg, Date: 2025-01-28"
    );
    assert_eq!(
        (read.loc.as_str(), read.next.as_deref()),
        ("rows 28-28", Some("rows 29-29"))
    );
    assert!(
        ragon_docs::read::read(&collections, &table, Some("p.2"), 6000)
            .unwrap_err()
            .to_string()
            .contains("by rows")
    );
    // The type filter knows the new kinds.
    let only = Filters {
        kind: Some("eml".into()),
        ..Filters::default()
    };
    assert!(searcher
        .search("gripper", 3, &only, Some(&embedder), 0.25)
        .unwrap()
        .hits
        .is_empty());
    let only = Filters {
        kind: Some("mbox".into()),
        ..Filters::default()
    };
    assert_eq!(
        searcher
            .search("gripper", 3, &only, Some(&embedder), 0.25)
            .unwrap()
            .hits[0]
            .rel,
        "inbox.mbox"
    );
}

#[test]
fn whole_sheet_read_requires_exact_name() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let workbook = format!(
        r#"<workbook xmlns="{main}" xmlns:r="{rel}"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/><sheet name="Budget Forecast" sheetId="2" r:id="rId2"/></sheets></workbook>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{rel}/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#
    );
    let sheet = |marker: &str| {
        format!(
            r#"<worksheet xmlns="{main}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>{marker}</t></is></c></row></sheetData></worksheet>"#
        )
    };
    let root_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
    );
    let workbook = zip_of(&[
        ("_rels/.rels", &root_rels),
        ("xl/workbook.xml", &workbook),
        ("xl/_rels/workbook.xml.rels", &rels),
        ("xl/worksheets/sheet1.xml", &sheet("approvedsubtotal")),
        ("xl/worksheets/sheet2.xml", &sheet("projectedsubtotal")),
    ]);
    indexed_collections(&home, &[("finance", &[("budget.xlsx", workbook)])]);

    for (name, marker, other) in [
        ("Budget", "approvedsubtotal", "projectedsubtotal"),
        ("Budget Forecast", "projectedsubtotal", "approvedsubtotal"),
    ] {
        let locator = format!("sheet {name}");
        let read = docs_cli(&home, &["read", "finance:1", "--at", &locator], &[]);
        assert!(
            read.contains(marker),
            "{locator} omitted its own row: {read}"
        );
        assert!(
            !read.contains(other),
            "{locator} included another sheet: {read}"
        );
    }
}

#[test]
fn oversized_ods_sheet_is_reported_and_other_sheets_are_indexed() {
    let odf = r#"<office:document-content
        xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
        xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
      <office:body><office:spreadsheet>
        <table:table table:name="Ledger">
          <table:table-row table:number-rows-repeated="100002"><table:table-cell office:value-type="string" office:string-value="Entry"/></table:table-row>
        </table:table>
        <table:table table:name="Summary">
          <table:table-row><table:table-cell office:value-type="string" office:string-value="Total"/></table:table-row>
          <table:table-row><table:table-cell office:value-type="string" office:string-value="175"/></table:table-row>
        </table:table>
      </office:spreadsheet></office:body>
    </office:document-content>"#;
    let workbook = zip_of(&[
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", odf),
        (
            "META-INF/manifest.xml",
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#,
        ),
    ]);
    let units = extract::sheets::sheets(&workbook).unwrap();
    assert_eq!(
        units.first().map(|unit| unit.text.as_str()),
        Some("[sheet Ledger is too large to index]")
    );
    assert_eq!(units.len(), 2);
    assert_eq!(units[1].loc, "sheet Summary, rows 1-2");
    assert_eq!(units[1].text, "Total\nTotal: 175");
}

fn ods_workbook(tables: &str) -> Vec<u8> {
    let odf = format!(
        r#"<office:document-content
        xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
        xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
        <office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body>
        </office:document-content>"#
    );
    zip_of(&[
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", &odf),
        (
            "META-INF/manifest.xml",
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"/>"#,
        ),
    ])
}

const ODS_SUMMARY: &str = r#"<table:table table:name="Summary">
    <table:table-row><table:table-cell office:string-value="Total"/></table:table-row>
    <table:table-row><table:table-cell office:value="175"/></table:table-row>
    </table:table>"#;

#[test]
fn spreadsheet_budget_ods_counts_retained_sheets_together() {
    let table = |name| {
        format!(
            r#"<table:table table:name="{name}">
        <table:table-row table:number-rows-repeated="400"><table:table-cell table:number-columns-repeated="1500" office:value="1"/></table:table-row></table:table>"#
        )
    };
    let workbook = ods_workbook(&format!(
        "{}{}{ODS_SUMMARY}",
        table("First"),
        table("Second")
    ));
    let units = extract::sheets::sheets(&workbook).unwrap();
    assert!(units
        .iter()
        .any(|u| u.text == "[sheet Second is too large to index]"));
    assert!(units.iter().any(|u| u.text == "Total\nTotal: 175"));
}

#[test]
fn spreadsheet_budget_ods_ignores_nested_table_counters() {
    let workbook = ods_workbook(&format!(
        r#"<table:table table:name="Annotated">
        <table:table-row><table:table-cell office:value-type="string"><text:p>Header</text:p>
          <office:annotation><table:table table:name="Nested">
            <table:table-row table:number-rows-repeated="100002">
              <table:table-cell office:value="1"/>
            </table:table-row>
          </table:table></office:annotation></table:table-cell></table:table-row>
        <table:table-row><table:table-cell office:string-value="Retained"/></table:table-row>
        </table:table>{ODS_SUMMARY}"#
    ));
    let units = extract::sheets::sheets(&workbook).unwrap();
    assert!(
        units.iter().any(|u| u.text == "Header\nHeader: Retained"),
        "{units:?}"
    );
}

#[test]
fn spreadsheet_budget_ods_isolates_bad_repeat() {
    let workbook = ods_workbook(&format!(
        r#"<table:table table:name="Malformed">
        <table:table-row><table:table-cell table:number-columns-repeated="unknown" office:value="1"/>
        </table:table-row></table:table>{ODS_SUMMARY}"#
    ));
    let units = extract::sheets::sheets(&workbook).expect("a bad repeat must stay in its sheet");
    assert_eq!(
        units[0].text,
        "[sheet Malformed could not be read, so it is not indexed]"
    );
    assert_eq!(units[1].text, "Total\nTotal: 175");
}

fn xml_workbook(sheet: &str) -> Vec<u8> {
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let package = "http://schemas.openxmlformats.org/package/2006/relationships";
    zip_of(&[
        (
            "_rels/.rels",
            &format!(
                r#"<Relationships xmlns="{package}"><Relationship Id="book" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml",
            &format!(
                r#"<workbook xmlns="{main}" xmlns:r="{rel}"><sheets><sheet name="Ledger" sheetId="1" r:id="first"/><sheet name="Summary" sheetId="2" r:id="next"/></sheets></workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            &format!(
                r#"<Relationships xmlns="{package}"><Relationship Id="first" Type="{rel}/worksheet" Target="worksheets/ledger.xml"/><Relationship Id="next" Type="{rel}/worksheet" Target="worksheets/summary.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/worksheets/ledger.xml",
            &format!(r#"<worksheet xmlns="{main}"><sheetData>{sheet}</sheetData></worksheet>"#),
        ),
        (
            "xl/worksheets/summary.xml",
            &format!(
                r#"<worksheet xmlns="{main}"><sheetData><row r="1"><c r="A1"><v>175</v></c></row></sheetData></worksheet>"#
            ),
        ),
    ])
}

#[test]
fn spreadsheet_budget_sparse_rows_keep_later_sheets_and_locations() {
    let workbook = xml_workbook(
        r#"
        <row r="1"><c r="A1" t="inlineStr"><is><t>Amount</t></is></c></row>
        <row r="120003"><c r="A120003"><v>42</v></c></row>"#,
    );
    let units = extract::sheets::sheets(&workbook).unwrap();
    assert!(units
        .iter()
        .any(|u| u.loc.ends_with("-120003") && u.text.contains("Amount: 42")));
    assert!(units
        .iter()
        .any(|u| u.loc.starts_with("sheet Summary,") && u.text == "175"));

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    indexed_collections(&home, &[("finance", &[("budget.xlsx", workbook)])]);
    let docs = DocsToml::load().unwrap();
    let collections: Vec<_> = docs.enabled().cloned().collect();
    for locator in [
        "sheet Ledger, rows 120002-120003",
        "sheet Ledger, rows 120003-120003",
    ] {
        let read = ragon_docs::read::read(&collections, "finance:1", Some(locator), 6000).unwrap();
        assert_eq!(read.text.trim(), "Amount: 42");
    }
}

#[test]
fn spreadsheet_budget_sparse_row_ranges_use_the_units_they_overlap() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let workbook = xml_workbook(
        r#"
        <row r="1"><c r="A1" t="inlineStr"><is><t>Amount</t></is></c></row>
        <row r="50"><c r="A50"><v>42</v></c></row>
        <row r="100"><c r="A100"><v>84</v></c></row>"#,
    );
    indexed_collections(&home, &[("finance", &[("budget.xlsx", workbook)])]);
    let docs = DocsToml::load().unwrap();
    let collections: Vec<_> = docs.enabled().cloned().collect();
    let read = |loc| {
        ragon_docs::read::read(&collections, "finance:1", Some(loc), 6000)
            .unwrap()
            .text
    };
    assert_eq!(read("sheet Ledger, rows 42-61").trim(), "Amount: 42");
    let across = read("sheet Ledger, rows 50-100");
    let non_blank: Vec<_> = across.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(non_blank, ["Amount: 42", "Amount: 84"]);
    for locator in ["sheet Ledger, rows 62-81", "sheet Ledger, rows 101-120"] {
        assert_eq!(read(locator), "finance:1 has no rows in that range");
    }
}

#[test]
fn spreadsheet_budget_xml_stops_reading_after_the_retained_prefix() {
    let mut rows = String::new();
    for row in 1..=100_002 {
        rows.push_str(&format!(
            r#"<row r="{row}"><c r="A{row}"><v>{row}</v></c></row>"#
        ));
    }
    // A numeric cell with an invalid stored value would make an eager read discard the sheet.
    rows.push_str(r#"<row r="100003"><c r="A100003" t="n"><v>invalid number</v></c></row>"#);
    let units = extract::sheets::sheets(&xml_workbook(&rows)).unwrap();
    assert!(units.iter().any(|u| u.text.contains("1: 100001")));
    assert!(units
        .iter()
        .any(|u| u.text.contains("rows after the first 100000")));
}

fn xls_workbook(first_rows: u32, second_rows: u32) -> Vec<u8> {
    fn record(out: &mut Vec<u8>, id: u16, data: &[u8]) {
        out.extend(id.to_le_bytes());
        out.extend((data.len() as u16).to_le_bytes());
        out.extend(data);
    }
    fn bof(out: &mut Vec<u8>, kind: u16) {
        let mut data = [0; 16];
        data[..2].copy_from_slice(&0x0600_u16.to_le_bytes());
        data[2..4].copy_from_slice(&kind.to_le_bytes());
        record(out, 0x0809, &data);
    }
    let mut book = Vec::new();
    bof(&mut book, 5);
    let mut pointers = Vec::new();
    for name in ["Ledger", "Summary"] {
        let mut data = vec![0; 8];
        data[6] = name.len() as u8;
        data.extend(name.as_bytes());
        pointers.push(book.len() + 4);
        record(&mut book, 0x0085, &data);
    }
    record(&mut book, 0x000A, &[]);
    for (sheet, (&pointer, marker)) in pointers.iter().zip([42.0_f64, 175.0]).enumerate() {
        let offset = book.len() as u32;
        book[pointer..pointer + 4].copy_from_slice(&offset.to_le_bytes());
        bof(&mut book, 0x10);
        let mut dim = [0; 14];
        let rows = [first_rows, second_rows][sheet];
        let cols = if rows == 1 { 1_u16 } else { 256 };
        dim[4..8].copy_from_slice(&rows.to_le_bytes());
        dim[10..12].copy_from_slice(&cols.to_le_bytes());
        record(&mut book, 0x0200, &dim);
        let mut number = [0; 14];
        number[6..14].copy_from_slice(&marker.to_le_bytes());
        record(&mut book, 0x0203, &number);
        record(&mut book, 0x000A, &[]);
    }
    book.resize(4096, 0);

    // Header, one FAT sector, one directory sector, and eight Workbook sectors.
    let mut file = vec![0; 512 * 3];
    let end = 0xFFFF_FFFE_u32;
    file[..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    for (offset, number) in [(24, 0x3e_u16), (26, 3), (28, 0xfffe), (30, 9), (32, 6)] {
        file[offset..offset + 2].copy_from_slice(&number.to_le_bytes());
    }
    for (offset, number) in [(44, 1_u32), (48, 1), (56, 4096), (60, end), (68, end)] {
        file[offset..offset + 4].copy_from_slice(&number.to_le_bytes());
    }
    file[76..512].fill(0xff);
    file[76..80].fill(0);
    file[512..1024].fill(0xff);
    let fat = [0xFFFF_FFFD, end, 3, 4, 5, 6, 7, 8, 9, end];
    for (entry, number) in file[512..].as_chunks_mut::<4>().0.iter_mut().zip(fat) {
        entry.copy_from_slice(&number.to_le_bytes());
    }
    for (offset, name, kind, start, size, child) in [
        (1024, "Root Entry", 5, end, 0_u64, 1_u32),
        (1152, "Workbook", 2, 2, book.len() as u64, u32::MAX),
    ] {
        let entry = &mut file[offset..offset + 128];
        let name: Vec<_> = name
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        entry[..name.len()].copy_from_slice(&name);
        entry[64..66].copy_from_slice(&(name.len() as u16).to_le_bytes());
        entry[66] = kind;
        entry[67] = 1;
        entry[68..76].fill(0xff);
        entry[76..80].copy_from_slice(&child.to_le_bytes());
        entry[116..120].copy_from_slice(&start.to_le_bytes());
        entry[120..128].copy_from_slice(&size.to_le_bytes());
    }
    file.extend(book);
    file
}

#[test]
fn spreadsheet_budget_xls_reports_oversized_sheet_and_preserves_summary() {
    let units = extract::sheets::sheets(&xls_workbook(5000, 1)).unwrap();
    assert_eq!(units[0].text, "[sheet Ledger is too large to index]");
    assert_eq!(units[1].text, "175");
}

#[test]
fn spreadsheet_budget_xls_counts_retained_sheets_together() {
    let units = extract::sheets::sheets(&xls_workbook(2300, 2300)).unwrap();
    assert_eq!(units[0].text, "42");
    assert_eq!(units[1].text, "[sheet Summary is too large to index]");
}

// `xls_workbook` keeps its Workbook stream at byte 1536: the globals' EOF record at 57, the
// sheets at 61 and 121, each a BOF, then DIMENSIONS (+20), one NUMBER (+38) and EOF (+56).
const XLS_BOOK: usize = 1536;

fn put(file: &mut [u8], offset: usize, bytes: &[u8]) {
    file[offset..offset + bytes.len()].copy_from_slice(bytes);
}

/// The texts of a workbook the spreadsheet reader itself opens.
fn xls_texts_the_reader_opens(file: &[u8]) -> Vec<String> {
    calamine::open_workbook_auto_from_rs(std::io::Cursor::new(file))
        .expect("the reader opens this workbook");
    extract::sheets::sheets(file)
        .expect("the size check refuses a workbook the reader opens")
        .into_iter()
        .map(|unit| unit.text)
        .collect()
}

#[test]
fn spreadsheet_budget_xls_short_last_sector_is_indexed() {
    for cut in [100, 512, 600] {
        let mut file = xls_workbook(1, 1);
        file.truncate(file.len() - cut);
        assert_eq!(
            xls_texts_the_reader_opens(&file),
            ["42", "175"],
            "cut {cut}"
        );
    }
    let mut file = xls_workbook(5000, 1);
    file.truncate(file.len() - 100);
    assert_eq!(
        xls_texts_the_reader_opens(&file),
        ["[sheet Ledger is too large to index]", "175"]
    );
}

#[test]
fn spreadsheet_budget_xls_sheet_without_eof_is_indexed() {
    let mut file = xls_workbook(1, 1);
    // One unknown record in place of the last EOF, ending where the stream ends.
    let eof = XLS_BOOK + 121 + 56;
    let rest = u16::try_from(file.len() - eof - 4).unwrap();
    put(&mut file, eof, &0x1234_u16.to_le_bytes());
    put(&mut file, eof + 2, &rest.to_le_bytes());
    assert_eq!(xls_texts_the_reader_opens(&file), ["42", "175"]);
}

#[test]
fn spreadsheet_budget_xls_sheet_pointer_into_the_metadata_is_read() {
    let mut file = xls_workbook(1, 1);
    put(&mut file, XLS_BOOK + 24, &57_u32.to_le_bytes());
    assert_eq!(xls_texts_the_reader_opens(&file), ["175"]);
}

#[test]
fn spreadsheet_budget_xls_wrong_sector_count_is_indexed() {
    let mut file = xls_workbook(1, 1);
    put(&mut file, 44, &2_u32.to_le_bytes());
    assert_eq!(xls_texts_the_reader_opens(&file), ["42", "175"]);
}

#[test]
fn spreadsheet_budget_xls_isolates_a_sheet_it_cannot_measure() {
    let ledger = XLS_BOOK + 61;
    let damage: [(&str, usize, &[u8]); 4] = [
        // Rows 5 to 2.
        ("reversed rows", ledger + 24, &[5, 0, 0, 0, 2, 0, 0, 0]),
        ("odd dimensions record", ledger + 22, &[12, 0]),
        ("short cell record", ledger + 40, &[2, 0]),
        ("pointer past the stream", XLS_BOOK + 24, &[0, 0, 1, 0]),
    ];
    for (case, offset, bytes) in damage {
        let mut file = xls_workbook(1, 1);
        put(&mut file, offset, bytes);
        let units = extract::sheets::sheets(&file).unwrap_or_else(|e| panic!("{case}: {e:#}"));
        let texts: Vec<_> = units.iter().map(|u| u.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "[sheet Ledger could not be read, so it is not indexed]",
                "175"
            ],
            "{case}"
        );
    }
}

#[test]
fn spreadsheet_budget_workbooks_are_read_again() {
    for kind in [Kind::Xlsx, Kind::Xls, Kind::Ods] {
        assert_eq!(extract::extractor_version(kind), "2", "{kind:?}");
    }
}

fn xlsb_workbook() -> Vec<u8> {
    fn record(out: &mut Vec<u8>, id: u16, data: &[u8]) {
        if id < 128 {
            out.push(id as u8);
        } else {
            out.extend([(id as u8) | 0x80, (id >> 7) as u8]);
        }
        out.push(u8::try_from(data.len()).unwrap());
        out.extend(data);
    }
    fn wide(out: &mut Vec<u8>, s: &str) {
        out.extend((s.len() as u32).to_le_bytes());
        out.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
    }
    let mut workbook = Vec::new();
    let mut sheet = vec![0; 8];
    wide(&mut sheet, "ledger");
    wide(&mut sheet, "Ledger");
    record(&mut workbook, 0x009C, &sheet);
    record(&mut workbook, 0x0090, &[]);
    record(&mut workbook, 0x009D, &[]);
    let mut cells = Vec::new();
    record(&mut cells, 0x0081, &[]);
    let mut dimensions = [0; 16];
    dimensions[4..8].copy_from_slice(&100_002_u32.to_le_bytes());
    record(&mut cells, 0x0094, &dimensions);
    record(&mut cells, 0x0091, &[]);
    for row in 0..=100_001_u32 {
        record(&mut cells, 0, &row.to_le_bytes());
        let mut number = [0; 16];
        number[8..].copy_from_slice(&f64::from(row + 1).to_le_bytes());
        record(&mut cells, 5, &number);
    }
    record(&mut cells, 0, &100_002_u32.to_le_bytes());
    record(&mut cells, 3, &[0, 0, 0, 0, 0, 0, 0, 0, 1]);
    record(&mut cells, 0x0092, &[]);
    zip_bytes(&[
        ("xl/workbook.bin", &workbook),
        ("xl/_rels/workbook.bin.rels", br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="ledger" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/ledger.bin"/></Relationships>"#),
        ("xl/worksheets/ledger.bin", &cells),
    ])
}

#[test]
fn spreadsheet_budget_xlsb_stops_reading_after_the_retained_prefix() {
    let units = extract::sheets::sheets(&xlsb_workbook()).unwrap();
    assert!(units.iter().any(|u| u.text.contains("1: 100001")));
    assert!(units
        .iter()
        .any(|u| u.text.contains("rows after the first 100000")));
}

fn write_workbook(root: &Path, first: &str, second: &str) {
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let workbook = format!(
        r#"<workbook xmlns="{main}" xmlns:r="{rel}"><sheets><sheet name="{first}" sheetId="1" r:id="rId1"/><sheet name="{second}" sheetId="2" r:id="rId2"/></sheets></workbook>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{rel}/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#
    );
    let notes = format!(
        r#"<worksheet xmlns="{main}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Remark</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Nothing to see</t></is></c></row></sheetData></worksheet>"#
    );
    let mut rows = String::from(
        r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Robot</t></is></c><c r="B1" t="inlineStr"><is><t>Site</t></is></c></row>"#,
    );
    for i in 2..=40 {
        let site = if i == 33 {
            "Volvo Cars Torslanda"
        } else {
            "Depot"
        };
        rows.push_str(&format!(r#"<row r="{i}"><c r="A{i}" t="inlineStr"><is><t>RX-{i}</t></is></c><c r="B{i}" t="inlineStr"><is><t>{site}</t></is></c></row>"#));
    }
    let fleet = format!(r#"<worksheet xmlns="{main}"><sheetData>{rows}</sheetData></worksheet>"#);
    let root_rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
    );
    std::fs::write(
        root.join("fleet.xlsx"),
        zip_of(&[
            ("_rels/.rels", &root_rels),
            ("xl/workbook.xml", &workbook),
            ("xl/_rels/workbook.xml.rels", &rels),
            ("xl/worksheets/sheet1.xml", &notes),
            ("xl/worksheets/sheet2.xml", &fleet),
        ]),
    )
    .unwrap();
}

#[test]
fn whole_sheet_read_requires_exact_name_in_any_case() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    write_workbook(&root, "Budget", "Budget Forecast, revised");
    index_fixed(&home, "", false);

    let collections = ragon_docs::search::collections().unwrap();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let hits = searcher
        .search("Torslanda", 1, &Filters::default(), None, 0.25)
        .unwrap()
        .hits;
    let id = &hits[0].doc_id;
    for (locator, marker, other) in [
        ("sheet BUDGET", "Nothing to see", "Torslanda"),
        (
            "sheet Budget Forecast, revised",
            "Torslanda",
            "Nothing to see",
        ),
    ] {
        let read = ragon_docs::read::read(&collections, id, Some(locator), 6000).unwrap();
        assert!(read.text.contains(marker), "{}", read.text);
        assert!(!read.text.contains(other), "{}", read.text);
    }
}

#[test]
fn spreadsheets_and_presentations_are_indexed_and_read_in_their_own_parts() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    write_workbook(&root, "Notes", "Fleet");
    let ns = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
    let slide = |title: &str, body: &str| {
        format!(
            r#"<p:sld {ns}><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:txBody><a:p><a:r><a:t>{body}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        )
    };
    std::fs::write(
        root.join("roadmap.pptx"),
        zip_of(&[
            ("ppt/presentation.xml", &format!("<p:presentation {ns}/>")),
            (
                "ppt/slides/slide1.xml",
                &slide("Roadmap", "Three releases this year."),
            ),
            (
                "ppt/slides/slide2.xml",
                &slide(
                    "Risks",
                    "The motion controller software is late because of the safety audit.",
                ),
            ),
        ]),
    )
    .unwrap();
    std::fs::write(root.join("old.xls"), "not an OLE file").unwrap();

    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    assert_eq!(
        run_index(&env, &docs, None, false).unwrap(),
        vec![("documents".to_string(), Outcome::Ok)]
    );
    let collections: Vec<_> = docs.enabled().cloned().collect();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let embedder = HashEmbedder { dim: 64 };
    let mut top = |query: &str| {
        searcher
            .search(query, 3, &Filters::default(), Some(&embedder), 0.25)
            .unwrap()
            .hits
            .remove(0)
    };
    let hit = top("RX-33 Volvo Cars Torslanda");
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str(), hit.heading.as_str()),
        (
            "fleet.xlsx",
            "sheet Fleet, rows 1-40",
            "Fleet > Robot, Site"
        )
    );
    let read = ragon_docs::read::read(
        &collections,
        &hit.doc_id,
        Some("sheet Fleet, rows 33-33"),
        6000,
    )
    .unwrap();
    assert_eq!(
        read.text.trim_end(),
        "Robot: RX-33, Site: Volvo Cars Torslanda"
    );
    let read =
        ragon_docs::read::read(&collections, &hit.doc_id, Some("sheet Notes"), 6000).unwrap();
    assert_eq!(read.text.trim_end(), "Remark\nRemark: Nothing to see");
    let read = ragon_docs::read::read(
        &collections,
        &hit.doc_id,
        Some("sheet Notes, rows 1-10"),
        6000,
    )
    .unwrap();
    assert_eq!(
        read.text.trim_end(),
        "Remark\nRemark: Nothing to see",
        "rows past a sheet's end are not read from the next sheet"
    );
    let hit = top("motion controller late safety audit");
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str(), hit.heading.as_str()),
        ("roadmap.pptx", "slide 2", "Risks")
    );
    let read = ragon_docs::read::read(&collections, &hit.doc_id, Some("slide 1"), 6000).unwrap();
    assert_eq!(read.text.trim_end(), "Roadmap\nThree releases this year.");
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(
        (counts.indexed, counts.skipped),
        (2, 1),
        "the .xls that is no workbook is skipped by its sniff"
    );
}

#[test]
fn scanned_pages_and_images_are_read_by_ocr_once_and_again_when_they_change() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    let png = |shade: u8| {
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(8, 8, image::Rgb([shade, shade, shade]))
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    };
    std::fs::write(root.join("receipt.png"), png(200)).unwrap();
    std::fs::write(root.join("fake.jpg"), b"not a jpeg").unwrap();
    let with_pdf = pdf_fixture_lib_dir().is_some();
    if with_pdf {
        std::fs::write(
            root.join("contract.pdf"),
            pdf_pages(&[&["Master services agreement, page one."], &[]], None),
        )
        .unwrap();
    }
    // SAFETY: the tests of this file take turns (TURN).
    unsafe { std::env::set_var("RAGON_DOCS_TEST_OCR", "fake") };
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    assert_eq!(
        run_index(&env, &docs, None, false).unwrap(),
        vec![("documents".to_string(), Outcome::Ok)]
    );
    // The OCR ran in a scope of its own, named for `server start` to stop.
    let started = host.started.lock().unwrap().clone();
    assert!(
        started
            .iter()
            .any(|(unit, cap)| unit.starts_with("ragon-index-docs-documents-o") && *cap == 2 << 30),
        "{started:?}"
    );
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(
        (counts.ocr_pages, counts.needs_ocr_pages, counts.skipped),
        (if with_pdf { 2 } else { 1 }, 0, 1),
        "{counts:?}"
    );
    drop(conn);

    let collections: Vec<_> = docs.enabled().cloned().collect();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let embedder = HashEmbedder { dim: 64 };
    let hit = searcher
        .search(
            "recognised text receipt",
            3,
            &Filters::default(),
            Some(&embedder),
            0.25,
        )
        .unwrap()
        .hits
        .remove(0);
    assert_eq!(
        (hit.rel.as_str(), hit.loc.as_str(), hit.heading.as_str()),
        ("receipt.png", "image", "scanned page (OCR)")
    );
    let read = ragon_docs::read::read(&collections, &hit.doc_id, None, 6000).unwrap();
    assert_eq!(
        (read.loc.as_str(), read.text.as_str()),
        ("image", "Recognised text of receipt.png page 1")
    );
    if with_pdf {
        let hit = searcher
            .search(
                "recognised text contract page 2",
                3,
                &Filters::default(),
                Some(&embedder),
                0.25,
            )
            .unwrap()
            .hits
            .remove(0);
        assert_eq!(hit.rel, "contract.pdf");
        let read = ragon_docs::read::read(&collections, &hit.doc_id, Some("p.2"), 6000).unwrap();
        assert!(
            read.text.contains("Recognised text of contract.pdf page 2"),
            "{}",
            read.text
        );
        let read = ragon_docs::read::read(&collections, &hit.doc_id, Some("p.1"), 6000).unwrap();
        assert!(
            read.text.contains("Master services agreement"),
            "the text layer stays: {}",
            read.text
        );
    }

    // Read once: a second run starts no OCR scope.
    host.started.lock().unwrap().clear();
    run_index(&env, &docs, None, false).unwrap();
    assert!(
        !host
            .started
            .lock()
            .unwrap()
            .iter()
            .any(|(unit, _)| unit.contains("-o")),
        "{:?}",
        host.started.lock().unwrap()
    );
    // A changed image is read again.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(root.join("receipt.png"), png(100)).unwrap();
    run_index(&env, &docs, None, false).unwrap();
    assert!(host
        .started
        .lock()
        .unwrap()
        .iter()
        .any(|(unit, _)| unit.contains("-o")));

    // With OCR switched off, images are not even kept.
    let off = Env {
        settings: Settings {
            ocr: false,
            ..env.settings.clone()
        },
        ..env
    };
    let found = ragon_docs::discover::walk(&docs.collections[0], &home, false);
    assert!(found
        .candidates
        .iter()
        .all(|c| c.kind != ragon_docs::discover::Kind::Image));
    assert!(index::ocr_ready(&off).is_some());
    unsafe { std::env::remove_var("RAGON_DOCS_TEST_OCR") };
}

/// A one-page PDF that is a scan: the picture and no text layer.
fn scanned_pdf(picture: &image::GrayImage) -> Vec<u8> {
    let (width, height) = picture.dimensions();
    let content = "q 540 0 0 216 36 500 cm /Scan Do Q";
    let objects: [Vec<u8>; 5] = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /XObject << /Scan 5 0 R >> >> >>"
            .to_vec(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
        .into_bytes(),
        [
            format!(
                "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} \
                 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n",
                picture.as_raw().len()
            )
            .into_bytes(),
            picture.as_raw().clone(),
            b"\nendstream".to_vec(),
        ]
        .concat(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        writeln!(out, "{} 0 obj", i + 1).unwrap();
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    write!(out, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).unwrap();
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").unwrap();
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    )
    .unwrap();
    out
}

/// The real recognition, one scanned page per script family (tests/fixtures/ocr: text set in
/// Noto and saved as pictures), through an index run and `docs_read`.
#[test]
fn the_real_models_read_a_scanned_page_of_every_script() {
    let (Some(_), Some(_)) = (lib_dir(), std::env::var_os("RAGON_DOCS_OCR_DIR")) else {
        // The release build sets the gate: there a missing runtime is a failure, not a skip.
        assert_ne!(
            std::env::var("RAGON_RELEASE_GATE").as_deref(),
            Ok("1"),
            "RAGON_DOCS_LIB_DIR and RAGON_DOCS_OCR_DIR do not name the OCR runtime"
        );
        eprintln!("skipped: RAGON_DOCS_LIB_DIR and RAGON_DOCS_OCR_DIR do not name the OCR runtime");
        return;
    };
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr");
    // Words of each page, as printed on it.
    let pages: [(&str, &[&str]); 6] = [
        (
            "latin.png",
            &["harbour", "warehouse", "Deliveries", "thirteen"],
        ),
        ("han.png", &["图书馆", "星期一", "归还", "十三"]),
        (
            "cyrillic.png",
            &["Библиотека", "понедельник", "этикетка", "тринадцать"],
        ),
        ("hangul.png", &["도서관", "월요일", "상자", "청구서"]),
        ("arabic.png", &["الكتب", "الظهر", "صندوق", "الفاتورة"]),
        (
            "scan.pdf",
            &["harbour", "warehouse", "Deliveries", "thirteen"],
        ),
    ];
    for (name, _) in &pages[..5] {
        std::fs::copy(fixtures.join(name), root.join(name)).unwrap();
    }
    let latin = image::open(fixtures.join("latin.png")).unwrap().to_luma8();
    std::fs::write(root.join("scan.pdf"), scanned_pdf(&latin)).unwrap();
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let mut env = env(&host, &home, exe());
    env.settings.extract_timeout_s = 120;
    assert_eq!(
        run_index(&env, &docs, None, false).unwrap(),
        vec![("documents".to_string(), Outcome::Ok)]
    );
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(
        (counts.indexed, counts.ocr_pages, counts.needs_ocr_pages),
        (6, 6, 0),
        "{counts:?}"
    );
    let collections: Vec<_> = docs.enabled().cloned().collect();
    let mut wrong = Vec::new();
    for (name, words) in pages {
        let id: i64 = conn
            .query_row("SELECT id FROM documents WHERE path = ?1", [name], |r| {
                r.get(0)
            })
            .unwrap();
        let read =
            ragon_docs::read::read(&collections, &format!("documents:{id}"), None, 6000).unwrap();
        for word in words {
            if !read.text.contains(word) {
                wrong.push(format!("{name}: no `{word}` in {:?}", read.text));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A stand-in extractor: hangs on files named `hang*`, dies as the kernel's OOM kill would on
/// `crash*`, and reads the rest with the real worker; every other command is the real binary.
fn fake_worker(dir: &Path) -> PathBuf {
    let ext = if cfg!(windows) { ".py" } else { "" };
    let script = dir.join(format!("fake-ragon-docs{ext}"));
    std::fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env python3
import json, os, subprocess, sys, time
real = {real:?}
if sys.argv[1] != "extract-worker":
    if os.name == "nt":
        sys.exit(subprocess.call([real] + sys.argv[1:]))
    os.execv(real, [real] + sys.argv[1:])
jobs, out = sys.argv[2], sys.argv[3]
for line in open(jobs):
    job = json.loads(line)
    with open(out, "a") as f:
        f.write(json.dumps({{"event": "start", "id": job["id"]}}) + "\n")
    name = os.path.basename(job["path"])
    if name.startswith("hang"):
        time.sleep(100)
    if name.startswith("crash"):
        os._exit(137)
    with open(out, "a") as f:
        f.write(json.dumps({{"event": "done", "id": job["id"], "result": {{"units": [{{"loc": "lines 1-1", "line_first": 1, "line_last": 1, "heading": "", "text": open(job["path"]).read()}}]}}}}) + "\n")
"#,
            real = exe()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    script
}

#[test]
fn a_file_that_hangs_or_kills_the_extractor_fails_alone() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("notes");
    std::fs::create_dir_all(&root).unwrap();
    for (name, text) in [
        ("a.txt", "alpha"),
        ("crash.txt", "boom"),
        ("hang.txt", "stuck"),
        ("z.txt", "omega"),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let mut docs = DocsToml::default();
    docs.add(&root, None, &home).unwrap();
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, fake_worker(&home));
    let started = std::time::Instant::now();
    assert_eq!(
        run_index(&env, &docs, Some("notes"), false).unwrap()[0].1,
        Outcome::Ok
    );
    assert!(started.elapsed() < Duration::from_secs(30));
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("notes"))
        .unwrap()
        .unwrap();
    let status = |path: &str| {
        conn.query_row("SELECT status FROM documents WHERE path = ?", [path], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(status("a.txt"), "ok");
    assert_eq!(status("z.txt"), "ok", "the run went on after both");
    assert!(
        status("crash.txt").starts_with("failed: killed"),
        "{}",
        status("crash.txt")
    );
    assert_eq!(status("hang.txt"), "failed: timed out after 2 s");
    // Jobs run shortest name first (a, z, hang, crash): one extractor until the hang, a new one
    // for the crash, then the embedder.
    assert_eq!(host.started.lock().unwrap().len(), 3);
    // A failed file is not retried until it changes.
    drop(conn);
    run_index(&env, &docs, Some("notes"), false).unwrap();
    assert_eq!(host.started.lock().unwrap().len(), 3);
}

/// A stand-in OCR worker: the first time it starts on a document and is then stopped from
/// outside (SIGTERM, as `server start`'s stop of the scope does); every later run, and every
/// other command, is the real binary.
#[cfg(unix)]
fn stopped_ocr_worker(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("stopped-ragon-docs");
    std::fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env python3
import json, os, signal, sys
real, once = {real:?}, {once:?}
if sys.argv[1] == "ocr-worker" and not os.path.exists(once):
    open(once, "w").close()
    with open(sys.argv[2]) as jobs:
        job = json.loads(jobs.readline())
    with open(sys.argv[3], "a") as f:
        f.write(json.dumps({{"event": "start", "id": job["id"]}}) + "\n")
    signal.signal(signal.SIGTERM, signal.SIG_DFL)
    os.kill(os.getpid(), signal.SIGTERM)
os.execv(real, [real] + sys.argv[1:])
"#,
            real = exe(),
            once = dir.join("stopped-once")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[cfg(unix)]
#[test]
fn an_ocr_scope_stopped_from_outside_leaves_the_scan_waiting() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 200, 200]))
        .save(root.join("receipt.png"))
        .unwrap();
    // SAFETY: the tests of this file take turns (TURN).
    unsafe { std::env::set_var("RAGON_DOCS_TEST_OCR", "fake") };
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, stopped_ocr_worker(&home));
    let counts = || {
        let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
            .unwrap()
            .unwrap();
        ragon_docs::store::counts(&conn).unwrap()
    };
    let stopped = run_index(&env, &docs, None, false).unwrap();
    let after_stop = counts();
    let ocr_status = ragon_docs::store::get_meta(
        &ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
            .unwrap()
            .unwrap(),
        "ocr_last_status",
    )
    .unwrap();
    let again = run_index(&env, &docs, None, false).unwrap();
    let after_again = counts();
    // SAFETY: the tests of this file take turns (TURN).
    unsafe { std::env::remove_var("RAGON_DOCS_TEST_OCR") };

    assert_eq!(
        (after_stop.ocr_failed_documents, after_stop.needs_ocr_pages),
        (0, 1),
        "a stop from outside blames no file: {after_stop:?}"
    );
    // The run stays `Ok` (the text layers are written); the OCR stage records its own outcome.
    assert_eq!(stopped[0].1, Outcome::Ok);
    assert_eq!(
        ocr_status.as_deref(),
        Some("deferred: stopped (a model load?)")
    );
    assert_eq!(again[0].1, Outcome::Ok);
    assert_eq!(
        (after_again.ocr_pages, after_again.needs_ocr_pages),
        (1, 0),
        "the next run reads the scan: {after_again:?}"
    );
}

/// A stand-in `ragon-fetch --download <file> --max-bytes N <url>`: copies `<dir>/<last segment of
/// the URL>` into the file, or fails as the real one does. Each run adds its URL to
/// `<dir>/fetched.log`.
fn fake_fetch(dir: &Path) -> PathBuf {
    let ext = if cfg!(windows) { ".py" } else { "" };
    let script = dir.join(format!("fake-ragon-fetch{ext}"));
    std::fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env python3
import json, os, shutil, sys
args = sys.argv[1:]
dest, url = args[args.index("--download") + 1], args[-1]
with open({log:?}, "a") as log:
    log.write(url + "\n")
name = url.rstrip("/").rsplit("/", 1)[-1]
src = os.path.join({dir:?}, name)
if not os.path.exists(src):
    print("❌ request failed: HTTP 404 Not Found for url: " + url)
    sys.exit(1)
shutil.copy(src, dest)
print(json.dumps({{"final_url": url, "status": 200, "content_type": "application/pdf", "bytes": os.path.getsize(dest)}}))
"#,
            dir = dir.join("web"),
            log = dir.join("fetched.log")
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("web")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }
    #[cfg(not(unix))]
    {
        let cmd = dir.join("fake-ragon-fetch.cmd");
        std::fs::write(&cmd, format!("@python \"{}\" %*\r\n", script.display())).unwrap();
        cmd
    }
}

/// `ragon-docs mcp` in a scratch home, its runs as plain children, with `extra` in its environment.
fn pdf_server(
    home: &Path,
    cwd: &Path,
    extra: &[(&str, &str)],
) -> (Child, impl FnMut(serde_json::Value) -> serde_json::Value) {
    let mut command = Command::new(exe());
    command
        .arg("mcp")
        .current_dir(cwd)
        .env("HOME", home)
        .env("CODEX_HOME", home.join(".ragon"))
        .env("DREAMFERENCE_CONFIG_PATH", home.join("no-config.toml"))
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("RAGON_DOCS_TEST_EMBEDDER", "hash")
        .env("RAGON_DOCS_TEST_HOST", "direct")
        .env("RAGON_FETCH_BIN", fake_fetch(home))
        .env("TMPDIR", home.join("tmp"))
        .env_remove("DREAMFERENCE_RAGON_AIRGAPPED")
        .env_remove("DREAMFERENCE_RAGON_DOCS_BM25_WEIGHT")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    std::fs::create_dir_all(home.join("run")).unwrap();
    std::fs::create_dir_all(home.join("tmp")).unwrap();
    for (key, value) in extra {
        command.env(key, value);
    }
    let mut server = command.spawn().unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let mut stdout = BufReader::new(server.stdout.take().unwrap());
    let mut next = 0;
    let ask = move |message: serde_json::Value| -> serde_json::Value {
        next += 1;
        let mut message = message;
        message["jsonrpc"] = "2.0".into();
        message["id"] = next.into();
        writeln!(stdin, "{message}").unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    (server, ask)
}

fn call(name: &str, arguments: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "method": "tools/call", "params": { "name": name, "arguments": arguments } })
}

fn text(answer: &serde_json::Value) -> String {
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[test]
fn a_remembered_pdf_reports_lookup_errors_without_refetching() {
    use ragon_docs::{config, pdf_search, store};

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let fetch = fake_fetch(&home);
    let _own = OwnEnv::set(&[
        ("HOME", home.as_os_str()),
        (
            "DREAMFERENCE_CONFIG_PATH",
            home.join("no-config").as_os_str(),
        ),
        ("XDG_RUNTIME_DIR", home.join("run").as_os_str()),
        ("DREAMFERENCE_RAGON_AIRGAPPED", "off".as_ref()),
        ("RAGON_FETCH_BIN", fetch.as_os_str()),
    ]);
    let url = "https://example.org/paper.pdf";
    let source = home.join("web/paper.pdf");
    std::fs::write(&source, pdf(&["A cached paper."])).unwrap();
    // Seed the result of indexing, so neither the extractor nor its native libraries are needed.
    let sha = pdf_search::copy_checked(&source, &home.join("copy.pdf"), 1 << 20).unwrap();
    let db = config::db_path(&pdf_search::entry_name(&sha));
    let conn = store::open_rw(&db).unwrap();
    conn.execute(
        "INSERT INTO documents(path, kind, size, mtime_ns, pages, status)
         VALUES (?1, 'pdf', 1, 0, 1, 'ok')",
        [url],
    )
    .unwrap();
    drop(conn);

    let host: &'static LocalHost = Box::leak(Box::new(LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    }));
    let missing_worker = home.join("missing-worker");
    let env_for = |settings: &Settings| {
        let mut env = env(host, &home, missing_worker.clone());
        env.settings = settings.clone();
        Ok(env)
    };
    let args = serde_json::json!({ "source": url, "query": "paper" });
    let settings = Settings::default();
    let mut pdf = pdf_search::PdfSearch::default();
    let mut ask = || {
        pdf.call(
            &args,
            &home,
            std::process::id(),
            &[],
            &settings,
            &env_for,
            None,
        )
    };
    assert!(ask()
        .unwrap()
        .starts_with("PDF: https://example.org/paper.pdf"));
    std::fs::remove_file(source).unwrap();

    let conn = store::open_rw(&db).unwrap();
    conn.execute(
        "INSERT INTO chunks(doc_id, ord, loc, heading, text) VALUES (1, 0, 'p.1', '', 'A cached paper.')",
        [],
    )
    .unwrap();
    drop(conn);
    let worker_error = ask().unwrap_err().downcast::<std::io::Error>().unwrap();
    assert_eq!(worker_error.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(host.started.lock().unwrap().len(), 1);
    let conn = store::open_rw(&db).unwrap();
    conn.execute_batch("DELETE FROM chunks; ALTER TABLE documents RENAME TO saved_documents;")
        .unwrap();
    drop(conn);
    let lookup = ask().unwrap_err();
    assert!(lookup.to_string().contains("no such table"), "{lookup:#}");

    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("ALTER TABLE saved_documents RENAME TO documents;")
        .unwrap();
    drop(conn);
    let recovered = ask();
    let fetches = std::fs::read_to_string(home.join("fetched.log")).unwrap();
    assert!(
        recovered.is_ok() && fetches.lines().eq([url]),
        "a failed lookup must preserve the remembered URL ({recovered:?}, fetches: {fetches:?})"
    );
}

#[test]
fn pdf_search_finds_the_page_reads_it_back_and_keeps_to_the_session() {
    let Some(_) = pdf_fixture_lib_dir() else {
        eprintln!("skipped: RAGON_DOCS_LIB_DIR does not name PDFium");
        return;
    };
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let work = home.join("work");
    std::fs::create_dir_all(work.join("papers")).unwrap();
    // Pages of about 400 words, as a paper's are, so each page is a chunk of its own.
    let filler: Vec<String> = (0..32)
        .map(|i| format!("Line {i} of measured field observations from the eruption campaign data"))
        .collect();
    let page = |lead: &[&str]| -> Vec<String> {
        lead.iter()
            .map(|l| l.to_string())
            .chain(filler.iter().cloned())
            .collect()
    };
    let pages = [
        page(&[
            "Scaling laws for volcanic ash dispersal",
            "We study plume height and wind shear.",
        ]),
        page(&[
            "Training details",
            "All models used a learning rate of 0.0003 with cosine decay.",
        ]),
        Vec::new(),
        page(&["Results", "Ash travelled furthest under strong shear."]),
    ];
    let refs: Vec<Vec<&str>> = pages
        .iter()
        .map(|p| p.iter().map(String::as_str).collect())
        .collect();
    let slices: Vec<&[&str]> = refs.iter().map(|p| p.as_slice()).collect();
    let paper = pdf_pages(&slices, Some("Volcanic Ash Transport"));
    std::fs::write(work.join("papers/ash.pdf"), &paper).unwrap();
    std::fs::write(work.join("notes.pdf"), b"<html>not a pdf</html>").unwrap();
    std::fs::create_dir_all(home.join("elsewhere")).unwrap();
    std::fs::write(home.join("elsewhere/ash.pdf"), &paper).unwrap();

    let (mut server, mut ask) =
        pdf_server(&home, &work, &[("DREAMFERENCE_RAGON_DOCS_PDF_WAIT_S", "0")]);
    let init = ask(serde_json::json!({ "method": "initialize", "params": {} }));
    assert!(
        init["result"]["capabilities"]["experimental"]["codex/sandbox-state-meta"].is_object(),
        "{init}"
    );
    let list = ask(serde_json::json!({ "method": "tools/list" }));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["pdf_search", "docs_read"],
        "no collection: no docs_search"
    );

    // The page that holds the answer comes first, cited by source and page.
    let found = ask(call(
        "pdf_search",
        serde_json::json!({ "source": "papers/ash.pdf", "query": "learning rate" }),
    ));
    let answer = text(&found);
    assert!(found["result"]["isError"].is_null(), "{answer}");
    let path = work.join("papers/ash.pdf");
    assert!(
        answer.starts_with(&format!(
            "PDF: {} — \"Volcanic Ash Transport\", 4 pages.",
            path.display()
        )),
        "{answer}"
    );
    assert!(
        answer.contains("No text layer (scanned?) on p.3"),
        "{answer}"
    );
    let first = answer.split("<untrusted").nth(1).unwrap();
    assert!(
        first.contains("locator: p.2\n") && first.contains("0.0003"),
        "{answer}"
    );
    let id = first
        .split("id=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    assert!(id.starts_with("pdf-") && id.ends_with(":1"), "{id}");
    assert!(
        answer.contains(&format!("docs_read(doc_id=\"{id}\", locator=\"p.2\")")),
        "{answer}"
    );

    // docs_read serves the cached pages, a page at a time.
    let read = text(&ask(call(
        "docs_read",
        serde_json::json!({ "doc_id": id, "locator": "p.4" }),
    )));
    assert!(
        read.contains("Ash travelled furthest")
            && read.contains(&format!("path: {}", path.display())),
        "{read}"
    );

    // The same bytes elsewhere in the workspace (another call's working directory from Codex's
    // `_meta`) are the same entry: no second extraction.
    let other = home.join("work2");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("copy.pdf"), &paper).unwrap();
    let meta = serde_json::json!({ "codex/sandbox-state-meta": { "sandbox_cwd": format!("file://{}", other.display()) } });
    let again = ask(
        serde_json::json!({ "method": "tools/call", "params": { "name": "pdf_search", "arguments": { "source": "copy.pdf", "query": "wind shear" }, "_meta": meta } }),
    );
    assert!(text(&again).contains(&id), "{}", text(&again));
    let entries = ragon_docs::pdf_search::entries();
    assert_eq!(entries.len(), 1, "{entries:?}");

    // Refusals, each in one line.
    let refuse = |answer: serde_json::Value| -> String {
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        text(&answer)
    };
    assert!(refuse(ask(call(
        "pdf_search",
        serde_json::json!({ "source": "../elsewhere/ash.pdf", "query": "x" })
    )))
    .contains("outside this session's workspace"));
    assert!(refuse(ask(call(
        "pdf_search",
        serde_json::json!({ "source": "notes.pdf", "query": "x" })
    )))
    .contains("not a PDF"));
    assert!(refuse(ask(call(
        "pdf_search",
        serde_json::json!({ "source": "drive:1AbC", "query": "x" })
    )))
    .contains("Drive PDFs cannot be searched yet"));
    assert!(refuse(ask(call(
        "pdf_search",
        serde_json::json!({ "source": "papers/ash.pdf" })
    )))
    .contains("needs a query"));

    // A URL goes through ragon-fetch; at /airgapped on (a seal written by the session, this test)
    // a new one is refused before anything is started, and a local PDF is still searched.
    std::fs::write(
        home.join("web/remote.pdf"),
        pdf_pages(
            &[&[
                "Remote appendix",
                "The contract ends after ninety days of notice.",
            ]],
            None,
        ),
    )
    .unwrap();
    let remote = text(&ask(call(
        "pdf_search",
        serde_json::json!({ "source": "https://example.org/files/remote.pdf", "query": "notice period" }),
    )));
    assert!(
        remote.starts_with("PDF: https://example.org/files/remote.pdf — \"remote\", 1 pages.")
            && remote.contains("ninety days"),
        "{remote}"
    );
    // A URL is downloaded once a session: asked again, it is searched where it was put.
    let twice = text(&ask(call(
        "pdf_search",
        serde_json::json!({ "source": "https://example.org/files/remote.pdf", "query": "contract" }),
    )));
    assert!(twice.contains("ninety days"), "{twice}");
    let fetched = std::fs::read_to_string(home.join("fetched.log")).unwrap();
    assert_eq!(
        fetched.lines().collect::<Vec<_>>(),
        ["https://example.org/files/remote.pdf"],
        "{fetched}"
    );
    assert!(refuse(ask(call(
        "pdf_search",
        serde_json::json!({ "source": "https://example.org/files/missing.pdf", "query": "x" })
    )))
    .contains("HTTP 404"));
    std::fs::create_dir_all(home.join("run/ragon-airgapped")).unwrap();
    std::fs::write(
        home.join("run/ragon-airgapped/thread-1"),
        std::process::id().to_string(),
    )
    .unwrap();
    std::fs::write(home.join("web/other.pdf"), pdf_pages(&[&["Other"]], None)).unwrap();
    assert!(refuse(ask(call(
        "pdf_search",
        serde_json::json!({ "source": "https://example.org/other.pdf", "query": "x" })
    )))
    .contains("/airgapped on"));
    assert!(text(&ask(call(
        "pdf_search",
        serde_json::json!({ "source": "papers/ash.pdf", "query": "plume height" })
    )))
    .contains("p.1"));
    drop(ask);
    let _ = server.wait();

    // Every chunk ended up embedded, in the background where the call did not wait.
    let conn =
        ragon_docs::store::open_ro(&ragon_docs::config::db_path(id.split(':').next().unwrap()))
            .unwrap()
            .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(
        (counts.indexed, counts.needs_ocr_pages),
        (1, 1),
        "{counts:?}"
    );
    assert_eq!(counts.chunks, counts.embedded, "{counts:?}");
    // Nothing left behind but the indexes.
    let left: Vec<String> = std::fs::read_dir(ragon_docs::config::pdf_cache_dir())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.ends_with(".db") && !n.ends_with(".lock"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_pdf_over_the_page_cap_is_indexed_from_the_start_and_says_so() {
    let Some(_) = pdf_fixture_lib_dir() else {
        return;
    };
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let pages: Vec<Vec<String>> = (1..=5)
        .map(|i| {
            vec![
                format!("Chapter {i}"),
                format!("marker{i} appears on this page only"),
            ]
        })
        .collect();
    let refs: Vec<Vec<&str>> = pages
        .iter()
        .map(|p| p.iter().map(String::as_str).collect())
        .collect();
    let slices: Vec<&[&str]> = refs.iter().map(|p| p.as_slice()).collect();
    std::fs::write(home.join("long.pdf"), pdf_pages(&slices, None)).unwrap();
    let (mut server, mut ask) = pdf_server(
        &home,
        &home,
        &[("DREAMFERENCE_RAGON_DOCS_PDF_MAX_PAGES", "2")],
    );
    let answer = text(&ask(call(
        "pdf_search",
        serde_json::json!({ "source": "long.pdf", "query": "marker2" }),
    )));
    assert!(answer.contains("5 pages (pages 1-2 indexed"), "{answer}");
    assert!(answer.contains("marker2"), "{answer}");
    let late = text(&ask(call(
        "pdf_search",
        serde_json::json!({ "source": "long.pdf", "query": "marker5" }),
    )));
    assert!(!late.contains("marker5 appears"), "{late}");
    drop(ask);
    let _ = server.wait();
}

#[test]
fn pdf_search_returns_six_passages_unless_asked_and_never_more_than_twelve() {
    let Some(_) = pdf_fixture_lib_dir() else {
        return;
    };
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    // Pages of about 400 words, so each page is a passage of its own.
    let pages: Vec<Vec<String>> = (1..=14)
        .map(|i| {
            (0..32)
                .map(|l| {
                    format!("Section {i} line {l} of measured field observations from the survey")
                })
                .collect()
        })
        .collect();
    let refs: Vec<Vec<&str>> = pages
        .iter()
        .map(|p| p.iter().map(String::as_str).collect())
        .collect();
    let slices: Vec<&[&str]> = refs.iter().map(|p| p.as_slice()).collect();
    std::fs::write(home.join("survey.pdf"), pdf_pages(&slices, None)).unwrap();
    let (mut server, mut ask) = pdf_server(&home, &home, &[]);
    // Passages shown, and those the output limit left out.
    let mut passages = move |arguments: serde_json::Value| -> usize {
        let answer = text(&ask(call("pdf_search", arguments)));
        let shown = answer.matches("<untrusted").count();
        let left_out: usize = answer
            .split_once(" more passages left out")
            .and_then(|(before, _)| before.rsplit('(').next()?.parse().ok())
            .unwrap_or(0);
        shown + left_out
    };
    assert_eq!(
        passages(serde_json::json!({ "source": "survey.pdf", "query": "field observations" })),
        6
    );
    assert_eq!(
        passages(
            serde_json::json!({ "source": "survey.pdf", "query": "field observations", "k": 50 })
        ),
        12
    );
    assert_eq!(
        passages(
            serde_json::json!({ "source": "survey.pdf", "query": "field observations", "k": 2 })
        ),
        2
    );
    drop(passages);
    let _ = server.wait();
}

/// `ragon-docs status` counts the PDFs `pdf_search` keeps, apart from the collections.
/// `docs_pdf_wait_s` is how long `pdf_search` waits for the embedding run before it answers from
/// what is written. The run is held open here (the real worker, whose process then stays until
/// the test lets it go), so only the setting can bring the answer back.
#[cfg(unix)]
/// An Arabic line that detection cuts into words comes out with its last word first.
#[test]
fn an_arabic_line_detected_in_pieces_is_read_from_the_right() {
    let (Some(_), Some(_)) = (
        pdf_fixture_lib_dir(),
        std::env::var_os("RAGON_DOCS_OCR_DIR"),
    ) else {
        eprintln!("skipped: RAGON_DOCS_LIB_DIR and RAGON_DOCS_OCR_DIR do not name the OCR runtime");
        return;
    };
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ocr/arabic_words_apart.png"),
        root.join("page.png"),
    )
    .unwrap();
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let mut env = env(&host, &home, exe());
    env.settings.extract_timeout_s = 120;
    run_index(&env, &docs, None, false).unwrap();
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let id: i64 = conn
        .query_row("SELECT id FROM documents", [], |r| r.get(0))
        .unwrap();
    let collections: Vec<_> = docs.enabled().cloned().collect();
    let read =
        ragon_docs::read::read(&collections, &format!("documents:{id}"), None, 6000).unwrap();
    // The page's four lines, every word of each, read from the right.
    for line in [
        "تفتح المكتبة صباح يوم الاثنين",
        "يجب إرجاع الكتب قبل الظهر",
        "على كل صندوق ملصق مطبوع",
        "تذكر الفاتورة ثلاثة عشر برميلا",
    ] {
        assert!(read.text.contains(line), "no `{line}` in {:?}", read.text);
    }
}

/// Tracker #1090: a lock on another file system with the same inode number is not this file's.
/// Two new tmpfs mounts number their files alike; `bwrap` gives the copy of this test its own two.
#[test]
#[cfg(target_os = "linux")]
fn a_lock_on_another_file_system_is_not_held() {
    use std::os::unix::fs::MetadataExt;
    if std::env::var_os("RAGON_DOCS_LOCK_CHILD").is_some() {
        let (mine, other) = (
            Path::new("/var/tmp/runner.lock"),
            Path::new("/mnt/runner.lock"),
        );
        let held = std::fs::File::create(mine).unwrap();
        std::fs::File::create(other).unwrap();
        let (a, b) = (
            std::fs::metadata(mine).unwrap(),
            std::fs::metadata(other).unwrap(),
        );
        assert_eq!(a.ino(), b.ino(), "the two file systems number alike");
        assert_ne!(a.dev(), b.dev());
        assert!(!index::lock_held(mine) && !index::lock_held(other));
        held.lock().unwrap();
        assert!(index::lock_held(mine), "the held lock is not seen");
        assert!(!index::lock_held(other), "another file system's lock");
        return;
    }
    // A Cargo target under either tmpfs mount will be hidden in the child.
    let child_exe = "/dev/ragon-docs-lock-test";
    let out = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .args(["--tmpfs", "/var/tmp", "--tmpfs", "/mnt"])
        .arg("--ro-bind")
        .arg(std::env::current_exe().unwrap())
        .arg(child_exe)
        .args(["--setenv", "RAGON_DOCS_LOCK_CHILD", "1"])
        .arg(child_exe)
        .args([
            "a_lock_on_another_file_system_is_not_held",
            "--exact",
            "--nocapture",
        ])
        .output();
    let Ok(out) = out else {
        eprintln!("skipped: bwrap is not installed");
        return;
    };
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
}

#[cfg(unix)]
#[test]
fn pdf_search_waits_for_the_embedding_no_longer_than_docs_pdf_wait_s() {
    let Some(_) = pdf_fixture_lib_dir() else {
        eprintln!("skipped: RAGON_DOCS_LIB_DIR does not name PDFium");
        return;
    };
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    for wait_s in [0u64, 3] {
        let (_dir, home) = scratch_home();
        std::fs::write(
            home.join("long.pdf"),
            pdf_pages(&[&["marker one"], &["marker two"], &["marker three"]], None),
        )
        .unwrap();
        let (release, ended) = (home.join("release"), home.join("ended"));
        let worker = home.join("held-worker");
        std::fs::write(
            &worker,
            format!(
                "#!/bin/sh\n{exe:?} \"$@\"\nrc=$?\n\
                 if [ \"$1\" = index-worker ]; then\n\
                 n=0; while [ ! -e {release:?} ] && [ $n -lt 900 ]; do sleep 0.1; n=$((n+1)); done\n\
                 : > {ended:?}\nfi\nexit $rc\n",
                exe = exe(),
            ),
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let config = home.join("dreamference.toml");
        std::fs::write(&config, format!("docs_pdf_wait_s = {wait_s}\n")).unwrap();
        // SAFETY: as in `scratch_home`.
        unsafe { std::env::set_var("DREAMFERENCE_CONFIG_PATH", &config) };
        let settings = Settings::load();
        unsafe { std::env::remove_var("DREAMFERENCE_CONFIG_PATH") };
        // Its own locks and home: the user's pause file and quiet hours would defer the indexing.
        let host: &'static ragon_docs::host::RlimitHost =
            Box::leak(Box::new(ragon_docs::host::RlimitHost {
                lock_dir: home.join("locks"),
            }));
        let env_for = |settings: &Settings| {
            let mut env = ragon_docs::index::Env::real(host)?;
            env.user_home = home.clone();
            env.settings = settings.clone();
            env.exe = worker.clone();
            env.lib_dir = lib_dir().unwrap();
            env.sandbox = false;
            env.worker_args = vec!["--test-embedder".into()];
            env.poll = Duration::from_millis(20);
            Ok(env)
        };
        let embedder = HashEmbedder { dim: 64 };
        let mut pdf = ragon_docs::pdf_search::PdfSearch::default();
        let started = std::time::Instant::now();
        let answer = pdf
            .call(
                &serde_json::json!({ "source": "long.pdf", "query": "marker" }),
                &home,
                std::process::id(),
                &[],
                &settings,
                &env_for,
                Some(&embedder),
            )
            .unwrap();
        let waited = started.elapsed();
        // The answer came while the run was still going: it was not waited out.
        assert!(
            !ended.exists(),
            "docs_pdf_wait_s = {wait_s}: answered only after the run ended ({waited:?})"
        );
        assert!(
            waited >= Duration::from_secs(wait_s) && waited < Duration::from_secs(wait_s + 30),
            "docs_pdf_wait_s = {wait_s}: answered after {waited:?}"
        );
        assert!(answer.contains("marker three"), "{answer}");
        // Let the run end before its folder goes.
        std::fs::write(&release, b"").unwrap();
        let patience = std::time::Instant::now();
        while !ended.exists() && patience.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ended.exists(), "the held run did not end");
        pdf.stop();
    }
}

#[test]
fn status_names_the_pdf_search_cache() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (user, agent) = (root.join("user"), root.join("agent"));
    std::fs::create_dir_all(&user).unwrap();
    let cache = agent.join("docs/pdf");
    std::fs::create_dir_all(&cache).unwrap();
    let before = docs_command(&["status"], &user, &agent, &root, None);
    assert!(
        !String::from_utf8_lossy(&before.stdout).contains("pdf_search cache"),
        "{before:?}"
    );
    std::fs::write(cache.join("pdf-0123456789ab.db"), vec![0u8; 2048]).unwrap();
    std::fs::write(cache.join("pdf-ba9876543210.db"), vec![0u8; 2048]).unwrap();
    std::fs::write(cache.join("notes.db"), vec![0u8; 2048]).unwrap();
    let after = docs_command(&["status"], &user, &agent, &root, None);
    let out = String::from_utf8_lossy(&after.stdout);
    assert!(out.contains("pdf_search cache: 2 PDFs, 4 KB\n"), "{out}");
}

/// The prompt's `# PDFs` block: offered with the tools when PDFium is installed, with no
/// collection; never without the tools, without PDFium, or with `ragon_docs` off.
#[test]
fn the_pdf_block_follows_the_tools_pdfium_and_the_docs_setting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (user, agent) = (root.join("user"), root.join("agent"));
    std::fs::create_dir_all(&user).unwrap();
    let (lib, no_lib) = (root.join("lib"), root.join("no-lib"));
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::create_dir_all(&no_lib).unwrap();
    std::fs::write(lib.join("libpdfium.so"), b"").unwrap();
    let block = |args: &[&str], lib: &Path, docs: Option<&str>| -> String {
        let mut command = Command::new(exe());
        command
            .args(args)
            .current_dir(&root)
            .env("HOME", &user)
            .env("CODEX_HOME", &agent)
            .env("DREAMFERENCE_CONFIG_PATH", root.join("no-config.toml"))
            .env("XDG_RUNTIME_DIR", root.join("no-run"))
            .env("RAGON_DOCS_TEST_EMBEDDER", "hash")
            .env("RAGON_DOCS_LIB_DIR", lib)
            .env_remove("DREAMFERENCE_RAGON_DOCS");
        if let Some(value) = docs {
            command.env("DREAMFERENCE_RAGON_DOCS", value);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let offered = block(&["prompt-block", "--tools"], &lib, None);
    assert!(
        offered.starts_with("# PDFs\n") && offered.contains("pdf_search"),
        "{offered}"
    );
    assert!(!offered.contains("# Your documents"), "{offered}");
    assert_eq!(block(&["prompt-block"], &lib, None), "");
    assert_eq!(block(&["prompt-block", "--tools"], &no_lib, None), "");
    assert_eq!(block(&["prompt-block", "--tools"], &lib, Some("false")), "");
}

/// A host short of memory, or without a user systemd to cap a run.
struct TightHost {
    dir: PathBuf,
    scopes: bool,
}

impl Host for TightHost {
    fn mem_available(&self) -> u64 {
        1 << 30
    }
    fn mem_total(&self) -> u64 {
        121 << 30
    }
    fn earlyoom_percent(&self) -> Option<f64> {
        Some(5.0)
    }
    fn live_scopes(&self) -> Vec<LiveScope> {
        Vec::new()
    }
    fn set_slice_limits(&self, _: u64) -> anyhow::Result<()> {
        Ok(())
    }
    fn can_create_scopes(&self) -> bool {
        self.scopes
    }
    fn start_scope(&self, unit: &str, _: u64, _: &[String], _: &Path) -> anyhow::Result<Child> {
        panic!("{unit} was started on a host that cannot cover it")
    }
    fn freeze(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn thaw(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn stop(&self, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn lock_dir(&self) -> PathBuf {
        self.dir.clone()
    }
}

/// `pdf_search`'s run defers at once, with the reason, when the host-wide budget cannot cover
/// the extractor or no scope can cap it (PDF_SEARCH §3.5); nothing is started.
#[test]
fn a_pdf_run_defers_for_memory_and_without_a_user_systemd() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::write(home.join("paper.pdf"), pdf_pages(&[&["Text"]], None)).unwrap();
    for (scopes, why) in [
        (true, "memory: the host-wide budget cannot cover"),
        (false, "no user systemd"),
    ] {
        let host = TightHost {
            dir: home.join("locks"),
            scopes,
        };
        let env = Env {
            host: &host,
            settings: Settings::default(),
            user_home: home.clone(),
            exe: exe(),
            lib_dir: home.join("no-lib"),
            model_dir: home.join("no-model"),
            ocr_dir: home.join("no-ocr"),
            sandbox: false,
            worker_args: vec!["--test-embedder".into()],
            poll: Duration::from_millis(20),
        };
        let indexed = index::index_file(
            &env,
            "pdf-0123456789ab",
            "paper.pdf",
            "paper",
            &home.join("paper.pdf"),
            None,
            Duration::ZERO,
        )
        .unwrap();
        match indexed {
            index::FileIndexed::Stopped(Outcome::Deferred(reason)) => {
                assert!(reason.starts_with(why), "{reason}")
            }
            _ => panic!("{why}: not deferred"),
        }
    }
}

#[test]
fn the_cache_is_evicted_by_age_and_size_and_spares_what_is_in_use() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, _home) = scratch_home();
    let dir = ragon_docs::config::pdf_cache_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let now = std::time::SystemTime::now();
    let entry = |hex: &str, mb: usize, hours_ago: u64| {
        let path = dir.join(format!("pdf-{hex}.db"));
        std::fs::write(&path, vec![0u8; mb << 20]).unwrap();
        std::fs::File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .set_modified(now - Duration::from_secs(hours_ago * 3600))
            .unwrap();
        format!("pdf-{hex}")
    };
    let old = entry("000000000001", 1, 30);
    let big_old = entry("000000000002", 3, 5);
    let in_use = entry("000000000003", 3, 6);
    let fresh = entry("000000000004", 2, 1);
    std::fs::create_dir_all(dir.join("run-pdf-000000000009-999999999")).unwrap();
    // Another session is embedding this one: its lock is held, so it stays, however old.
    let busy = entry("000000000005", 1, 48);
    let held = std::fs::File::create(dir.join(format!("{busy}.lock"))).unwrap();
    ragon_docs::host::flock(&held, false).unwrap();
    // One day unused goes; then the oldest until at most 6 MiB, sparing the ones in use.
    let removed = ragon_docs::pdf_search::evict(6, 1, std::slice::from_ref(&in_use));
    let left: Vec<String> = ragon_docs::pdf_search::entries()
        .into_iter()
        .map(|(n, ..)| n)
        .collect();
    assert_eq!(removed, 2, "{left:?}");
    assert!(!left.contains(&old) && !left.contains(&big_old), "{left:?}");
    assert!(
        left.contains(&in_use) && left.contains(&fresh) && left.contains(&busy),
        "{left:?}"
    );
    drop(held);
    assert!(
        !dir.join("run-pdf-000000000009-999999999").exists(),
        "a dead run's folder is removed"
    );
}

#[test]
fn extract_prints_pages_and_names_the_scans_without_a_scope() {
    let Some(_) = pdf_fixture_lib_dir() else {
        return;
    };
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::write(
        home.join("doc.pdf"),
        pdf_pages(
            &[&["First page"], &["Second page text"], &[]],
            Some("Three Pages"),
        ),
    )
    .unwrap();
    // No user bus here: the worker runs as a plain child under RLIMIT_AS, as inside the sandbox.
    let output = Command::new(exe())
        .args(["extract", "doc.pdf", "--pages", "2-3"])
        .current_dir(&home)
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", home.join("no-run"))
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env("DREAMFERENCE_CONFIG_PATH", home.join("no-config.toml"))
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{out} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        out.starts_with("doc.pdf — \"Three Pages\", 3 pages; p.2 returned"),
        "{out}"
    );
    assert!(
        out.contains("--- page 2 of 3 ---\nSecond page text"),
        "{out}"
    );
    assert!(!out.contains("First page"), "{out}");
    assert!(out.contains("p.3: no text layer (scanned?)"), "{out}");
    let broken = home.join("broken.pdf");
    std::fs::write(&broken, b"%PDF-1.4\n garbage").unwrap();
    let output = Command::new(exe())
        .args(["extract", "broken.pdf"])
        .current_dir(&home)
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", home.join("no-run"))
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "failed: not a PDF, or damaged"
    );
}

/// `ragon-docs <args>` with a given user home and agent home, and nothing of the real machine's.
fn docs_command(
    args: &[&str],
    user: &Path,
    agent: &Path,
    cwd: &Path,
    docs_setting: Option<&str>,
) -> std::process::Output {
    let mut command = Command::new(exe());
    command
        .args(args)
        .current_dir(cwd)
        .env("HOME", user)
        .env("CODEX_HOME", agent)
        .env("DREAMFERENCE_CONFIG_PATH", cwd.join("no-config.toml"))
        .env("XDG_RUNTIME_DIR", cwd.join("no-run"))
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env_remove("DREAMFERENCE_RAGON_DOCS");
    if let Some(value) = docs_setting {
        command.env("DREAMFERENCE_RAGON_DOCS", value);
    }
    command.output().unwrap()
}

#[test]
fn list_and_status_say_how_to_add_a_folder_when_there_are_none() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let user = root.join("user");
    for folder in ["Documents", "Downloads"] {
        std::fs::create_dir_all(user.join(folder)).unwrap();
    }
    let agent = user.join(".ragon");
    std::fs::create_dir_all(&agent).unwrap();
    let run = |args: &[&str]| {
        let output = docs_command(args, &user, &agent, &root, None);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let hint = "No collections. Add one with `ragon docs add <folder>`.\n";

    // With the default folders added there is nothing to hint at.
    for command in ["list", "status"] {
        let out = run(&[command]);
        assert!(out.contains("documents"), "{command}: {out}");
        assert!(!out.contains("No collections"), "{command}: {out}");
    }
    // Removed, they stay removed, and both commands say what to do.
    run(&["remove", "documents"]);
    run(&["remove", "downloads"]);
    assert_eq!(run(&["list"]), hint);
    let status = run(&["status"]);
    assert!(status.starts_with(hint), "{status}");
}

/// What happened: a check ran `ragon` with a scratch `CODEX_HOME` beside the real
/// `HOME`, the session added `~/Documents` and `~/Downloads` to the empty home and embedded all
/// of them from nothing. A scratch home now adds and indexes nothing unless asked.
#[test]
fn a_scratch_agent_home_adds_no_collections_and_indexes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let user = root.join("user");
    for folder in ["Documents", "Downloads"] {
        std::fs::create_dir_all(user.join(folder)).unwrap();
        std::fs::write(
            user.join(folder).join("note.md"),
            "# Note\n\nsomething to index\n",
        )
        .unwrap();
    }
    let scratch = root.join("scratch/codexhome");
    std::fs::create_dir_all(&scratch).unwrap();
    // A parent that has exited: the session stops at its first look, after its setup.
    let mut gone = Command::new(exe())
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    gone.wait().unwrap();
    let parent = gone.id().to_string();

    let output = docs_command(
        &["session", "--parent-pid", &parent],
        &user,
        &scratch,
        &root,
        None,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !scratch.join("docs.toml").exists(),
        "no default collections in a scratch home"
    );
    assert!(!scratch.join("docs").exists(), "no index, no lock, no run");
    let listed = docs_command(&["list", "--json"], &user, &scratch, &root, None);
    assert_eq!(String::from_utf8_lossy(&listed.stdout).trim(), "[]");
    assert!(!scratch.join("docs.toml").exists());

    // Asked for explicitly, a scratch home has them.
    let listed = docs_command(&["list", "--json"], &user, &scratch, &root, Some("1"));
    let names: Vec<String> = serde_json::from_slice::<Vec<serde_json::Value>>(&listed.stdout)
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, ["documents", "downloads"]);

    // The user's own home, `~/.ragon`, has them without asking.
    let own = user.join(".ragon");
    let output = docs_command(
        &["session", "--parent-pid", &parent],
        &user,
        &own,
        &root,
        None,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let toml = std::fs::read_to_string(own.join("docs.toml")).unwrap();
    assert!(
        toml.contains("name = \"documents\"") && toml.contains("name = \"downloads\""),
        "{toml}"
    );
}

/// A stand-in model with files: the hash embedder under a model's name, dimension and files.
struct FileModel {
    inner: HashEmbedder,
    name: &'static str,
    files: Vec<PathBuf>,
}

impl ragon_docs::embed::Embed for FileModel {
    fn dim(&self) -> usize {
        self.inner.dim
    }
    fn embed(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        ragon_docs::embed::Embed::embed(&self.inner, text)
    }
    fn name(&self) -> &str {
        self.name
    }
    fn model_files(&self) -> Vec<PathBuf> {
        self.files.clone()
    }
}

/// Every chunk's vector, by chunk id.
fn vectors(db: &Path) -> Vec<(i64, Option<Vec<u8>>)> {
    let conn = ragon_docs::store::open_ro(db).unwrap().unwrap();
    let mut stmt = conn
        .prepare("SELECT id, vector FROM chunks ORDER BY id")
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}

/// A collection of a few Markdown and text files, indexed once with the test embedder.
fn indexed_collection(home: &Path) -> DocsToml {
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("acme.md"),
        "# Acme\n\n## Termination\n\nEither party may terminate with ninety days of notice.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("plain.txt"),
        (1..=40)
            .map(|i| format!("line {i} about volcanoes\n"))
            .collect::<String>(),
    )
    .unwrap();
    std::fs::write(
        root.join("notes.md"),
        "# Notes\n\nGlaciers retreat in summer.\n",
    )
    .unwrap();
    let mut docs = DocsToml::default();
    docs.ensure_defaults(home);
    docs.save().unwrap();
    docs
}

#[test]
fn a_new_binary_with_the_same_model_embeds_nothing_again() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let docs = indexed_collection(&home);
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    assert_eq!(
        run_index(&env(&host, &home, exe()), &docs, None, false).unwrap(),
        vec![("documents".to_string(), Outcome::Ok)]
    );
    let db = ragon_docs::config::db_path("documents");
    let before = vectors(&db);
    assert!(!before.is_empty() && before.iter().all(|(_, v)| v.is_some()));

    // The upgrade: another binary, at another path, and a database an older ragon-docs wrote,
    // without the parts of the staleness key it did not know.
    let upgraded = home.join("bin/ragon-docs");
    std::fs::create_dir_all(upgraded.parent().unwrap()).unwrap();
    std::fs::copy(exe(), &upgraded).unwrap();
    {
        let conn = ragon_docs::store::open_rw(&db).unwrap();
        conn.execute(
            "DELETE FROM meta WHERE key IN ('chunking', 'extractors', 'model_stat', 'model_sha')",
            [],
        )
        .unwrap();
    }
    host.started.lock().unwrap().clear();
    assert_eq!(
        run_index(&env(&host, &home, upgraded.clone()), &docs, None, false).unwrap(),
        vec![("documents".to_string(), Outcome::Ok)]
    );
    assert!(
        host.started.lock().unwrap().is_empty(),
        "nothing changed: no scope at all"
    );
    assert_eq!(vectors(&db), before);

    // A new file: only its own chunks are embedded, and the key is recorded on the way.
    std::fs::write(
        home.join("Documents/new.md"),
        "# New\n\nFresh words about basalt.\n",
    )
    .unwrap();
    run_index(&env(&host, &home, upgraded), &docs, None, false).unwrap();
    let after = vectors(&db);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(
        &after[..before.len()],
        &before[..],
        "the old chunks keep their vectors"
    );
    let log =
        std::fs::read_to_string(ragon_docs::config::docs_dir().join("logs/documents-embed.log"))
            .unwrap();
    assert!(
        log.contains("documents: 1 documents written")
            && log.contains("documents: 1 chunks embedded"),
        "{log}"
    );
    let conn = ragon_docs::store::open_ro(&db).unwrap().unwrap();
    assert_eq!(
        ragon_docs::store::get_meta(&conn, "chunking").unwrap(),
        Some(ragon_docs::config::chunking_key())
    );
    assert!(ragon_docs::store::get_meta(&conn, "extractors")
        .unwrap()
        .is_some());
}

#[test]
fn a_model_change_embeds_every_chunk_again_and_nothing_else_does() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let docs = indexed_collection(&home);
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let mut env = env(&host, &home, exe());
    run_index(&env, &docs, None, false).unwrap();
    let db = ragon_docs::config::db_path("documents");
    let total = vectors(&db).len();
    let events = home.join("events.jsonl");
    std::fs::write(&events, b"").unwrap();
    let model = home.join("model");
    std::fs::create_dir_all(&model).unwrap();
    std::fs::write(model.join("model.onnx"), b"weights v1").unwrap();
    std::fs::write(model.join("tokenizer.json"), b"{\"vocab\": 1}").unwrap();
    let run = |name: &'static str, dim: usize| -> (usize, String) {
        let embedder = FileModel {
            inner: HashEmbedder { dim },
            name,
            files: ragon_docs::embed::model_files_in(&model),
        };
        let mut log = Vec::new();
        let (_, done) = index::index_worker(
            "documents",
            &db,
            &events,
            &embedder,
            &ragon_docs::chunk::Words,
            &mut log,
        )
        .unwrap();
        (done, String::from_utf8(log).unwrap())
    };
    // The same model, its files' hash recorded for the first time: nothing embedded again.
    assert_eq!(run("hash-test", 64).0, 0);
    // The same bytes installed again (a new time on the files): hashed, the same, nothing.
    std::fs::write(model.join("model.onnx"), b"weights v1").unwrap();
    assert_eq!(run("hash-test", 64).0, 0);
    // The chunking's key changes but its chunks come out the same: kept, nothing embedded.
    {
        let conn = ragon_docs::store::open_rw(&db).unwrap();
        ragon_docs::store::set_meta(&conn, "chunking", "tokens=256 overlap=0.1 chunker=0").unwrap();
    }
    let (done, log) = run("hash-test", 64);
    assert_eq!(done, 0, "{log}");
    assert!(
        log.contains("the chunking changed: 3 documents chunked again\n"),
        "{log}"
    );
    // The coordinator starts the worker when the model's files change.
    std::fs::write(model.join("model.onnx"), b"weights v2").unwrap();
    env.model_dir = model.clone();
    host.started.lock().unwrap().clear();
    run_index(&env, &docs, None, false).unwrap();
    assert!(
        host.started
            .lock()
            .unwrap()
            .iter()
            .any(|(unit, _)| unit.starts_with("ragon-index-docs-documents-e")),
        "the worker checks the new files"
    );
    // A new revision under the same name, a new dimension, a new model: every chunk again.
    let (done, log) = run("hash-test", 64);
    assert_eq!(done, total, "{log}");
    assert!(log.contains("the model's files changed"), "{log}");
    assert_eq!(run("hash-test", 32).0, total);
    assert_eq!(run("another-model", 32).0, total);
    assert_eq!(run("another-model", 32).0, 0);
}

#[test]
fn an_extractor_change_reads_only_its_kind_again_and_embeds_only_changed_chunks() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let docs = indexed_collection(&home);
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    run_index(&env, &docs, None, false).unwrap();
    let db = ragon_docs::config::db_path("documents");
    let before = vectors(&db);
    // The Markdown extractor of the database is older than this build's.
    {
        let conn = ragon_docs::store::open_rw(&db).unwrap();
        let mut versions = ragon_docs::extract::extractor_versions();
        versions.insert("markdown".into(), "0".into());
        ragon_docs::store::set_meta(
            &conn,
            "extractors",
            &serde_json::to_string(&versions).unwrap(),
        )
        .unwrap();
    }
    host.started.lock().unwrap().clear();
    run_index(&env, &docs, None, false).unwrap();
    let started = host.started.lock().unwrap().clone();
    assert!(
        started
            .iter()
            .any(|(unit, _)| unit.starts_with("ragon-index-docs-documents-x")),
        "{started:?}"
    );
    let log =
        std::fs::read_to_string(ragon_docs::config::docs_dir().join("logs/documents-embed.log"))
            .unwrap();
    assert!(
        log.contains("documents: 2 documents written"),
        "the two Markdown files, not the text file: {log}"
    );
    assert!(
        log.contains("documents: 0 chunks embedded"),
        "their text came back the same: {log}"
    );
    // The same vectors, under the new chunks' ids.
    let sorted = |v: Vec<(i64, Option<Vec<u8>>)>| {
        let mut v: Vec<Option<Vec<u8>>> = v.into_iter().map(|(_, v)| v).collect();
        v.sort();
        v
    };
    assert_eq!(sorted(vectors(&db)), sorted(before));
    // Nothing left to read: the next run starts nothing.
    host.started.lock().unwrap().clear();
    run_index(&env, &docs, None, false).unwrap();
    assert!(host.started.lock().unwrap().is_empty());
}

#[test]
fn indexing_one_disabled_collection_says_it_is_disabled() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.collections[0].enabled = false;
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    let error = run_index(&env, &docs, Some("documents"), false)
        .expect_err("a disabled collection is not indexed in silence")
        .to_string();
    assert!(error.contains("`documents` is disabled"), "{error}");
    let error = run_index(&env, &docs, Some("nothing"), false)
        .unwrap_err()
        .to_string();
    assert!(error.contains("no collection named `nothing`"), "{error}");
    assert!(host.started.lock().unwrap().is_empty());
}

/// A scratch home with one note in `Documents`, its collection, and a host to run it.
fn one_note() -> (tempfile::TempDir, PathBuf, DocsToml, LocalHost) {
    let (dir, home) = scratch_home();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(
        home.join("Documents/note.md"),
        "# Note\n\nThe kettle is blue.\n",
    )
    .unwrap();
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    (dir, home, docs, host)
}

#[test]
#[cfg(target_os = "linux")]
fn a_night_shift_run_defers_indexing() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    let night = home.join(".ragon/night");
    std::fs::create_dir_all(&night).unwrap();
    let lock = std::fs::File::create(night.join("runner.lock")).unwrap();
    ragon_docs::host::flock(&lock, false).unwrap();
    let env = env(&host, &home, exe());
    let outcome = run_index(&env, &docs, None, false).unwrap();
    assert!(
        matches!(&outcome[0].1, Outcome::Deferred(why) if why.contains("Night Shift")),
        "{outcome:?}"
    );
    assert!(host.started.lock().unwrap().is_empty());
    drop(lock);
    let outcome = run_index(&env, &docs, None, false).unwrap();
    assert_eq!(outcome[0].1, Outcome::Ok);
}

#[test]
fn a_database_over_the_size_cap_defers_indexing() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    let mut env = env(&host, &home, exe());
    assert_eq!(
        run_index(&env, &docs, None, false).unwrap()[0].1,
        Outcome::Ok
    );
    std::fs::write(
        home.join("Documents/more.md"),
        "# More\n\nThe kettle is green.\n",
    )
    .unwrap();
    let db = std::fs::metadata(ragon_docs::config::db_path("documents")).unwrap();
    env.settings.max_index_gb = db.len() as f64 / (1u64 << 30) as f64 / 2.0;
    let started = host.started.lock().unwrap().len();
    let outcome = run_index(&env, &docs, None, false).unwrap();
    assert!(
        matches!(&outcome[0].1, Outcome::Deferred(why) if why.contains("docs_max_index_gb")),
        "{outcome:?}"
    );
    assert_eq!(host.started.lock().unwrap().len(), started);
}

/// A host without a user systemd: it cannot cap a run's memory.
struct NoSystemd(LocalHost);

impl Host for NoSystemd {
    fn mem_available(&self) -> u64 {
        self.0.mem_available()
    }
    fn mem_total(&self) -> u64 {
        self.0.mem_total()
    }
    fn earlyoom_percent(&self) -> Option<f64> {
        self.0.earlyoom_percent()
    }
    fn live_scopes(&self) -> Vec<LiveScope> {
        self.0.live_scopes()
    }
    fn set_slice_limits(&self, max: u64) -> anyhow::Result<()> {
        self.0.set_slice_limits(max)
    }
    fn can_create_scopes(&self) -> bool {
        false
    }
    fn start_scope(
        &self,
        unit: &str,
        cap: u64,
        argv: &[String],
        log: &Path,
    ) -> anyhow::Result<Child> {
        self.0.start_scope(unit, cap, argv, log)
    }
    fn freeze(&self, unit: &str) -> anyhow::Result<()> {
        self.0.freeze(unit)
    }
    fn thaw(&self, unit: &str) -> anyhow::Result<()> {
        self.0.thaw(unit)
    }
    fn stop(&self, unit: &str) -> anyhow::Result<()> {
        self.0.stop(unit)
    }
    fn lock_dir(&self) -> PathBuf {
        self.0.lock_dir()
    }
}

#[test]
fn indexing_waits_where_no_user_systemd_can_cap_its_memory() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    let host = NoSystemd(host);
    let mut env = env(&host.0, &home, exe());
    env.host = &host;
    let outcome = run_index(&env, &docs, None, false).unwrap();
    assert!(
        matches!(&outcome[0].1, Outcome::Deferred(why) if why.contains("no user systemd")),
        "{outcome:?}"
    );
    assert!(host.0.started.lock().unwrap().is_empty());
}

#[test]
fn a_citation_whose_file_became_a_folder_is_not_opened() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    let env = env(&host, &home, exe());
    assert_eq!(
        run_index(&env, &docs, None, false).unwrap()[0].1,
        Outcome::Ok
    );
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let id: i64 = conn
        .query_row("SELECT id FROM documents WHERE path = 'note.md'", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(conn);
    let collections: Vec<_> = docs.enabled().cloned().collect();
    let link = ragon_docs::locate::link(&format!("documents:{id}"), None).unwrap();
    assert!(ragon_docs::locate::locate(&collections, &link).is_ok());
    std::fs::remove_file(home.join("Documents/note.md")).unwrap();
    std::fs::create_dir(home.join("Documents/note.md")).unwrap();
    let err = ragon_docs::locate::locate(&collections, &link).unwrap_err();
    assert!(err.to_string().contains("is not a file"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_collection_removed_during_a_run_is_not_indexed_again() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let mut docs = DocsToml::default();
    for name in ["active", "queued", "kept"] {
        let root = home.join(name);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("note.txt"), "A local indexing fixture.").unwrap();
        docs.add(&root, Some(name), &home).unwrap();
    }
    docs.save().unwrap();

    let (worker, started, release) = gated_worker(&home);
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let outcomes = std::thread::scope(|scope| {
        let indexer = scope.spawn(|| {
            let env = env(&host, &home, worker);
            index::run(&env, &docs, None, false).unwrap()
        });
        wait_for("the first extraction", 10, || started.is_file());
        assert!(ragon_docs::config::db_path("active").is_file());
        cli(&home, &["remove", "queued"]);

        // The app gives `docs remove` 30 s, so it must not wait for the run (#7055).
        let removal = cli_within(&home, &["remove", "active"], 10);
        let named = DocsToml::load().unwrap().get("active").is_some();
        std::fs::write(&release, "").unwrap();
        let said = removal.expect("`docs remove` waited for the indexing run");
        assert!(said.contains("is deleted when the indexing run"), "{said}");
        assert!(!named, "docs.toml still names the removed collection");
        indexer.join().unwrap()
    });

    assert!(
        outcomes.contains(&("kept".into(), Outcome::Ok)),
        "{outcomes:?}"
    );
    let recreated: Vec<_> = ["active", "queued"]
        .into_iter()
        .filter(|name| ragon_docs::config::db_path(name).exists())
        .collect();
    assert!(
        recreated.is_empty(),
        "recreated removed databases: {recreated:?}"
    );
}

/// A worker whose first extraction waits for a file: the worker, the file it makes when it starts
/// and the file that lets it go on.
#[cfg(unix)]
fn gated_worker(home: &Path) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let worker = home.join("gated-worker");
    let started = home.join("worker-started");
    let release = home.join("worker-release");
    std::fs::write(
        &worker,
        format!(
            r#"#!/usr/bin/env python3
import os, sys, time
real, started, release = {real:?}, {started:?}, {release:?}
if sys.argv[1] == "extract-worker" and not os.path.exists(started):
    open(started, "w").close()
    deadline = time.monotonic() + 30
    while not os.path.exists(release) and time.monotonic() < deadline:
        time.sleep(0.02)
    if not os.path.exists(release):
        sys.exit(1)
os.execv(real, [real] + sys.argv[1:])
"#,
            real = exe(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
    (worker, started, release)
}

/// What `cli` prints, or nothing when the command is still running after `seconds`.
#[cfg(unix)]
fn cli_within(home: &Path, args: &[&str], seconds: u64) -> Option<String> {
    let mut child = cli_command(home, args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(seconds) {
            child.kill().unwrap();
            child.wait().unwrap();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Adds the collection `name` over the new folder `folder` with one note that says `text`.
#[cfg(unix)]
fn add_note(docs: &mut DocsToml, home: &Path, name: &str, folder: &str, text: &str) {
    let root = home.join(folder);
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("note.txt"), text).unwrap();
    docs.add(&root, Some(name), home).unwrap();
}

#[cfg(unix)]
#[test]
fn a_collection_added_again_during_a_run_never_shows_the_removed_text() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let mut docs = DocsToml::default();
    add_note(&mut docs, &home, "active", "old", "The walrus is old.");
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    run_index(&env(&host, &home, exe()), &docs, None, false).unwrap();
    let mut searcher = Searcher::default();
    searcher.refresh(&docs.collections).unwrap();
    assert_eq!(searcher.opened().len(), 1);

    // The second run has something to read, and stops there with the old text in its database.
    std::fs::write(home.join("old/more.txt"), "Another walrus.").unwrap();
    let (worker, started, release) = gated_worker(&home);
    std::thread::scope(|scope| {
        let indexer = scope.spawn(|| {
            index::run(&env(&host, &home, worker), &docs, None, false).unwrap();
        });
        wait_for("the first extraction", 10, || started.is_file());
        let removal = cli_within(&home, &["remove", "active"], 10);
        let mut again = DocsToml::default();
        if removal.is_some() {
            (again, ()) = DocsToml::update(|docs| {
                add_note(docs, &home, "active", "new", "The heron is new.");
                Ok(())
            })
            .unwrap();
        }
        let found = search_finds(&home, "walrus", "note.txt", "walrus");
        searcher.refresh(&again.collections).unwrap();
        let still_open = searcher.opened().len();
        std::fs::write(&release, "").unwrap();
        indexer.join().unwrap();
        assert!(
            removal.is_some(),
            "`docs remove` waited for the indexing run"
        );
        assert!(!found, "the removed text is found under the new collection");
        assert_eq!(still_open, 0, "an open searcher kept the removed index");
    });
    assert!(
        !ragon_docs::config::db_path("active").exists(),
        "the removed index outlived the run"
    );

    let docs = DocsToml::load().unwrap();
    let outcomes = index::run(&env(&host, &home, exe()), &docs, None, false).unwrap();
    assert_eq!(outcomes, vec![("active".to_string(), Outcome::Ok)]);
    assert!(search_finds(&home, "heron", "note.txt", "heron"));
    assert!(!search_finds(&home, "walrus", "note.txt", "walrus"));
}

#[cfg(unix)]
#[test]
fn a_removal_left_by_a_killed_run_is_finished_by_the_next_run_or_removal() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    for finish_with_a_run in [true, false] {
        let (_dir, home) = scratch_home();
        let mut docs = DocsToml::default();
        for name in ["gone", "other", "off"] {
            add_note(&mut docs, &home, name, name, "A local indexing fixture.");
        }
        let host = LocalHost {
            dir: home.join("locks"),
            started: Mutex::new(Vec::new()),
        };
        run_index(&env(&host, &home, exe()), &docs, None, false).unwrap();
        // A disabled collection keeps its index.
        DocsToml::update(|docs| {
            docs.collections[2].enabled = false;
            Ok(())
        })
        .unwrap();

        // The run that is killed: its lock goes with it, and it cleans nothing up.
        let db = ragon_docs::config::db_path("gone");
        let killed = std::fs::File::create(db.with_extension("db.lock")).unwrap();
        ragon_docs::host::flock(&killed, true).unwrap();
        let removal = cli_within(&home, &["remove", "gone"], 10);
        drop(killed);
        assert!(
            removal.is_some(),
            "`docs remove` waited for the indexing run"
        );
        assert!(db.is_file());

        if finish_with_a_run {
            let docs = DocsToml::load().unwrap();
            index::run(&env(&host, &home, exe()), &docs, None, false).unwrap();
            assert!(ragon_docs::config::db_path("other").is_file());
        } else {
            cli(&home, &["remove", "other"]);
        }
        assert!(!db.exists(), "run: {finish_with_a_run}");
        assert!(ragon_docs::config::db_path("off").is_file());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn failed_removal_save_preserves_the_index_through_a_sweep() {
    use std::os::unix::process::CommandExt;

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let mut docs = DocsToml::default();
    add_note(&mut docs, &home, "kept", "kept", "The walrus is indexed.");
    add_note(&mut docs, &home, "other", "other", "The heron is indexed.");
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    run_index(&env(&host, &home, exe()), &docs, None, false).unwrap();
    let db = ragon_docs::config::db_path("kept");
    let before = std::fs::read(&db).unwrap();

    let mut remove = cli_command(&home, &["remove", "kept"]);
    // The limit allows an empty marker, while writing docs.toml fails in this child only.
    unsafe {
        remove.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: 1,
                rlim_max: 1,
            };
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = remove.output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains("File too large"),
        "{error}"
    );
    let configured = DocsToml::load().unwrap();
    assert_eq!(configured.get("kept"), docs.get("kept"));
    let visible = search_finds(&home, "walrus", "note.txt", "walrus");

    // Index only the other collection, so a deleted database cannot be silently rebuilt.
    index::run(&env(&host, &home, exe()), &configured, Some("other"), false).unwrap();
    assert!(db.is_file(), "the sweep deleted a still-configured index");
    assert_eq!(std::fs::read(&db).unwrap(), before);
    assert!(visible, "the failed removal hid a still-configured index");
}

#[cfg(unix)]
#[test]
fn cli_search_requests_an_index_for_a_readded_collection() {
    use ragon_docs::requests::{drain, Request};

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let mut docs = DocsToml::default();
    add_note(&mut docs, &home, "notes", "old", "The walrus is indexed.");
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    run_index(&env(&host, &home, exe()), &docs, None, false).unwrap();

    let db = ragon_docs::config::db_path("notes");
    let lock = std::fs::File::create(db.with_extension("db.lock")).unwrap();
    ragon_docs::host::flock(&lock, true).unwrap();
    assert!(cli_within(&home, &["remove", "notes"], 10).is_some());
    DocsToml::update(|docs| {
        add_note(docs, &home, "notes", "new", "The heron is new.");
        Ok(())
    })
    .unwrap();
    assert!(db.is_file());
    assert!(!search_finds(&home, "walrus", "note.txt", "walrus"));
    assert_eq!(
        drain(&ragon_docs::config::docs_dir()),
        [Request::One("notes".into())],
        "CLI search did not request the missing index"
    );
}

#[cfg(unix)]
#[test]
fn a_collection_that_cannot_be_indexed_does_not_end_the_run() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let mut docs = DocsToml::default();
    for name in ["named", "escaping", "locked", "kept"] {
        add_note(&mut docs, &home, name, name, "A local indexing fixture.");
    }
    // Names a hand-edited docs.toml can hold and `docs add` refuses.
    docs.collections[0].name = "My Notes".into();
    docs.collections[1].name = "../outside".into();
    docs.save().unwrap();
    let db = ragon_docs::config::db_path("My Notes");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    std::fs::write(&db, "an index an earlier version made").unwrap();
    let outside = db.parent().unwrap().parent().unwrap().join("outside.db");
    std::fs::write(&outside, "not an index of ours").unwrap();
    // A lock that cannot be opened.
    std::fs::create_dir(ragon_docs::config::db_path("locked").with_extension("db.lock")).unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let outcomes = index::run(&env(&host, &home, exe()), &docs, None, false)
        .expect("one collection ended the whole run");
    let names: Vec<_> = outcomes.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["My Notes", "../outside", "locked", "kept"]);
    assert!(
        outcomes[..3]
            .iter()
            .all(|(_, outcome)| matches!(outcome, Outcome::Failed(_))),
        "{outcomes:?}"
    );
    assert_eq!(outcomes[3].1, Outcome::Ok);

    cli(&home, &["remove", "My Notes"]);
    cli(&home, &["remove", "../outside"]);
    assert!(!db.exists());
    assert!(outside.is_file(), "a file outside the index folder is gone");
    let left = DocsToml::load().unwrap();
    assert_eq!(left.collections.len(), 2, "{left:?}");
}

#[cfg(unix)]
#[test]
fn a_docs_toml_broken_during_a_run_fails_the_later_collections_one_by_one() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let mut docs = DocsToml::default();
    for name in ["active", "queued", "last"] {
        add_note(&mut docs, &home, name, name, "A local indexing fixture.");
    }
    docs.save().unwrap();
    let (worker, started, release) = gated_worker(&home);
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let result = std::thread::scope(|scope| {
        let indexer = scope.spawn(|| index::run(&env(&host, &home, worker), &docs, None, false));
        wait_for("the first extraction", 10, || started.is_file());
        std::fs::write(ragon_docs::config::docs_toml(), "not toml [").unwrap();
        std::fs::write(&release, "").unwrap();
        indexer.join().unwrap()
    });
    let outcomes = result.expect("the run ended without saying what was indexed");
    assert_eq!(outcomes[0], ("active".to_string(), Outcome::Ok));
    assert_eq!(outcomes.len(), 3, "{outcomes:?}");
    assert!(outcomes[1..]
        .iter()
        .all(|(_, outcome)| matches!(outcome, Outcome::Failed(_))));
}

// The budget comes from /proc/meminfo; ragon-docs ships on Linux only.
#[cfg(target_os = "linux")]
#[test]
fn removing_a_collection_deletes_only_its_index_and_leaves_the_files() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let codex_home = home.join(".ragon");
    let notes = home.join("notes");
    std::fs::create_dir_all(notes.join("nested")).unwrap();
    let alpha = notes.join("alpha.md");
    let beta = notes.join("nested/beta.txt");
    let alpha_body = "# Alpha\n\nThe quarterly review is on Tuesday.\n";
    let beta_body = "Checklist item one.\n";
    std::fs::write(&alpha, alpha_body).unwrap();
    std::fs::write(&beta, beta_body).unwrap();

    let run = |args: &[&str]| {
        Command::new(exe())
            .args(args)
            .env("HOME", &home)
            .env("CODEX_HOME", &codex_home)
            .env("RAGON_DOCS_TEST_HOST", "direct")
            .env("RAGON_DOCS_TEST_EMBEDDER", "1")
            .output()
            .unwrap()
    };

    let added = run(&["add", notes.to_str().unwrap(), "--name", "probe"]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    // `add` starts the index run itself; a second one beside it would be refused.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let status = run(&["status", "--json"]);
        let answer: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap_or_default();
        let probe = &answer["collections"][0];
        if probe["last_status"] == "ok" && probe["counts"]["indexed"] == 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "not indexed: {answer}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let db = codex_home.join("docs/probe.db");
    assert!(db.is_file());

    let located = run(&["locate", "probe/1", "--json"]);
    assert!(
        located.status.success(),
        "{}",
        String::from_utf8_lossy(&located.stderr)
    );
    let located_json: serde_json::Value = serde_json::from_slice(&located.stdout).unwrap();
    assert!(located_json["path"]
        .as_str()
        .unwrap()
        .starts_with(notes.to_str().unwrap()));

    let removed = run(&["remove", "probe"]);
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!db.exists(), "collection database must be deleted");

    let status = run(&["status", "--json"]);
    assert!(status.status.success());
    let status_json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(status_json["collections"].as_array().unwrap().is_empty());
    assert!(!run(&["locate", "probe/1", "--json"]).status.success());

    // Removal deletes only the index database, never the user's files (b-file-01).
    assert_eq!(std::fs::read_to_string(&alpha).unwrap(), alpha_body);
    assert_eq!(std::fs::read_to_string(&beta).unwrap(), beta_body);
}

/// Bug #2529: with `[features] telemetry` on, the log of a background run names no collection and
/// holds no worker failure text.
#[test]
fn a_background_run_logs_no_names_with_telemetry_on() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let folder = home.join("secretfolder");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(home.join(".ragon")).unwrap();
    std::fs::write(
        home.join(".ragon/config.toml"),
        "[features]\ntelemetry = true\n",
    )
    .unwrap();
    let docs = |args: &[&str]| {
        let status = Command::new(exe())
            .args(args)
            .current_dir(home)
            .env("HOME", home)
            .env("CODEX_HOME", home.join(".ragon"))
            .env("DREAMFERENCE_CONFIG_PATH", home.join("no-config.toml"))
            .env("XDG_RUNTIME_DIR", home.join("run"))
            .env("RAGON_DOCS_TEST_EMBEDDER", "1")
            .env("RAGON_DOCS_TEST_HOST", "direct")
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    };
    let log = home.join(".ragon/docs/index.log");
    let wait = || {
        for _ in 0..600 {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if text.contains('\n') {
                return text;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("the background run wrote nothing to index.log");
    };
    docs(&["add", "secretfolder", "--name", "secretname"]);
    wait();
    std::thread::sleep(std::time::Duration::from_secs(2));
    // The folder is gone, so the run fails and its failure text names it.
    std::fs::remove_dir(&folder).unwrap();
    docs(&["reindex", "secretname"]);
    let text = wait();
    assert!(!text.contains("secretname"), "{text}");
    assert!(!text.contains("secretfolder"), "{text}");
    assert_eq!(text, "outcome=failed\n");
}

/// A collection's files: (name, content).
type TestFiles<'a> = &'a [(&'a str, Vec<u8>)];

/// Collections of the given files under `home`, saved to its `docs.toml` and indexed once with
/// the test embedder; a file named `old-*` was last changed in 2001.
fn indexed_collections(home: &Path, collections: &[(&str, TestFiles)]) {
    let mut docs = DocsToml::default();
    for (name, files) in collections {
        let root = home.join(name);
        for (file, content) in *files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            if path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("old-")
            {
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
                    .unwrap();
            }
        }
        docs.add(&root, Some(name), home).unwrap();
    }
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    for (name, outcome) in run_index(&env(&host, home, exe()), &docs, None, false).unwrap() {
        assert_eq!(outcome, Outcome::Ok, "{name}");
    }
}

/// `ragon-docs <args>` over the scratch home, as the user types it, with the test embedder.
fn docs_cli(home: &Path, args: &[&str], extra: &[(&str, &str)]) -> String {
    let mut command = Command::new(exe());
    command
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("CODEX_HOME", home.join(".ragon"))
        .env("DREAMFERENCE_CONFIG_PATH", home.join("no-config.toml"))
        .env("XDG_RUNTIME_DIR", home.join("no-run"))
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .env("RAGON_DOCS_TEST_EMBEDDER", "hash")
        .env_remove("DREAMFERENCE_RAGON_DOCS")
        .env_remove("DREAMFERENCE_RAGON_DOCS_BM25_WEIGHT");
    for (key, value) in extra {
        command.env(key, value);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// The hits of `ragon docs search <args> --json`, as (collection, path in it).
fn cli_hits(home: &Path, args: &[&str]) -> Vec<(String, String)> {
    let mut all = vec!["search"];
    all.extend_from_slice(args);
    all.push("--json");
    let answer: serde_json::Value = serde_json::from_str(&docs_cli(home, &all, &[])).unwrap();
    let mut hits: Vec<(String, String)> = answer["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| {
            (
                h["collection"].as_str().unwrap().to_string(),
                h["rel"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    hits.sort();
    hits
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

fn note(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

#[test]
fn add_and_status_say_what_is_missing_when_the_indexer_is_not_set_up() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    for folder in ["papers", "no-lib", "no-model"] {
        std::fs::create_dir_all(home.join(folder)).unwrap();
    }
    let (lib, model) = (home.join("no-lib"), home.join("no-model"));
    let bare = [
        ("RAGON_DOCS_TEST_EMBEDDER", ""),
        ("RAGON_DOCS_LIB_DIR", lib.to_str().unwrap()),
        ("RAGON_DOCS_MODEL_DIR", model.to_str().unwrap()),
    ];
    let missing = "PDFium, ONNX Runtime, the embedding model, the embedding model's tokenizer \
                   not installed (run `ragon-admin docs setup`)";

    let added = docs_cli(&home, &["add", "papers"], &bare);
    assert!(added.contains("Added `papers`: "), "{added}");
    assert!(
        added.contains(&format!("Indexing waits: {missing}.\n")),
        "{added}"
    );
    assert!(
        !home.join(".ragon/docs/index.log").exists(),
        "no indexing run was started"
    );

    let status = docs_cli(&home, &["status"], &bare);
    assert!(
        status.contains(&format!("Indexing waits: {missing}.\n")),
        "{status}"
    );
    let json: serde_json::Value =
        serde_json::from_str(&docs_cli(&home, &["status", "--json"], &bare)).unwrap();
    assert_eq!(json["runtime_missing"], missing, "{json}");
}

#[test]
fn search_k_limits_the_hits_and_json_prints_them() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    indexed_collections(
        &home,
        &[(
            "papers",
            &[
                ("a.md", note("Volcanoes erupt basalt.\n")),
                ("b.md", note("Volcanoes erupt pumice.\n")),
                ("c.md", note("Volcanoes erupt ash.\n")),
            ],
        )],
    );
    assert_eq!(cli_hits(&home, &["volcanoes"]).len(), 3);
    assert_eq!(cli_hits(&home, &["volcanoes", "--k", "2"]).len(), 2);

    let answer: serde_json::Value = serde_json::from_str(&docs_cli(
        &home,
        &["search", "pumice", "--k", "1", "--json"],
        &[],
    ))
    .unwrap();
    let hits = answer["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{answer}");
    assert_eq!(hits[0]["collection"], "papers");
    assert_eq!(hits[0]["rel"], "b.md");
    assert!(
        hits[0]["doc_id"].as_str().unwrap().starts_with("papers:"),
        "{answer}"
    );
    assert!(
        hits[0]["snippet"].as_str().unwrap().contains("pumice"),
        "{answer}"
    );
    assert!(answer["notes"].is_array(), "{answer}");
}

#[test]
fn search_collection_searches_one_collection() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    indexed_collections(
        &home,
        &[
            ("alpha", &[("one.md", note("Glaciers retreat.\n"))]),
            ("beta", &[("two.md", note("Glaciers advance.\n"))]),
        ],
    );
    assert_eq!(
        cli_hits(&home, &["glaciers"]),
        pairs(&[("alpha", "one.md"), ("beta", "two.md")])
    );
    assert_eq!(
        cli_hits(&home, &["glaciers", "--collection", "beta"]),
        pairs(&[("beta", "two.md")])
    );
    assert_eq!(
        cli_hits(&home, &["glaciers", "--collection", "alpha"]),
        pairs(&[("alpha", "one.md")])
    );
}

#[test]
fn search_type_path_and_after_narrow_the_results() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    indexed_collections(
        &home,
        &[(
            "papers",
            &[
                ("new.md", note("Glaciers retreat in summer.\n")),
                ("sub/deep.txt", note("Glaciers advance in winter.\n")),
                ("old-survey.md", note("Glaciers were measured.\n")),
            ],
        )],
    );
    let (new, deep, old) = (
        ("papers", "new.md"),
        ("papers", "sub/deep.txt"),
        ("papers", "old-survey.md"),
    );
    assert_eq!(cli_hits(&home, &["glaciers"]), pairs(&[new, old, deep]));
    assert_eq!(
        cli_hits(&home, &["glaciers", "--type", "txt"]),
        pairs(&[deep])
    );
    assert_eq!(
        cli_hits(&home, &["glaciers", "--path", "sub/**"]),
        pairs(&[deep])
    );
    assert_eq!(
        cli_hits(&home, &["glaciers", "--after", "2002-01-01"]),
        pairs(&[new, deep])
    );
}

#[test]
fn read_page_lines_and_at_print_that_part() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let mail = "From a@x Tue Mar  4 09:30:00 2025\nFrom: A <a@kestrel.example>\nSubject: One\n\n\
                The gripper parts are stuck.\n\nFrom b@x Wed Mar  5 09:30:00 2025\n\
                From: B <b@kestrel.example>\nSubject: Two\n\nNew prices attached.\n";
    let lines: String = (1..=60)
        .map(|i| format!("row{i:02} of the log\n"))
        .collect();
    let mut files = vec![("log.txt", note(&lines)), ("inbox.mbox", note(mail))];
    let with_pdf = pdf_fixture_lib_dir().is_some();
    if with_pdf {
        files.push((
            "report.pdf",
            pdf_pages(
                &[
                    &["Opening remarks about budgets."],
                    &["The reactor output rose."],
                ],
                None,
            ),
        ));
    } else {
        eprintln!("skipped --page: RAGON_DOCS_LIB_DIR does not name PDFium");
    }
    indexed_collections(&home, &[("papers", &files)]);
    let id_of = |word: &str| -> String {
        let answer: serde_json::Value =
            serde_json::from_str(&docs_cli(&home, &["search", word, "--json"], &[])).unwrap();
        answer["hits"][0]["doc_id"].as_str().unwrap().to_string()
    };

    let part = docs_cli(&home, &["read", &id_of("row07"), "--lines", "20-22"], &[]);
    assert!(part.contains("row20") && part.contains("row22"), "{part}");
    assert!(!part.contains("row19") && !part.contains("row23"), "{part}");

    let part = docs_cli(&home, &["read", &id_of("gripper"), "--at", "msg 2"], &[]);
    assert!(part.contains("New prices attached."), "{part}");
    assert!(!part.contains("gripper"), "{part}");

    if with_pdf {
        let part = docs_cli(&home, &["read", &id_of("reactor"), "--page", "2"], &[]);
        assert!(part.contains("The reactor output rose."), "{part}");
        assert!(!part.contains("Opening remarks"), "{part}");
    }
}

#[test]
fn the_docs_search_tool_argument_collection_searches_one_collection() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    indexed_collections(
        &home,
        &[
            ("alpha", &[("one.md", note("Glaciers retreat.\n"))]),
            ("beta", &[("two.md", note("Glaciers advance.\n"))]),
        ],
    );
    let (mut server, mut ask) = pdf_server(&home, &home, &[]);
    ask(serde_json::json!({ "method": "initialize", "params": {} }));
    let every = text(&ask(call(
        "docs_search",
        serde_json::json!({ "query": "glaciers" }),
    )));
    assert!(
        every.contains("one.md") && every.contains("two.md"),
        "{every}"
    );
    let one = text(&ask(call(
        "docs_search",
        serde_json::json!({ "query": "glaciers", "collection": "beta" }),
    )));
    assert!(one.contains("two.md"), "{one}");
    assert!(!one.contains("one.md"), "{one}");
    server.kill().unwrap();
    server.wait().unwrap();
}

#[test]
fn docs_bm25_weight_changes_the_weight_of_keywords() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    // By meaning (the test embedder counts words) near.md is first, keyword.md second and
    // both.md third; by keywords keyword.md is first, both.md second and near.md third. So the
    // fusion puts near.md first at weight 0 and keyword.md first at weight 1.
    indexed_collections(
        &home,
        &[(
            "papers",
            &[
                ("near.md", note("zircon zircon zircon\n")),
                (
                    "keyword.md",
                    note(
                        "zircon obsidian among maple harbor violin lantern meadow copper saddle walnut\n",
                    ),
                ),
                (
                    "both.md",
                    note(
                        "zircon obsidian beside river anchor pepper window garden pillow ticket engine bridge candle forest hammer island jacket kettle\n",
                    ),
                ),
                ("other1.md", note("Invoices are due.\n")),
                ("other2.md", note("The meeting moved.\n")),
                ("other3.md", note("Order new chairs.\n")),
            ],
        )],
    );
    let config = home.join("config.toml");
    // The order of near.md and keyword.md, from the command line and from the MCP tool. Both
    // must be there: an answer without them has no order.
    let order = |weight: &str| -> (Vec<&'static str>, Vec<&'static str>) {
        std::fs::write(&config, format!("docs_bm25_weight = {weight}\n")).unwrap();
        let env = [("DREAMFERENCE_CONFIG_PATH", config.to_str().unwrap())];
        let answer: serde_json::Value = serde_json::from_str(&docs_cli(
            &home,
            &["search", "zircon", "obsidian", "--json"],
            &env,
        ))
        .unwrap();
        let cli: Vec<&str> = answer["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["rel"].as_str().unwrap())
            .collect();
        let (mut server, mut ask) = pdf_server(&home, &home, &env);
        ask(serde_json::json!({ "method": "initialize", "params": {} }));
        let reply = ask(call(
            "docs_search",
            serde_json::json!({ "query": "zircon obsidian" }),
        ));
        server.kill().unwrap();
        server.wait().unwrap();
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        let tool = text(&reply);
        let sorted = |from: &str, at: &dyn Fn(&str) -> Option<usize>| {
            let mut found = ["near.md", "keyword.md"].map(|name| {
                let at = at(name).unwrap_or_else(|| panic!("no hit for {name} from {from}"));
                (at, name)
            });
            found.sort();
            found.map(|(_, name)| name).to_vec()
        };
        (
            sorted("the command line", &|name| {
                cli.iter().position(|rel| *rel == name)
            }),
            sorted("the MCP tool", &|name| tool.find(name)),
        )
    };
    let near_first = vec!["near.md", "keyword.md"];
    let keyword_first = vec!["keyword.md", "near.md"];
    assert_eq!(order("0"), (near_first.clone(), near_first));
    assert_eq!(order("1"), (keyword_first.clone(), keyword_first));
}

/// `ragon-docs <args>` in a scratch home, its workers as plain children and OCR as the stand-in,
/// with `<home>/config.toml` as the user's settings file. Its standard output.
///
/// The home, the settings file, the admission ledger (in the temporary folder) and every switch
/// of ragon-docs are the test's own. The memory a run is admitted against is the fixture's too
/// ([`TEST_AVAILABLE`], which only a test build reads, never the host's `/proc/meminfo`).
fn cli(home: &Path, args: &[&str]) -> String {
    let out = cli_command(home, args).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{args:?}: {text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    text
}

fn cli_command(home: &Path, args: &[&str]) -> Command {
    let temporary = home.join("tmp");
    std::fs::create_dir_all(&temporary).unwrap();
    let mut command = Command::new(exe());
    command.args(args).current_dir(home);
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        // PDFium is an installed asset, not a setting.
        if (text.starts_with("DREAMFERENCE_") || text.starts_with("RAGON_DOCS_"))
            && text != "RAGON_DOCS_LIB_DIR"
        {
            command.env_remove(&name);
        }
    }
    command
        .env("HOME", home)
        .env("CODEX_HOME", home.join(".ragon"))
        .env("DREAMFERENCE_CONFIG_PATH", home.join("config.toml"))
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("TMPDIR", &temporary)
        .env("TMP", &temporary)
        .env("TEMP", &temporary)
        .env("RAGON_DOCS_TEST_EMBEDDER", "1")
        .env("RAGON_DOCS_TEST_HOST", "direct")
        .env(TEST_AVAILABLE, "48")
        .env("RAGON_DOCS_TEST_OCR", "fake");
    command
}

/// The GiB of free memory, of 64, a test build's direct workers are admitted against.
const TEST_AVAILABLE: &str = "RAGON_DOCS_TEST_MEM_AVAILABLE_GIB";

/// Sets variables of this process, which its workers inherit, until dropped. Hold [`TURN`].
struct OwnEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl OwnEnv {
    fn set(values: &[(&'static str, &std::ffi::OsStr)]) -> OwnEnv {
        let old = values
            .iter()
            .map(|(name, value)| {
                let old = std::env::var_os(name);
                // SAFETY: the tests of this file take turns (TURN).
                unsafe { std::env::set_var(name, value) };
                (*name, old)
            })
            .collect();
        OwnEnv(old)
    }
}

impl Drop for OwnEnv {
    fn drop(&mut self) {
        for (name, old) in &self.0 {
            // SAFETY: the tests of this file take turns (TURN).
            unsafe {
                match old {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }
}

/// Indexes the collections of the scratch `home` in this process: admitted against
/// [`LocalHost`]'s fixed memory with a ledger in `home`, with the settings of the `settings` text
/// alone (nothing from outside), and OCR as the stand-in.
fn index_fixed(home: &Path, settings: &str, rebuild: bool) {
    let _own = OwnEnv::set(&[
        ("HOME", home.as_os_str()),
        ("RAGON_DOCS_TEST_OCR", "fake".as_ref()),
    ]);
    let mut docs = DocsToml::load().unwrap();
    docs.ensure_defaults(home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let mut env = env(&host, home, exe());
    env.settings = settings_of(settings);
    env.ocr_dir = home.join("no-ocr");
    let outcomes = run_index(&env, &docs, None, rebuild).unwrap();
    assert!(
        outcomes.iter().all(|(_, outcome)| *outcome == Outcome::Ok),
        "{outcomes:?}"
    );
}

/// Asks `ready` until it holds, for at most `seconds`.
#[cfg(target_os = "linux")]
fn wait_for(what: &str, seconds: u64, mut ready: impl FnMut() -> bool) {
    let started = std::time::Instant::now();
    while !ready() {
        assert!(
            started.elapsed() < Duration::from_secs(seconds),
            "timed out after {seconds} s waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn png_file(path: &Path, shade: u8) {
    image::RgbImage::from_pixel(8, 8, image::Rgb([shade, shade, shade]))
        .save_with_format(path, image::ImageFormat::Png)
        .unwrap();
}

/// The settings `text` in a config file give.
fn settings_of(text: &str) -> Settings {
    Settings::from_sources(&text.parse().unwrap(), &|_| None)
}

#[test]
fn the_send_below_setting_decides_which_ocr_pages_status_counts_as_poorly_read() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    png_file(&home.join("Documents/receipt.png"), 200);
    index_fixed(&home, "", false);
    // The stand-in reads every page with confidence 0.9: below the default 0.92.
    let status = cli(&home, &["status"]);
    assert!(
        status.contains("1 scanned pages and images read, 1 of them with low confidence"),
        "{status}"
    );
    let lower = "docs_ocr_send_below = 0.5\n";
    std::fs::write(home.join("config.toml"), lower).unwrap();
    index_fixed(&home, lower, true);
    let status = cli(&home, &["status"]);
    assert!(
        status.contains("1 scanned pages and images read, 0 of them with low confidence"),
        "{status}"
    );
}

#[test]
#[ignore = "needs PDFium: set RAGON_DOCS_LIB_DIR and run with --ignored"]
fn the_ocr_page_cap_leaves_the_later_pages_of_a_long_scan_unread() {
    assert!(
        lib_dir().is_some(),
        "RAGON_DOCS_LIB_DIR does not name PDFium"
    );
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(
        home.join("Documents/scan.pdf"),
        pdf_pages(&[&[], &[], &[]], None),
    )
    .unwrap();
    index_fixed(&home, "docs_ocr_max_pages = 1\n", false);
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(
        (counts.ocr_pages, counts.needs_ocr_pages),
        (1, 2),
        "(pages read, pages left): {counts:?}"
    );
}

/// A stand-in OCR worker: hangs on a file named `hang*`, and every other run is the real binary's.
fn hanging_ocr_worker(dir: &Path) -> PathBuf {
    let script = dir.join("hanging-ocr");
    std::fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time
if sys.argv[1] == "ocr-worker":
    for line in open(sys.argv[2]):
        job = json.loads(line)
        if os.path.basename(job["path"]).startswith("hang"):
            with open(sys.argv[3], "a") as f:
                f.write(json.dumps({{"event": "start", "id": job["id"]}}) + "\n")
            time.sleep(40)
os.execv({real:?}, [{real:?}] + sys.argv[1:])
"#,
            real = exe()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    script
}

#[test]
#[cfg(unix)]
fn the_ocr_timeout_setting_stops_a_hung_ocr_worker_and_the_other_scans_are_read() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    png_file(&root.join("hang.png"), 100);
    png_file(&root.join("receipt.png"), 200);
    // SAFETY: the tests of this file take turns (TURN).
    unsafe { std::env::set_var("RAGON_DOCS_TEST_OCR", "fake") };
    let mut docs = DocsToml::default();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let mut env = env(&host, &home, hanging_ocr_worker(&home));
    env.settings = settings_of("docs_ocr_timeout_s = 1");
    let outcome = run_index(&env, &docs, None, false);
    unsafe { std::env::remove_var("RAGON_DOCS_TEST_OCR") };
    assert_eq!(outcome.unwrap()[0].1, Outcome::Ok);
    let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
        .unwrap()
        .unwrap();
    let record = |path: &str| {
        conn.query_row("SELECT ocr FROM documents WHERE path = ?", [path], |r| {
            r.get::<_, String>(0)
        })
        .unwrap()
    };
    assert!(
        record("hang.png").contains("timed out: a page took over 1 s"),
        "{}",
        record("hang.png")
    );
    let counts = ragon_docs::store::counts(&conn).unwrap();
    assert_eq!(
        (counts.ocr_pages, counts.ocr_failed_documents),
        (1, 1),
        "{counts:?}"
    );
}

#[test]
fn add_and_reindex_do_not_report_an_index_that_never_starts() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let folder = home.join("notes");
    std::fs::create_dir(&folder).unwrap();
    let docs_dir = ragon_docs::config::docs_dir();
    std::fs::create_dir_all(&docs_dir).unwrap();
    let lock = std::fs::File::create(docs_dir.join("index.lock")).unwrap();
    lock.lock().unwrap();

    let added = cli(&home, &["add", folder.to_str().unwrap(), "--name", "notes"]);
    assert!(added.contains("Added `notes`"), "{added}");
    let rebuilt = cli(&home, &["reindex", "notes"]);
    for response in [added, rebuilt] {
        assert!(
            response.contains("another index run is in progress; indexing was not started"),
            "{response}"
        );
    }
    assert!(!docs_dir.join("index.log").exists());
}

/// `remove` takes no index lock, so it can finish while a run waits for that lock. The waiting run
/// then must not index the removed collection from the `docs.toml` it read before.
#[test]
fn a_run_that_waited_for_the_lock_does_not_index_a_removed_collection() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let docs_dir = ragon_docs::config::docs_dir();
    std::fs::create_dir_all(&docs_dir).unwrap();
    let lock = std::fs::File::create(docs_dir.join("index.lock")).unwrap();
    lock.lock().unwrap();
    for name in ["kept", "notes"] {
        let folder = home.join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("page.md"),
            format!("# {name}\n\nAbout quartz.\n"),
        )
        .unwrap();
        cli(&home, &["add", folder.to_str().unwrap(), "--name", name]);
    }
    let read_before = DocsToml::load().unwrap();
    assert!(read_before.get("notes").is_some());

    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let outcomes = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let env = env(&host, &home, exe());
            index::run_with_lock_wait(&env, &read_before, None, false, true)
        });
        cli(&home, &["remove", "notes"]);
        drop(lock);
        waiting.join().unwrap().unwrap()
    });
    assert!(
        !ragon_docs::config::db_path("notes").exists(),
        "the removed collection was indexed again: {outcomes:?}"
    );
    assert_eq!(outcomes, vec![("kept".to_string(), Outcome::Ok)]);
}

#[test]
// The two commands are what is under test, and they are admitted against the host's memory.
#[cfg(target_os = "linux")]
fn reindex_and_index_rebuild_drop_the_old_database_and_index_the_files_again() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(home.join("Documents/note.md"), "The kettle is blue.\n").unwrap();
    cli(&home, &["index"]);
    let db = ragon_docs::config::db_path("documents");
    // A row that only a new database is without.
    let plant = || {
        let conn = ragon_docs::store::open_rw(&db).unwrap();
        ragon_docs::store::set_meta(&conn, "planted", "stale").unwrap();
    };
    let planted = || {
        let conn = ragon_docs::store::open_ro(&db).ok().flatten()?;
        ragon_docs::store::get_meta(&conn, "planted").ok().flatten()
    };
    let notes = || -> i64 {
        let conn = ragon_docs::store::open_ro(&db).unwrap().unwrap();
        conn.query_row(
            "SELECT count(*) FROM documents JOIN chunks ON chunks.doc_id = documents.id \
             WHERE path = 'note.md' AND status = 'ok'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    plant();
    cli(&home, &["index"]);
    assert_eq!(planted().as_deref(), Some("stale"), "a plain run keeps it");

    cli(&home, &["index", "--collection", "documents", "--rebuild"]);
    assert_eq!(planted(), None, "index --rebuild kept the old database");
    assert_eq!(notes(), 1);

    plant();
    cli(&home, &["reindex", "documents"]);
    let log = home.join(".ragon/docs/index.log");
    wait_for("the background rebuild", 60, || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("documents: ")
    });
    assert_eq!(planted(), None, "reindex kept the old database");
    assert_eq!(notes(), 1);
}

/// The commands above are admitted against the fixture's memory through the product's own
/// admission: with too little of it, the same run defers and indexes nothing.
#[test]
fn the_index_worker_is_admitted_against_the_memory_the_test_gives_it() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(home.join("Documents/note.md"), "The kettle is blue.\n").unwrap();
    let out = cli_command(&home, &["index"])
        .env(TEST_AVAILABLE, "4")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("documents: deferred: memory"), "{text}");
    let text = cli(&home, &["index"]);
    assert!(!text.contains("deferred"), "{text}");
}

/// Kills the child when the test ends, however it ends.
#[cfg(target_os = "linux")]
struct Killed(Child);

#[cfg(target_os = "linux")]
impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Whether `ragon-docs search` answers `query` with the passage `text` of the file `rel`.
fn search_finds(home: &Path, query: &str, rel: &str, text: &str) -> bool {
    let out = cli_command(home, &["search", query, "--json", "--k", "10"])
        .output()
        .unwrap();
    serde_json::from_slice::<serde_json::Value>(&out.stdout).is_ok_and(|answer| {
        answer["hits"].as_array().is_some_and(|hits| {
            hits.iter().any(|hit| {
                hit["rel"] == rel && hit["text"].as_str().is_some_and(|t| t.contains(text))
            })
        })
    })
}

/// Whether the database of `collection` has the file `path`, indexed. Asking changes nothing;
/// `search` asks a running session to index a collection that has no database yet.
#[cfg(target_os = "linux")]
fn indexed(collection: &str, path: &str) -> bool {
    ragon_docs::store::open_ro(&ragon_docs::config::db_path(collection))
        .ok()
        .flatten()
        .is_some_and(|conn| {
            conn.query_row(
                "SELECT count(*) FROM documents WHERE path = ? AND status = 'ok'",
                [path],
                |r| r.get::<_, i64>(0),
            )
            .is_ok_and(|n| n == 1)
        })
}

/// A running `ragon-docs session` over a `Documents` folder holding `first.md`, once it has
/// indexed that file.
#[cfg(target_os = "linux")]
fn session_after_its_first_scan(home: &Path, interval_min: u64) -> Killed {
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(home.join("Documents/first.md"), "The kettle is blue.\n").unwrap();
    std::fs::write(
        home.join("config.toml"),
        format!("docs_scan_interval_min = {interval_min}\n"),
    )
    .unwrap();
    let session = Killed(
        cli_command(home, &["session"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_for("the session's first scan", 60, || {
        indexed("documents", "first.md")
    });
    session
}

// Linux only: the session's index runs are admitted against the host's memory, and macOS has no
// file watcher.
#[test]
#[cfg(target_os = "linux")]
fn a_session_indexes_a_new_file_as_it_appears() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    // No interval's scan can come within the test: only the watcher asks for the new file.
    let _session = session_after_its_first_scan(&home, 100_000);
    std::fs::write(home.join("Documents/second.md"), "The teapot is green.\n").unwrap();
    wait_for("the new file", 45, || {
        search_finds(&home, "teapot", "second.md", "The teapot is green.")
    });
}

#[test]
#[cfg(target_os = "linux")]
fn remaining_session_indexes_files_after_first_parent_exits() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    std::fs::write(home.join("Documents/first.md"), "The kettle is blue.").unwrap();

    let parent = || Killed(Command::new("sleep").arg("120").spawn().unwrap());
    let session = |parent: &Child| {
        Killed(
            cli_command(
                &home,
                &["session", "--parent-pid", &parent.id().to_string()],
            )
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
        )
    };
    let mut first_parent = parent();
    let mut first_session = session(&first_parent.0);
    wait_for("the first session's initial scan", 45, || {
        indexed("documents", "first.md")
    });
    let second_parent = parent();
    let mut second_session = session(&second_parent.0);
    // Keep the first keeper alive while the second starts and encounters its lock.
    let startup = std::time::Instant::now();
    while startup.elapsed() < Duration::from_secs(3)
        && second_session.0.try_wait().unwrap().is_none()
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    first_parent.0.kill().unwrap();
    first_parent.0.wait().unwrap();
    wait_for("the first keeper to notice its parent's exit", 15, || {
        first_session.0.try_wait().unwrap().is_some()
    });

    std::fs::write(home.join("Documents/second.md"), "The teapot is green.").unwrap();
    wait_for("the remaining session to index the new file", 30, || {
        assert!(
            second_session.0.try_wait().unwrap().is_none(),
            "the second keeper exited while its parent was still alive"
        );
        indexed("documents", "second.md")
    });
    assert!(search_finds(
        &home,
        "teapot",
        "second.md",
        "The teapot is green."
    ));
}

#[test]
#[cfg(target_os = "linux")]
fn another_session_takes_over_indexing() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    for kill_keeper in [false, true] {
        let (_dir, home) = scratch_home();
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        std::fs::write(home.join("Documents/first.md"), "The kettle is blue.\n").unwrap();
        let parent = || Killed(Command::new("cat").stdin(Stdio::piped()).spawn().unwrap());
        let mut first_parent = parent();
        let second_parent = parent();
        let session = |pid: u32| {
            Killed(
                cli_command(&home, &["session", "--parent-pid", &pid.to_string()])
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        };
        let mut first = session(first_parent.0.id());
        wait_for("the first keeper's scan", 60, || {
            indexed("documents", "first.md")
        });
        let mut second = session(second_parent.0.id());
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert!(second.0.try_wait().unwrap().is_none(), "standby exited");

        if kill_keeper {
            first.0.kill().unwrap();
        } else {
            drop(first_parent.0.stdin.take());
            assert!(first_parent.0.wait().unwrap().success());
        }
        wait_for("the first keeper's exit", 15, || {
            first.0.try_wait().unwrap().is_some()
        });

        std::fs::write(home.join("Documents/second.md"), "The teapot is green.\n").unwrap();
        wait_for("the next keeper's scan", 45, || {
            indexed("documents", "second.md")
        });
        assert!(second.0.try_wait().unwrap().is_none());
    }
}

#[test]
#[cfg(unix)]
fn unreadable_documents_drop_stale_text_and_retry() {
    use std::os::unix::fs::PermissionsExt;

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let folder = home.join("Documents");
    std::fs::create_dir_all(&folder).unwrap();
    let report = folder.join("report.txt");
    let other = folder.join("other.txt");
    std::fs::write(&report, "old quartz passage").unwrap();
    std::fs::write(&other, "temporary emerald passage").unwrap();
    index_fixed(&home, "", false);

    let db = ragon_docs::config::db_path("documents");
    let conn = ragon_docs::store::open_rw(&db).unwrap();
    let doc_id = |path: &str| -> i64 {
        conn.query_row("SELECT id FROM documents WHERE path = ?", [path], |row| {
            row.get(0)
        })
        .unwrap()
    };
    let chunks = |id| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM chunks WHERE doc_id = ?",
            [id],
            |row| row.get(0),
        )
        .unwrap()
    };
    let report_id = doc_id("report.txt");
    let other_id = doc_id("other.txt");
    assert_eq!((chunks(report_id), chunks(other_id)), (1, 1));

    std::fs::write(&report, b"now contains a NUL\0 byte and cannot be indexed").unwrap();
    let permissions = std::fs::metadata(&other).unwrap().permissions();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o0)).unwrap();
    assert!(
        std::fs::File::open(&other).is_err(),
        "run as an unprivileged user"
    );
    index_fixed(&home, "", false);
    assert_eq!((chunks(report_id), chunks(other_id)), (0, 0));
    assert_eq!(doc_id("other.txt"), other_id);

    std::fs::set_permissions(&other, permissions).unwrap();
    index_fixed(&home, "", false);
    assert_eq!(doc_id("other.txt"), other_id);
    assert_eq!(chunks(other_id), 1);
}

#[test]
#[cfg(target_os = "linux")]
fn a_session_scans_again_after_the_scan_interval() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let _session = session_after_its_first_scan(&home, 1);
    // A collection written into docs.toml asks for no run, and its files do not change: only the
    // interval's scan finds them.
    let late = home.join("late");
    std::fs::create_dir_all(&late).unwrap();
    std::fs::write(late.join("third.md"), "The mug is red.\n").unwrap();
    DocsToml::update(|docs| docs.add(&late, Some("late"), &home)).unwrap();
    wait_for("the interval's scan", 100, || indexed("late", "third.md"));
    assert!(search_finds(&home, "mug", "third.md", "The mug is red."));
}

/// The records of a BIFF12 part (MS-XLSB 2.1.4): type and length as base-128 numbers, then data.
fn biff12(records: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, data) in records {
        if *kind < 128 {
            out.push(*kind as u8);
        } else {
            out.extend([(*kind & 0x7f) as u8 | 0x80, (*kind >> 7) as u8]);
        }
        let mut length = data.len();
        loop {
            let low = (length & 0x7f) as u8;
            length >>= 7;
            out.push(if length == 0 { low } else { low | 0x80 });
            if length == 0 {
                break;
            }
        }
        out.extend(data);
    }
    out
}

/// A one-sheet `.xlsb` workbook (MS-XLSB) of text cells.
fn xlsb(sheet: &str, rows: &[[&str; 2]]) -> Vec<u8> {
    let number = |n: usize| (n as u32).to_le_bytes().to_vec();
    let wide = |text: &str| {
        let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        [number(units.len() / 2), units].concat()
    };
    let workbook = biff12(&[
        (0x0083, Vec::new()),
        (0x008F, Vec::new()),
        (
            0x009C,
            [number(0), number(1), wide("rId1"), wide(sheet)].concat(),
        ),
        (0x0090, Vec::new()),
        (0x009D, Vec::new()),
        (0x0084, Vec::new()),
    ]);
    let mut records = vec![
        (0x0081, Vec::new()),
        (
            0x0094,
            [number(0), number(rows.len() - 1), number(0), number(1)].concat(),
        ),
        (0x0091, Vec::new()),
    ];
    for (row, cells) in rows.iter().enumerate() {
        records.push((0x0000, [number(row), vec![0; 13]].concat()));
        for (column, text) in cells.iter().enumerate() {
            records.push((0x0006, [number(column), number(0), wide(text)].concat()));
        }
    }
    records.push((0x0092, Vec::new()));
    records.push((0x0082, Vec::new()));
    let sheet_part = biff12(&records);

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.bin"/></Relationships>"#;
    for (name, data) in [
        ("xl/workbook.bin", workbook.as_slice()),
        ("xl/_rels/workbook.bin.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.bin", sheet_part.as_slice()),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn legacy_xls_and_binary_xlsb_workbooks_are_indexed_searched_and_read() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let root = home.join("Documents");
    std::fs::create_dir_all(&root).unwrap();
    // One sheet `fleet`: Robot, Site; RX-1 Depot; RX-2 Volvo Cars Torslanda.
    std::fs::write(root.join("fleet.xls"), include_bytes!("fixtures/fleet.xls")).unwrap();
    std::fs::write(
        root.join("stock.xlsb"),
        xlsb("Stock", &[["Part", "Shelf"], ["gearbox", "aisle seven"]]),
    )
    .unwrap();
    index_fixed(&home, "", false);
    for (query, file, loc, cell) in [
        (
            "Volvo Cars Torslanda",
            "fleet.xls",
            "sheet fleet, rows 1-3",
            "Site: Volvo Cars Torslanda",
        ),
        (
            "gearbox aisle seven",
            "stock.xlsb",
            "sheet Stock, rows 1-2",
            "Shelf: aisle seven",
        ),
    ] {
        let found = cli(&home, &["search", query, "--json", "--k", "1"]);
        let answer: serde_json::Value = serde_json::from_str(&found).unwrap();
        let hit = &answer["hits"][0];
        assert_eq!(
            (&hit["rel"], &hit["loc"]),
            (&file.into(), &loc.into()),
            "{found}"
        );
        assert!(hit["text"].as_str().unwrap().contains(cell), "{found}");
    }
}

#[test]
#[cfg(unix)]
fn the_pdf_timeout_setting_stops_a_pdf_that_takes_too_long() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    // The call reads the user's home and resolves the protected folders in it.
    let _own = OwnEnv::set(&[("HOME", home.as_os_str())]);
    let work = home.join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("slow.pdf"), pdf(&["Never extracted."])).unwrap();
    // A stand-in extractor that hangs on the one PDF it is given.
    let script = home.join("hanging-extract");
    std::fs::write(
        &script,
        format!(
            r#"#!/usr/bin/env python3
import json, os, sys, time
if sys.argv[1] == "extract-worker":
    for line in open(sys.argv[2]):
        with open(sys.argv[3], "a") as f:
            f.write(json.dumps({{"event": "start", "id": json.loads(line)["id"]}}) + "\n")
    time.sleep(40)
    sys.exit(0)
os.execv({real:?}, [{real:?}] + sys.argv[1:])
"#,
            real = exe()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let host: &'static LocalHost = Box::leak(Box::new(LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    }));
    let env_for = |settings: &Settings| -> anyhow::Result<Env<'static>> {
        let mut env = env(host, &home, script.clone());
        env.settings = settings.clone();
        Ok(env)
    };
    let started = std::time::Instant::now();
    let answer = ragon_docs::pdf_search::PdfSearch::default().call(
        &serde_json::json!({ "source": "slow.pdf", "query": "anything" }),
        &work,
        std::process::id(),
        &[],
        &settings_of("docs_pdf_timeout_s = 1"),
        &env_for,
        None,
    );
    let error = format!(
        "{:#}",
        answer.expect_err("a hung extractor gives no answer")
    );
    assert!(error.contains("timed out after 1 s"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn eviction_holds_the_entry_lock_while_removing() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, _home) = scratch_home();
    let cache = ragon_docs::config::pdf_cache_dir();
    std::fs::create_dir_all(&cache).unwrap();
    let name = "pdf-000000000001";
    let db = ragon_docs::config::db_path(name);
    let lock_path = cache.join(format!("{name}.lock"));
    std::fs::write(&db, "cached").unwrap();
    let gate = std::fs::File::create(cache.join("entries.lock")).unwrap();
    ragon_docs::host::flock(&gate, false).unwrap();
    let opened = std::fs::File::create(&lock_path).unwrap();

    assert_eq!(ragon_docs::pdf_search::evict(0, 1, &[]), 0);
    assert!(db.exists() && lock_path.exists());
    ragon_docs::host::flock(&opened, false).unwrap();
    drop(gate);
    assert_eq!(ragon_docs::pdf_search::evict(0, 1, &[]), 0);
    drop(opened);

    assert_eq!(ragon_docs::pdf_search::evict(0, 1, &[]), 1);
    assert!(!db.exists() && !lock_path.exists());
}

#[test]
#[cfg(target_os = "linux")]
fn extractor_refresh_keeps_unchanged_passages_searchable() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let docs = indexed_collection(&home);
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    run_index(&env(&host, &home, exe()), &docs, None, false).unwrap();
    let conn = ragon_docs::store::open_rw(&ragon_docs::config::db_path("documents")).unwrap();
    let mut versions = ragon_docs::extract::extractor_versions();
    versions.insert("markdown".into(), "old".into());
    ragon_docs::store::set_meta(
        &conn,
        "extractors",
        &serde_json::to_string(&versions).unwrap(),
    )
    .unwrap();
    drop(conn);
    let blocked = NoSystemd(host);
    let mut env = env(&blocked.0, &home, exe());
    env.host = &blocked;
    let result = run_index(&env, &docs, None, false).unwrap();
    assert!(matches!(result[0].1, Outcome::Deferred(_)));
    assert!(search_finds(
        &home,
        "Glaciers",
        "notes.md",
        "Glaciers retreat"
    ));
}

#[test]
#[cfg(unix)]
fn inaccessible_folder_and_root_keep_ids_until_recovery() {
    use std::os::unix::fs::PermissionsExt;
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    let env = env(&host, &home, exe());
    let root = home.join("Documents");
    let folder = root.join("sub");
    std::fs::create_dir(&folder).unwrap();
    std::fs::rename(root.join("note.md"), folder.join("note.md")).unwrap();
    let run = || run_index(&env, &docs, Some("documents"), false).unwrap();
    run();
    let row = || {
        let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
            .unwrap()
            .unwrap();
        conn.query_row("SELECT id,(SELECT count(*) FROM chunks WHERE doc_id=d.id) FROM documents d WHERE path='sub/note.md'", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).unwrap()
    };
    let (id, chunks) = row();
    assert!(chunks > 0);
    let permissions = folder.metadata().unwrap().permissions();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o0)).unwrap();
    assert!(std::fs::read_dir(&folder).is_err());
    run();
    std::fs::set_permissions(&folder, permissions).unwrap();
    assert_eq!(row(), (id, 0));
    run();
    assert_eq!(row(), (id, chunks));
    let away = home.join("away");
    std::fs::rename(&root, &away).unwrap();
    assert!(matches!(run()[0].1, Outcome::Failed(_)));
    assert_eq!(row(), (id, 0));
    std::fs::rename(away, root).unwrap();
    run();
    assert_eq!(row(), (id, chunks));
}

#[test]
fn worker_io_failure_is_retried_without_a_file_change() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (dir, home, docs, host) = one_note();
    let env = env(&host, &home, exe());
    run_index(&env, &docs, None, false).unwrap();
    let db = ragon_docs::config::db_path("documents");
    // A connection for each look: a read holds the index, and the runs between must write it.
    let open = || ragon_docs::store::open_ro(&db).unwrap().unwrap();
    let id: i64 = open()
        .query_row("SELECT id FROM documents WHERE path='note.md'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let jobs = dir.path().join("jobs");
    let events = dir.path().join("events");
    let job = ragon_docs::extract::Job {
        id,
        path: dir.path().join("gone.md"),
        kind: ragon_docs::discover::Kind::Markdown,
        max_pages: None,
    };
    std::fs::write(&jobs, serde_json::to_vec(&job).unwrap()).unwrap();
    ragon_docs::extract::worker(&jobs, &events, dir.path()).unwrap();
    index::index_worker(
        "documents",
        &db,
        &events,
        &HashEmbedder { dim: 64 },
        &ragon_docs::chunk::Words,
        &mut Vec::new(),
    )
    .unwrap();
    let row = || {
        open().query_row("SELECT status,(SELECT count(*) FROM chunks WHERE doc_id=d.id) FROM documents d WHERE id=?", [id], |r| Ok((r.get::<_,String>(0)?, r.get::<_,i64>(1)?))).unwrap()
    };
    assert_eq!(row(), ("unreadable".into(), 0));
    run_index(&env, &docs, None, false).unwrap();
    assert_eq!(row(), ("ok".into(), 1));
}

#[test]
#[cfg(target_os = "linux")]
fn copy_becomes_searchable_when_its_original_changes() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    docs.save().unwrap();
    let env = env(&host, &home, exe());
    let folder = home.join("Documents");
    std::fs::copy(folder.join("note.md"), folder.join("note (1).md")).unwrap();
    let run = || run_index(&env, &docs, None, false).unwrap();
    run();
    let status = || {
        // Opened for each look: a read holds the index, and the run between must write it.
        let conn = ragon_docs::store::open_ro(&ragon_docs::config::db_path("documents"))
            .unwrap()
            .unwrap();
        conn.query_row(
            "SELECT status FROM documents WHERE path='note (1).md'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(status(), "duplicate");
    std::fs::write(folder.join("note.md"), "A different passage").unwrap();
    run();
    assert_eq!(status(), "ok");
    assert!(search_finds(
        &home,
        "kettle",
        "note (1).md",
        "kettle is blue"
    ));
}

#[test]
#[cfg(target_os = "linux")]
fn refused_rebuild_preserves_existing_passages() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    docs.save().unwrap();
    let env = env(&host, &home, exe());
    run_index(&env, &docs, None, false).unwrap();
    let check = || assert!(search_finds(&home, "kettle", "note.md", "kettle is blue"));
    check();
    let root = home.join("Documents");
    let away = home.join("away");
    std::fs::rename(&root, &away).unwrap();
    assert!(matches!(
        run_index(&env, &docs, Some("documents"), true).unwrap()[0].1,
        Outcome::Failed(_)
    ));
    std::fs::rename(away, root).unwrap();
    check();
    let out = cli_command(&home, &["index", "--collection", "documents", "--rebuild"])
        .env(TEST_AVAILABLE, "4")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("deferred: memory"));
    check();
}

#[test]
fn over_cap_scan_only_removes_deleted_documents() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    let mut env = env(&host, &home, exe());
    run_index(&env, &docs, None, false).unwrap();
    let db = ragon_docs::config::db_path("documents");
    let counts = || {
        // Opened for each look: a read holds the index, and the run between must write it.
        let conn = ragon_docs::store::open_ro(&db).unwrap().unwrap();
        conn.query_row(
            "SELECT (SELECT count(*) FROM documents), (SELECT count(*) FROM chunks)",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap()
    };
    assert_eq!(counts(), (1, 1));
    env.settings.max_index_gb = 0.000001;
    std::fs::remove_file(home.join("Documents/note.md")).unwrap();
    std::fs::write(home.join("Documents/new.md"), "different").unwrap();
    assert!(matches!(
        run_index(&env, &docs, Some("documents"), false).unwrap()[0].1,
        Outcome::Deferred(_)
    ));
    assert_eq!(counts(), (0, 0));
}

#[test]
fn rebuild_reads_new_passages_after_a_hot_journal() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    docs.save().unwrap();
    let env = env(&host, &home, exe());
    let run = |rebuild| run_index(&env, &docs, Some("documents"), rebuild).unwrap();
    assert_eq!(run(false)[0].1, Outcome::Ok);
    let db = ragon_docs::config::db_path("documents");
    // Dirty the old passage page first, then spill the cache before exiting without rollback.
    let writer = Command::new("python3")
        .args([
            "-c",
            r#"
import os, sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
conn.executescript("""
PRAGMA journal_mode=DELETE;
PRAGMA synchronous=FULL;
PRAGMA cache_size=2;
BEGIN IMMEDIATE;
UPDATE chunks SET text='uncommitted';
CREATE TABLE scratch(payload BLOB);
INSERT INTO scratch VALUES(zeroblob(1048576));
""")
os._exit(0)
"#,
        ])
        .arg(&db)
        .status()
        .unwrap();
    assert!(writer.success());
    let journal = std::fs::read(db.with_extension("db-journal")).unwrap();
    assert!(
        journal.len() > 512 && journal.starts_with(&[0xd9, 0xd5, 5, 0xf9, 0x20, 0xa1, 0x63, 0xd7])
    );
    std::fs::write(home.join("Documents/note.md"), "Copper lanterns glow.").unwrap();
    assert_eq!(run(true)[0].1, Outcome::Ok);
    assert!(search_finds(
        &home,
        "lanterns",
        "note.md",
        "Copper lanterns glow"
    ));
}

#[test]
#[cfg(unix)]
fn rebuild_skips_an_unreadable_subfolder_but_refuses_an_unreadable_root() {
    use std::os::unix::fs::PermissionsExt;
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    docs.save().unwrap();
    let env = env(&host, &home, exe());
    let root = home.join("Documents");
    let folder = root.join("private");
    std::fs::create_dir(&folder).unwrap();
    let rebuild_with_unreadable = |path: &Path| {
        let saved = path.metadata().unwrap().permissions();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o0)).unwrap();
        let unreadable = std::fs::read_dir(path).is_err();
        let result = run_index(&env, &docs, Some("documents"), true);
        std::fs::set_permissions(path, saved).unwrap();
        assert!(unreadable);
        result.unwrap().remove(0).1
    };
    assert_eq!(rebuild_with_unreadable(&folder), Outcome::Ok);
    assert!(matches!(rebuild_with_unreadable(&root), Outcome::Failed(_)));
    assert!(search_finds(&home, "kettle", "note.md", "kettle is blue"));
}

#[test]
#[cfg(target_os = "linux")]
fn a_search_names_an_interrupted_collection_and_still_searches_the_others() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, mut docs, host) = one_note();
    std::fs::create_dir_all(home.join("Downloads")).unwrap();
    std::fs::write(home.join("Downloads/list.md"), "The ladder is green.\n").unwrap();
    docs.ensure_defaults(&home);
    docs.save().unwrap();
    let env = env(&host, &home, exe());
    for (name, outcome) in index::run(&env, &docs, None, false).unwrap() {
        assert_eq!(outcome, Outcome::Ok, "{name}");
    }
    // A writer that dies in mid-write; the small cache makes its pages reach the file.
    let writer = Command::new("python3")
        .args([
            "-c",
            r#"
import os, sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
conn.executescript("""
PRAGMA cache_size=2;
BEGIN IMMEDIATE;
UPDATE documents SET status='pending';
CREATE TABLE scratch(payload BLOB);
INSERT INTO scratch VALUES(zeroblob(1048576));
""")
os._exit(0)
"#,
        ])
        .arg(ragon_docs::config::db_path("downloads"))
        .status()
        .unwrap();
    assert!(writer.success());
    let search = |args: &[&str]| {
        let out = cli_command(&home, &[&["search", "kettle", "--json"], args].concat())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let all = search(&[]);
    assert!(
        all.contains("note.md") && all.contains("interrupted"),
        "{all}"
    );
    let other = search(&["--collection", "documents"]);
    assert!(
        other.contains("note.md") && !other.contains("interrupted"),
        "{other}"
    );
    let broken = search(&["--collection", "downloads"]);
    assert!(broken.contains("interrupted"), "{broken}");
}

/// Runs `sql` in a process that dies before it commits: a hot journal stays beside `db`.
#[cfg(target_os = "linux")]
fn die_in_mid_write(db: &Path, sql: &str) {
    let writer = Command::new("python3")
        .args([
            "-c",
            "import os, sqlite3, sys\nconn = sqlite3.connect(sys.argv[1])\n\
             conn.executescript('PRAGMA cache_size=2; BEGIN IMMEDIATE;' + sys.argv[2])\nos._exit(0)",
        ])
        .arg(db)
        .arg(sql)
        .status()
        .unwrap();
    assert!(writer.success());
    assert!(db.with_extension("db-journal").is_file());
}

/// A `pdf_search` cache entry holding one document of `status`, then an interrupted write.
#[cfg(target_os = "linux")]
fn interrupted_entry(name: &str, status: &str) -> PathBuf {
    let db = ragon_docs::config::db_path(name);
    let conn = ragon_docs::store::open_rw(&db).unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO documents(path, kind, size, mtime_ns, status, title) VALUES ('a.pdf', 'pdf', 1, 0, '{status}', 'a')"
    ))
    .unwrap();
    drop(conn);
    die_in_mid_write(
        &db,
        "UPDATE documents SET title='b'; CREATE TABLE scratch(payload BLOB); \
         INSERT INTO scratch VALUES(zeroblob(1048576));",
    );
    db
}

/// Only the holder of the entry's lock rolls a hot journal back; a waiter polls.
#[test]
#[cfg(target_os = "linux")]
fn a_waiter_leaves_an_interrupted_pdf_index_to_the_lock_holder() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let name = "pdf-0123456789ab";
    let db = interrupted_entry(name, "ok");
    let journal = db.with_extension("db-journal");
    let holder = std::fs::File::create(db.with_extension("lock")).unwrap();
    ragon_docs::host::flock(&holder, false).unwrap();
    std::thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            let host = LocalHost {
                dir: home.join("locks"),
                started: Mutex::new(Vec::new()),
            };
            let env = env(&host, &home, exe());
            index::index_file(
                &env,
                name,
                "a.pdf",
                "a",
                &home.join("none"),
                None,
                Duration::ZERO,
            )
        });
        std::thread::sleep(Duration::from_millis(500));
        let kept = journal.is_file();
        let waiting = !waiter.is_finished();
        drop(holder);
        let indexed = waiter.join().unwrap().unwrap();
        assert!(kept, "the waiter rolled the journal back without the lock");
        assert!(waiting, "the waiter did not wait for the lock");
        assert!(matches!(indexed, index::FileIndexed::Ready(None)));
    });
    assert!(!journal.exists(), "the lock holder recovers the entry");
}

/// The rolled-back entry has no text and there is no copy: the answer says what to do.
#[test]
#[cfg(target_os = "linux")]
fn an_interrupted_entry_without_text_or_copy_asks_for_the_pdf_again() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let name = "pdf-0123456789ab";
    interrupted_entry(name, "pending");
    let host = LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    };
    let env = env(&host, &home, exe());
    let indexed = index::index_file(
        &env,
        name,
        "a.pdf",
        "a",
        Path::new("/nonexistent"),
        None,
        Duration::ZERO,
    )
    .unwrap();
    assert!(matches!(indexed, index::FileIndexed::MissingText));
}

/// A long-lived searcher sees a journal that changed neither the size nor the time of the file.
#[test]
#[cfg(target_os = "linux")]
fn a_kept_searcher_notes_a_collection_interrupted_since_it_was_opened() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, mut docs, host) = one_note();
    std::fs::create_dir_all(home.join("Downloads")).unwrap();
    std::fs::write(home.join("Downloads/list.md"), "The ladder is green.\n").unwrap();
    docs.ensure_defaults(&home);
    let env = env(&host, &home, exe());
    for (name, outcome) in run_index(&env, &docs, None, false).unwrap() {
        assert_eq!(outcome, Outcome::Ok, "{name}");
    }
    let db = ragon_docs::config::db_path("downloads");
    let conn = ragon_docs::store::open_rw(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE filler(payload BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 100)
         INSERT INTO filler SELECT zeroblob(3000) FROM n;",
    )
    .unwrap();
    drop(conn);
    let collections = docs.enabled().cloned().collect::<Vec<_>>();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let before = std::fs::metadata(&db).unwrap();
    die_in_mid_write(&db, "UPDATE filler SET payload = randomblob(3000);");
    std::fs::File::options()
        .write(true)
        .open(&db)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    assert_eq!(std::fs::metadata(&db).unwrap().len(), before.len());
    searcher.refresh(&collections).unwrap();
    let answer = searcher
        .search("kettle", 5, &Filters::default(), None, 1.0)
        .expect("the other collection is still searched");
    assert!(!answer.hits.is_empty());
    assert!(
        answer.notes.iter().any(|n| n.contains("interrupted")),
        "{:?}",
        answer.notes
    );
}

/// The writer dies after the searcher looked at its collections and before it searches them.
#[test]
#[cfg(target_os = "linux")]
fn a_collection_interrupted_after_the_look_is_named_and_the_others_are_searched() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, mut docs, host) = one_note();
    std::fs::create_dir_all(home.join("Downloads")).unwrap();
    std::fs::write(home.join("Downloads/list.md"), "The kettle is green.\n").unwrap();
    docs.ensure_defaults(&home);
    let env = env(&host, &home, exe());
    for (name, outcome) in run_index(&env, &docs, None, false).unwrap() {
        assert_eq!(outcome, Outcome::Ok, "{name}");
    }
    let collections = docs.enabled().cloned().collect::<Vec<_>>();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let whole = searcher
        .search("kettle", 5, &Filters::default(), None, 1.0)
        .unwrap();
    assert!(whole.hits.iter().any(|h| h.collection == "downloads"));
    // Between two calls the kept connections stop no writer: this one reaches the file.
    die_in_mid_write(
        &ragon_docs::config::db_path("downloads"),
        "UPDATE documents SET title='b'; CREATE TABLE scratch(payload BLOB); \
         INSERT INTO scratch VALUES(zeroblob(1048576));",
    );
    let answer = searcher
        .search("kettle", 5, &Filters::default(), None, 1.0)
        .expect("the other collection is still searched");
    assert!(answer.hits.iter().any(|h| h.collection == "documents"));
    assert!(
        answer.notes.iter().any(|n| n.contains("interrupted")),
        "{:?}",
        answer.notes
    );
    // A failed search lets go of the databases too.
    let bad = Filters {
        path_glob: Some("[".into()),
        ..Filters::default()
    };
    assert!(searcher.search("kettle", 5, &bad, None, 1.0).is_err());
    assert!(searcher.opened().iter().all(|o| o.conn.is_autocommit()));
}

/// A database put in another's place, with the same size and time, is opened anew.
#[test]
#[cfg(target_os = "linux")]
fn a_kept_searcher_reopens_a_replaced_database() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home, docs, host) = one_note();
    let env = env(&host, &home, exe());
    for (name, outcome) in index::run(&env, &docs, None, false).unwrap() {
        assert_eq!(outcome, Outcome::Ok, "{name}");
    }
    let db = ragon_docs::config::db_path("documents");
    let set = |path: &Path, value: &str| {
        let conn = ragon_docs::store::open_rw(path).unwrap();
        ragon_docs::store::set_meta(&conn, "probe", value).unwrap();
    };
    set(&db, "old");
    let collections = docs.enabled().cloned().collect::<Vec<_>>();
    let mut searcher = Searcher::default();
    searcher.refresh(&collections).unwrap();
    let before = std::fs::metadata(&db).unwrap();
    let other = db.with_extension("new");
    std::fs::copy(&db, &other).unwrap();
    set(&other, "new");
    std::fs::File::options()
        .write(true)
        .open(&other)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    assert_eq!(std::fs::metadata(&other).unwrap().len(), before.len());
    std::fs::rename(&other, &db).unwrap();
    searcher.refresh(&collections).unwrap();
    let opened = searcher
        .opened()
        .iter()
        .find(|o| o.collection.name == "documents")
        .unwrap();
    assert_eq!(
        ragon_docs::store::get_meta(&opened.conn, "probe")
            .unwrap()
            .as_deref(),
        Some("new")
    );
}

#[test]
#[cfg(unix)]
fn a_failed_embed_worker_preserves_the_remembered_pdf() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let fetch = fake_fetch(&home);
    let _own = OwnEnv::set(&[
        ("HOME", home.as_os_str()),
        (
            "DREAMFERENCE_CONFIG_PATH",
            home.join("no-config").as_os_str(),
        ),
        ("XDG_RUNTIME_DIR", home.join("run").as_os_str()),
        ("DREAMFERENCE_RAGON_AIRGAPPED", "off".as_ref()),
        ("RAGON_FETCH_BIN", fetch.as_os_str()),
    ]);
    let url = "https://example.org/paper.pdf";
    let source = home.join("web/paper.pdf");
    std::fs::write(&source, pdf(&["A cached paper."])).unwrap();
    let sha =
        ragon_docs::pdf_search::copy_checked(&source, &home.join("copy.pdf"), 1 << 20).unwrap();
    let db = ragon_docs::config::db_path(&ragon_docs::pdf_search::entry_name(&sha));
    let conn = ragon_docs::store::open_rw(&db).unwrap();
    conn.execute(
        "INSERT INTO documents(path, kind, size, mtime_ns, pages, status)
         VALUES (?1, 'pdf', 1, 0, 1, 'ok')",
        [url],
    )
    .unwrap();
    drop(conn);

    let worker = home.join("worker");
    std::fs::write(
        &worker,
        "#!/usr/bin/env python3\nimport sqlite3, sys\n\
         db = sqlite3.connect(sys.argv[sys.argv.index('--db') + 1], isolation_level=None)\n\
         db.execute(\"UPDATE documents SET status = 'pending'\")\nsys.exit(1)\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let host: &'static LocalHost = Box::leak(Box::new(LocalHost {
        dir: home.join("locks"),
        started: Mutex::new(Vec::new()),
    }));
    let env_for = |settings: &Settings| {
        let mut env = env(host, &home, worker.clone());
        env.settings = settings.clone();
        Ok(env)
    };
    let args = serde_json::json!({ "source": url, "query": "paper" });
    let settings = Settings::default();
    let mut pdf = ragon_docs::pdf_search::PdfSearch::default();
    let mut ask = || {
        pdf.call(
            &args,
            &home,
            std::process::id(),
            &[],
            &settings,
            &env_for,
            None,
        )
    };
    assert!(ask().unwrap().starts_with("PDF: "));
    std::fs::remove_file(source).unwrap();

    let conn = ragon_docs::store::open_rw(&db).unwrap();
    conn.execute(
        "INSERT INTO chunks(doc_id, ord, loc, heading, text) VALUES (1, 0, 'p.1', '', 'A cached paper.')",
        [],
    )
    .unwrap();
    let error = ask().unwrap_err();
    assert!(error.to_string().starts_with("failed:"), "{error:#}");
    conn.execute_batch("UPDATE documents SET status = 'ok'; DELETE FROM chunks;")
        .unwrap();
    drop(conn);
    assert!(ask().unwrap().starts_with("PDF: "));
    let fetches = std::fs::read_to_string(home.join("fetched.log")).unwrap();
    assert!(fetches.lines().eq([url]), "{fetches:?}");
}

#[test]
fn the_prompt_distinguishes_an_unreadable_index_from_a_pending_index() {
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let collection = ragon_docs::collections::Collection::new("documents", home);
    let show = || ragon_docs::prompt::block(std::slice::from_ref(&collection), true);
    assert!(show().contains("documents (being indexed)"));
    let db = ragon_docs::config::db_path("documents");
    let conn = ragon_docs::store::open_rw(&db).unwrap();
    conn.execute_batch("ALTER TABLE documents RENAME TO saved_documents;")
        .unwrap();
    drop(conn);
    let block = show();
    assert!(block.contains("documents (index unreadable)"), "{block}");
}

#[test]
fn search_embeds_before_locking_a_collection() {
    use ragon_docs::embed::Embed;

    struct WritesDuringEmbedding(PathBuf);
    impl Embed for WritesDuringEmbedding {
        fn dim(&self) -> usize {
            1
        }
        fn name(&self) -> &str {
            "test"
        }
        fn embed(&self, _: &str) -> anyhow::Result<Vec<f32>> {
            let conn = rusqlite::Connection::open(&self.0)?;
            conn.busy_timeout(Duration::ZERO)?;
            conn.execute_batch("BEGIN EXCLUSIVE; ROLLBACK;")?;
            Ok(vec![1.0])
        }
    }

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let db = ragon_docs::config::db_path("documents");
    drop(ragon_docs::store::open_rw(&db).unwrap());
    let mut searcher = Searcher::default();
    searcher
        .refresh(&[ragon_docs::collections::Collection::new("documents", home)])
        .unwrap();
    searcher
        .search(
            "kettle",
            5,
            &Filters::default(),
            Some(&WritesDuringEmbedding(db)),
            1.0,
        )
        .expect("a writer can acquire an exclusive lock during embedding");
}

/// A searcher keeps the vectors it read; a document that waits for its index again is no hit for them.
#[test]
fn a_document_that_waits_again_is_no_hit_of_the_kept_vectors() {
    use ragon_docs::embed::Embed;

    struct OneWay;
    impl Embed for OneWay {
        fn dim(&self) -> usize {
            1
        }
        fn name(&self) -> &str {
            "test"
        }
        fn embed(&self, _: &str) -> anyhow::Result<Vec<f32>> {
            Ok(vec![1.0])
        }
    }

    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let conn = ragon_docs::store::open_rw(&ragon_docs::config::db_path("documents")).unwrap();
    conn.execute_batch(
        "INSERT INTO documents(id, path, title, kind, size, mtime_ns, status)
         VALUES (1, 'a.txt', 'A', 'text', 1, 0, 'ok');
         INSERT INTO chunks(id, doc_id, ord, loc, heading, text)
         VALUES (1, 1, 0, 'lines 1-1', '', 'the old text');",
    )
    .unwrap();
    conn.execute(
        "UPDATE chunks SET vector = ?",
        [1.0f32.to_le_bytes().as_slice()],
    )
    .unwrap();
    let mut searcher = Searcher::default();
    searcher
        .refresh(&[ragon_docs::collections::Collection::new("documents", home)])
        .unwrap();
    // No word of the question is in the text: only the vectors can find it.
    let mut hits = || {
        searcher
            .search("kettle", 5, &Filters::default(), Some(&OneWay), 1.0)
            .unwrap()
            .hits
            .len()
    };
    assert_eq!(hits(), 1);
    conn.execute("UPDATE documents SET status = 'pending'", [])
        .unwrap();
    assert_eq!(hits(), 0, "the text of a pending document was shown");
}

#[test]
fn search_releases_a_collection_before_waiting_for_the_next() {
    use rusqlite::Connection;
    use std::cell::{Cell, RefCell};

    thread_local! {
        static PROBE: RefCell<Option<Connection>> = const { RefCell::new(None) };
        static EXCLUSIVE: Cell<Option<bool>> = const { Cell::new(None) };
    }
    let _turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    let (_dir, home) = scratch_home();
    let first = ragon_docs::config::db_path("first");
    let second = ragon_docs::config::db_path("second");
    let probe = ragon_docs::store::open_rw(&first).unwrap();
    probe.busy_timeout(Duration::ZERO).unwrap();
    let writer = ragon_docs::store::open_rw(&second).unwrap();
    let mut searcher = Searcher::default();
    searcher
        .refresh(
            &["first", "second"]
                .map(|name| ragon_docs::collections::Collection::new(name, home.clone())),
        )
        .unwrap();
    writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
    PROBE.with(|slot| slot.replace(Some(probe)));
    searcher.opened()[1]
        .conn
        .busy_handler(Some(|_| {
            PROBE.with(|slot| {
                let probe = slot.borrow_mut().take().unwrap();
                EXCLUSIVE.with(|status| {
                    status.set(Some(
                        probe.execute_batch("BEGIN EXCLUSIVE; ROLLBACK;").is_ok(),
                    ));
                });
            });
            false
        }))
        .unwrap();
    let answer = searcher
        .search("kettle", 5, &Filters::default(), None, 1.0)
        .unwrap();
    assert!(answer.notes.iter().any(|note| note.contains("second")));
    assert_eq!(
        EXCLUSIVE.with(|status| status.take()),
        Some(true),
        "the first database must be available while the second is busy"
    );
}
