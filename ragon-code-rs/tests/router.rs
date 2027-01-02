//! The router against recorded stores (spec §12): answers on an unchanged tree, and the changed
//! set of §7.3 after edits, deletions, a lost snapshot commit and an oversized change.

mod common;

use common::{fixture, git};
use ragon_code::manifest::Manifest;

fn shapes_store(f: &common::Fixture) -> std::path::PathBuf {
    let dir = f.repo.scip_dir();
    dir.join(&Manifest::load(&dir).runs["scip-python:shapes"].store)
}

fn rows<'a>(out: &'a str, tag: &str) -> Vec<&'a str> {
    out.lines()
        .filter(|l| l.starts_with(&format!("{tag} ")) && !l.starts_with(&format!("{tag} =")))
        .collect()
}

#[test]
fn forget_reports_a_graph_removal_error() {
    let f = fixture();
    std::fs::remove_file(&f.graph_db).unwrap();
    std::fs::create_dir(&f.graph_db).unwrap();

    let (code, out) = f.run(&["forget"]);
    assert_ne!(code, 0, "{out}");
    assert!(out.contains("removing graph file"), "{out}");
    assert!(!out.contains("forgot the index"), "{out}");
}

#[test]
fn unchanged_tree_is_all_exact_and_says_so() {
    let f = fixture();
    let (code, out) = f.run(&["refs", "make_circle"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("changed since snapshot: 0 files\n"), "{out}");
    assert_eq!(rows(&out, "exact").len(), 6, "{out}");
    assert!(
        rows(&out, "heuristic").is_empty() && !out.contains("heuristic (text) "),
        "{out}"
    );
    assert!(!out.contains("re-index requested"), "{out}");
}

#[test]
fn disabled_index_has_no_prompt_block_or_tool_advertisement() {
    let f = fixture();
    let config = f.home.join(".config/dreamference/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();

    let (code, enabled) = f.run(&["prompt-block", "--tools"]);
    assert_eq!(code, 0, "{enabled}");
    assert!(enabled.contains("# Code navigation") && enabled.contains("code_refs"));

    std::fs::write(&config, "code_index_enabled = false\n").unwrap();
    for args in [&["prompt-block"][..], &["prompt-block", "--tools"]] {
        let (code, disabled) = f.run(args);
        assert_eq!(code, 0, "{disabled}");
        assert!(disabled.is_empty(), "{disabled}");
    }
}

#[test]
fn method_calls_through_an_instance_are_exact() {
    // The graph has no edge for `circle.area()` in report.py or `make_circle(3.0).area()` in
    // cli.py (the 52% case, §2); scip-python resolves both.
    let f = fixture();
    let (_, out) = f.run(&["refs", "geometry.Circle.area"]);
    assert!(out.contains("exact shapes/report.py:9"), "{out}");
    assert!(out.contains("exact shapes/cli.py:9"), "{out}");
}

#[test]
fn references_added_since_the_snapshot_are_never_silent() {
    let f = fixture();
    f.append(
        "shapes/report.py",
        "\n\ndef extra():\n    return make_circle(2.0)\n",
    );
    f.write(
        "shapes/extra.py",
        "from shapes.geometry import make_circle\n\nCIRCLE = make_circle(5.0)\n",
    );
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(
        out.contains("changed since snapshot: 2 files, all searched"),
        "{out}"
    );
    assert!(
        out.contains("heuristic (text) shapes/report.py:17"),
        "{out}"
    );
    assert!(out.contains("heuristic (text) shapes/extra.py:1"), "{out}");
    assert!(out.contains("heuristic (text) shapes/extra.py:3"), "{out}");
    // Files that did not change keep their exact rows.
    assert!(out.contains("exact shapes/cli.py:9"), "{out}");
    assert!(out.contains("re-index requested"), "{out}");
    // The request is one fixed word.
    let requests = std::fs::read_to_string(f.repo.state_dir().join("code_index.requests")).unwrap();
    assert!(requests.lines().all(|l| l == "index"), "{requests}");
}

/// A repository that is never indexed says why, and no re-index is asked for or promised (#4362).
#[test]
fn a_held_repository_is_reported_and_never_queued() {
    let f = fixture();
    f.write("dreamference.toml", "code_index_max_files = 1\n");
    f.append(
        "shapes/report.py",
        "\n\ndef extra():\n    return make_circle(2.0)\n",
    );
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(out.contains("more than 1 files, never indexed"), "{out}");
    assert!(!out.contains("re-index requested"), "{out}");
    assert!(!out.contains("next launch"), "{out}");
    assert!(!f.repo.state_dir().join("code_index.requests").exists());
}

#[test]
fn committed_edits_count_too() {
    let f = fixture();
    f.write(
        "shapes/extra.py",
        "from shapes.geometry import make_circle\n\nCIRCLE = make_circle(5.0)\n",
    );
    f.commit("add extra");
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(
        out.contains("changed since snapshot: 1 files, all searched"),
        "{out}"
    );
    assert!(out.contains("heuristic (text) shapes/extra.py:3"), "{out}");
}

/// Records that the graph was indexed at HEAD, with `path` as it is now.
fn graph_reindexed_after(f: &common::Fixture, path: &str) {
    let head = git(&f.repo.root, &["rev-parse", "HEAD"]);
    let stamp = ragon_code::manifest::FileStamp::of(&f.repo.root.join(path)).unwrap();
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute(
            "UPDATE file_hashes SET sha256 = ?1, mtime_ns = ?2, size = ?3 WHERE rel_path = ?4",
            rusqlite::params![stamp.sha256, stamp.mtime_ns, stamp.size as i64, path],
        )
        .unwrap();
    let dir = f.repo.scip_dir();
    let mut graph = ragon_code::manifest::GraphSnapshot::load(&dir).unwrap();
    graph.commit = Some(head);
    graph.save(&dir).unwrap();
}

#[test]
fn a_file_stale_for_scip_but_fresh_for_the_graph_is_still_searched() {
    // The graph has been re-indexed since report.py changed, and still has no edge for
    // `circle.area()` there (the 58% case); the SCIP snapshot is older than the file. Only the
    // text search can report the call.
    let f = fixture();
    f.append("shapes/report.py", "\n# edited after the SCIP snapshot\n");
    f.commit("edit report");
    graph_reindexed_after(&f, "shapes/report.py");
    let (_, out) = f.run(&["refs", "geometry.Circle.area"]);
    assert!(
        out.contains("changed since snapshot: 1 files, all searched"),
        "{out}"
    );
    assert!(out.contains("heuristic (text) shapes/report.py:9"), "{out}");
    assert!(
        !out.contains("exact shapes/report.py"),
        "stale SCIP rows must not be served: {out}"
    );
    assert!(out.contains("exact shapes/cli.py:9"), "{out}");
}

#[test]
fn rows_in_deleted_files_are_dropped_and_counted() {
    let f = fixture();
    std::fs::remove_file(f.repo.root.join("shapes/cli.py")).unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(!out.contains("shapes/cli.py"), "{out}");
    assert!(
        out.contains("dropped 2 rows in files deleted since the snapshot"),
        "{out}"
    );
    assert!(out.contains("changed since snapshot: 1 files"), "{out}");
}

#[cfg(unix)]
#[test]
fn unreadable_changed_file_reports_partial_scan() {
    use std::os::unix::fs::PermissionsExt;

    let f = fixture();
    f.append("shapes/report.py", "\nHIDDEN = make_circle(2)\n");
    f.write("shapes/extra.py", "VISIBLE = make_circle(3)\n");
    let path = f.repo.root.join("shapes/report.py");
    let permissions = std::fs::metadata(&path).unwrap().permissions();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let access = std::fs::File::open(&path);
    let (_, out) = f.run(&["refs", "make_circle"]);
    std::fs::set_permissions(&path, permissions).unwrap();
    assert_eq!(
        access.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(out.contains("heuristic (text) shapes/extra.py:1"), "{out}");
    assert!(
        out.contains("not checked") && out.contains("shapes/report.py"),
        "{out}"
    );
    assert!(!out.contains("all searched"), "{out}");
}

#[test]
fn a_file_replaced_by_a_directory_is_counted_as_deleted() {
    let f = fixture();
    let path = f.repo.root.join("shapes/cli.py");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(!out.contains("exact shapes/cli.py:"), "{out}");
    assert!(
        out.contains("dropped 2 rows in files deleted since the snapshot"),
        "{out}"
    );
}

#[test]
fn too_many_changed_files_print_not_checked() {
    let f = fixture();
    f.append("shapes/report.py", "\nX = make_circle(1)\n");
    f.write("shapes/extra.py", "Y = make_circle(1)\n");
    let config = f.dir.path().join("dreamference.toml");
    std::fs::write(&config, "code_index_scan_max_files = 1\n").unwrap();
    let (_, out) = f.run_env(
        &["refs", "make_circle"],
        &[("DREAMFERENCE_CONFIG_PATH", config.to_str().unwrap())],
    );
    assert!(
        out.contains("changed since snapshot: 2 files, not searched"),
        "{out}"
    );
    assert!(
        out.contains("not checked 2 changed files were not searched"),
        "{out}"
    );
    assert!(!out.contains("heuristic (text)"), "{out}");
}

#[test]
fn a_lost_snapshot_commit_falls_back_to_stat() {
    let f = fixture();
    f.write("shapes/extra.py", "Y = make_circle(1)\n");
    let dir = f.repo.scip_dir();
    let mut manifest = Manifest::load(&dir);
    for entry in manifest.runs.values_mut() {
        entry.commit = Some("0".repeat(40));
    }
    manifest.save(&dir).unwrap();
    let mut graph = ragon_code::manifest::GraphSnapshot::load(&dir).unwrap();
    graph.commit = Some("1".repeat(40));
    graph.save(&dir).unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(out.contains("heuristic (text) shapes/extra.py:1"), "{out}");
    assert!(
        out.contains("changed since snapshot: 1 files, all searched"),
        "{out}"
    );
    assert!(out.contains("freshness was checked file by file"), "{out}");
    assert_eq!(rows(&out, "exact").len(), 6, "{out}");
}

#[test]
fn ambiguous_names_are_listed_not_guessed() {
    let f = fixture();
    let (_, out) = f.run(&["refs", "area"]);
    assert!(out.contains("(ambiguous)"), "{out}");
    assert_eq!(
        out.lines()
            .filter(|l| l.starts_with("  ") && l.contains(".area"))
            .count(),
        5,
        "{out}"
    );
    assert!(rows(&out, "exact").is_empty(), "{out}");
    // A location names one definition.
    let (_, out) = f.run(&["refs", "shapes/geometry.py:12"]);
    assert!(out.contains("refs shapes.geometry.Circle.area"), "{out}");
    assert!(out.contains("exact shapes/report.py:9"), "{out}");
}

#[test]
fn rust_trait_calls_and_implementations() {
    let f = fixture();
    let (_, out) = f.run(&["refs", "Shape::area"]);
    assert!(out.contains("exact geom/src/lib.rs:9"), "{out}");
    let (_, out) = f.run(&["impl", "Shape"]);
    assert!(
        out.contains("exact geom/src/shapes.rs:7") && out.contains("exact geom/src/shapes.rs:23"),
        "{out}"
    );
    let (_, out) = f.run(&["impl", "Shape::area"]);
    assert!(
        out.contains("exact geom/src/shapes.rs:18") && out.contains("exact geom/src/shapes.rs:28"),
        "{out}"
    );
}

#[test]
fn callers_and_callees() {
    let f = fixture();
    let (_, out) = f.run(&["callers", "geometry.Circle.area"]);
    assert!(
        out.contains("exact shapes/cli.py:9  in shapes.cli.main"),
        "{out}"
    );
    assert!(
        out.contains("exact shapes/report.py:9  in shapes.report.summary"),
        "{out}"
    );
    let (_, out) = f.run(&["callees", "summary"]);
    for callee in [
        "make_circle",
        "geometry.Square",
        "Circle.area",
        "Square.area",
    ] {
        assert!(out.contains(callee), "{callee}: {out}");
    }
}

#[test]
fn a_definition_written_since_the_snapshot_is_found() {
    let f = fixture();
    f.write(
        "shapes/hexagon.py",
        "class Hexagon:\n    def area(self):\n        return 6\n",
    );
    let (_, out) = f.run(&["def", "Hexagon"]);
    assert!(
        out.contains("heuristic (text) shapes/hexagon.py:1"),
        "{out}"
    );
    let (_, out) = f.run(&["def", "make_circle"]);
    assert!(out.contains("exact shapes/geometry.py:26"), "{out}");
    assert!(
        !out.contains("heuristic (text)"),
        "a use is not a definition: {out}"
    );
}

#[test]
fn output_is_bounded_and_pages_are_stable() {
    let f = fixture();
    let calls: String = (0..500)
        .map(|i| format!("C{i} = make_circle({i})\n"))
        .collect();
    f.write(
        "shapes/many.py",
        &format!("from shapes.geometry import make_circle\n{calls}"),
    );
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(
        out.contains("showing 40 from 0; next: --offset 40 --cursor "),
        "{out}"
    );
    let summary = out
        .lines()
        .skip_while(|l| !l.starts_with("by file"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .count();
    assert!(summary <= 15, "{out}");
    let row_lines: Vec<&str> = out
        .lines()
        .filter(|l| {
            (l.starts_with("exact ") && !l.starts_with("exact ="))
                || l.starts_with("heuristic ") && !l.starts_with("heuristic =")
        })
        .collect();
    assert_eq!(row_lines.len(), 40, "{out}");
    // Exact rows come first even though text rows outnumber them.
    assert!(row_lines[0].starts_with("exact "), "{out}");
    let cursor = out
        .split("--cursor ")
        .nth(1)
        .unwrap()
        .split(')')
        .next()
        .unwrap()
        .to_string();
    let (_, page2) = f.run(&["refs", "make_circle", "--offset", "40", "--cursor", &cursor]);
    let second: Vec<&str> = page2
        .lines()
        .filter(|l| l.starts_with("heuristic (text) "))
        .collect();
    assert_eq!(second.len(), 40, "{page2}");
    assert!(
        second.iter().all(|l| !row_lines.contains(l)),
        "pages overlap"
    );
    // The tree changes: the old cursor is refused rather than silently shifted.
    f.write("shapes/more.py", "Z = make_circle(1)\n");
    let (code, stale) = f.run(&["refs", "make_circle", "--offset", "40", "--cursor", &cursor]);
    assert_ne!(code, 0);
    assert!(
        stale.contains("the index changed since the first page"),
        "{stale}"
    );
    // Tokens: a full page stays under about 1,000 tokens (four characters a token).
    assert!(out.len() / 4 < 1000, "{} chars", out.len());
}

/// `--exact-only` keeps the compiler-exact rows and nothing else: the text matches in the edited
/// files are on the page without it and gone with it (tracker #3496).
#[test]
fn exact_only_drops_the_text_rows_and_keeps_the_exact_ones() {
    // report.py changed and the graph has been re-indexed since, the SCIP snapshot has not: its
    // calls are graph rows. extra.py is in neither: its calls are text rows.
    let f = fixture();
    f.append(
        "shapes/report.py",
        "\n\ndef extra():\n    return make_circle(2.0)\n",
    );
    f.commit("edit report");
    graph_reindexed_after(&f, "shapes/report.py");
    f.write(
        "shapes/extra.py",
        "from shapes.geometry import make_circle\n\nCIRCLE = make_circle(5.0)\n",
    );
    let (code, all) = f.run(&["refs", "make_circle"]);
    assert_eq!(code, 0, "{all}");
    assert!(!rows(&all, "exact").is_empty(), "{all}");
    assert!(
        all.contains("heuristic (text) shapes/extra.py:3"),
        "the fixture has no text row to drop: {all}"
    );
    assert!(
        all.lines()
            .any(|l| l.starts_with("heuristic shapes/report.py:")),
        "the fixture has no graph row to drop: {all}"
    );
    let (code, only) = f.run(&["refs", "make_circle", "--exact-only"]);
    assert_eq!(code, 0, "{only}");
    assert!(rows(&only, "heuristic").is_empty(), "{only}");
    assert_eq!(rows(&only, "exact"), rows(&all, "exact"), "{only}");
}

/// `code_index_row_limit` in the user's configuration is the page size of a query that names none,
/// on the command line and over MCP (tracker #3499).
#[test]
fn row_limit_setting_is_the_default_page_size() {
    let f = fixture();
    let config = f.home.join(".config/dreamference");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "code_index_row_limit = 2\n").unwrap();

    let (code, out) = f.run(&["refs", "make_circle"]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(rows(&out, "exact").len(), 2, "{out}");
    assert!(out.contains("showing 2 from 0; next: --offset 2 "), "{out}");
    // A page size on the command line still wins.
    let (_, out) = f.run(&["refs", "make_circle", "--limit", "3"]);
    assert_eq!(rows(&out, "exact").len(), 3, "{out}");

    let answers = mcp_session(
        &f,
        &[br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"code_refs","arguments":{"name":"make_circle"}}}"#],
    );
    let text = answers[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(rows(text, "exact").len(), 2, "{text}");
}

#[test]
fn json_output() {
    let f = fixture();
    let (_, out) = f.run(&["refs", "make_circle", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["rows"].as_array().unwrap().len(), 6);
    assert_eq!(value["rows"][0]["tag"], "exact");
    assert_eq!(value["changed_files"], 0);
}

#[test]
fn an_unknown_store_schema_is_not_read() {
    let f = fixture();
    let db = shapes_store(&f);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE extra (x);")
        .unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(
        out.contains("exact layer unavailable: scip-python:shapes"),
        "{out}"
    );
    // The graph still answers, and says it is approximate.
    assert!(out.contains("heuristic shapes/cli.py:9"), "{out}");
    assert!(!out.contains("exact shapes/"), "{out}");
}

#[test]
fn a_store_whose_own_tables_were_swapped_for_a_view_is_not_read() {
    // The fingerprint leaves ragon-code's own tables out, so a store shipped in a clone could make
    // `ragon_names` a view, and a recursive one never ends.
    let f = fixture();
    let db = shapes_store(&f);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "ALTER TABLE ragon_names RENAME TO ragon_names_kept;
             CREATE VIEW ragon_names AS SELECT symbol_id, name FROM ragon_names_kept;",
        )
        .unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(
        out.contains("exact layer unavailable: scip-python:shapes"),
        "{out}"
    );
    assert!(!out.contains("exact shapes/"), "{out}");
}

#[test]
#[cfg(unix)]
fn a_manifest_names_only_a_store_file_in_its_own_directory() {
    // A shipped manifest could name any SQLite file by an absolute path or with `..`, or the
    // store could be a link to one.
    let f = fixture();
    let dir = f.repo.scip_dir();
    let outside = f.dir.path().join("outside.db");
    std::fs::rename(shapes_store(&f), &outside).unwrap();
    let key = "scip-python:shapes";
    for store in [
        outside.to_str().unwrap().to_string(),
        "../../../outside.db".to_string(),
        "linked.db".to_string(),
    ] {
        let _ = std::fs::remove_file(dir.join("linked.db"));
        std::os::unix::fs::symlink(&outside, dir.join("linked.db")).unwrap();
        let mut manifest = Manifest::load(&dir);
        manifest.runs.get_mut(key).unwrap().store = store.clone();
        manifest.save(&dir).unwrap();
        let (_, out) = f.run(&["refs", "make_circle"]);
        assert!(!out.contains("exact shapes/"), "{store}: {out}");
    }
}

#[test]
fn damaged_index_manifest_is_reported_in_status_and_queries() {
    let f = fixture();
    let manifest = f.repo.scip_dir().join("manifest.json");
    std::fs::write(&manifest, "{").unwrap();

    let (code, status) = f.run(&["status"]);
    assert_eq!(code, 0, "{status}");
    assert!(status.contains("exact: unreadable: manifest.json"), "{status}");
    assert!(!status.contains("exact: no SCIP index yet"), "{status}");

    let (code, answer) = f.run(&["refs", "make_circle"]);
    assert_eq!(code, 0, "{answer}");
    assert!(answer.contains("exact layer unavailable: manifest.json"), "{answer}");
    assert!(answer.contains("heuristic shapes/cli.py:9"), "{answer}");
}

#[test]
fn damaged_index_graph_does_not_hide_exact_results() {
    let f = fixture();
    // SQLite permits a blob in a text column. The schema fingerprint still matches, but reading
    // a file stamp fails at row decoding.
    let graph = rusqlite::Connection::open(&f.graph_db).unwrap();
    let changed = graph
        .execute(
            "UPDATE file_hashes SET sha256 = x'00' WHERE project = ?1",
            [&f.project],
        )
        .unwrap();
    assert!(changed > 0);
    drop(graph);

    let (code, answer) = f.run(&["refs", "make_circle"]);
    assert_eq!(code, 0, "{answer}");
    assert!(answer.contains("universal layer unavailable"), "{answer}");
    assert_eq!(rows(&answer, "exact").len(), 6, "{answer}");

    let (code, search) = f.run(&["search", "make_circle"]);
    assert_eq!(code, 0, "{search}");
    assert!(search.contains("universal layer unavailable"), "{search}");
    assert!(search.contains("shapes/geometry.py:26"), "{search}");

    let (code, status) = f.run(&["status"]);
    assert_eq!(code, 0, "{status}");
    assert!(status.contains("universal: unavailable"), "{status}");
}

#[test]
fn damaged_graph_coverage_does_not_hide_exact_results() {
    let f = fixture();
    let graph = rusqlite::Connection::open(&f.graph_db).unwrap();
    // Keep the schema valid and fail specifically when decoding coverage, before file stamps.
    graph
        .execute(
            "INSERT INTO index_coverage (project, rel_path, kind) VALUES (?1, x'00', 'not_indexed_dir')",
            [&f.project],
        )
        .unwrap();
    drop(graph);

    let (code, answer) = f.run(&["def", "make_circle"]);
    assert_eq!(code, 0, "{answer}");
    assert!(answer.contains("universal layer unavailable"), "{answer}");
    assert!(answer.contains("reading graph coverage"), "{answer}");
    assert!(answer.contains("exact shapes/geometry.py:26"), "{answer}");
}

#[test]
fn damaged_graph_only_does_not_advertise_ready_tools() {
    let f = fixture();
    std::fs::remove_dir_all(f.repo.scip_dir()).unwrap();
    let (code, ready) = f.run(&["prompt-block", "--tools"]);
    assert_eq!(code, 0, "{ready}");
    assert!(ready.contains("code_def"), "{ready}");

    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute_batch("CREATE TABLE extra (x);")
        .unwrap();

    let (code, damaged) = f.run(&["prompt-block", "--tools"]);
    assert_eq!(code, 0, "{damaged}");
    assert!(!damaged.contains("code_def"), "{damaged}");
}

#[test]
fn an_unknown_graph_schema_is_not_read() {
    let f = fixture();
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute_batch("CREATE TABLE extra (x);")
        .unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(out.contains("universal layer unavailable"), "{out}");
    assert_eq!(rows(&out, "exact").len(), 6, "{out}");
}

// #7162: compare the same repository with neither layer, while building, and
// with a graph that exists but cannot be read by this release.
fn incompatible_graph_only(f: &common::Fixture) {
    std::fs::remove_dir_all(f.repo.scip_dir()).unwrap();
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute_batch("CREATE TABLE extra (x);")
        .unwrap();
}

#[test]
#[should_panic(expected = "#7162 C03: definition hides graph damage")]
fn index_state_damaged_only_cli_definition_gives_recovery() {
    let f = fixture();
    incompatible_graph_only(&f);
    let (code, out) = f.run(&["def", "make_circle"]);
    assert_ne!(code, 0, "{out}");
    assert!(
        out.contains("schema") && out.contains("ragon update"),
        "#7162 C03: definition hides graph damage: {out}"
    );
}

#[test]
fn index_state_damaged_only_status_gives_recovery() {
    let f = fixture();
    incompatible_graph_only(&f);
    let (code, damaged) = f.run(&["status"]);
    assert_eq!(code, 0, "{damaged}");
    assert!(
        damaged.contains("universal: unavailable:") && damaged.contains("ragon update"),
        "{damaged}"
    );

    std::fs::remove_file(&f.graph_db).unwrap();
    let (code, absent) = f.run(&["status"]);
    assert_eq!(code, 0, "{absent}");
    assert!(absent.contains("universal: not built yet"), "{absent}");
}

#[test]
#[should_panic(expected = "#7162 C04: unreadable graph advertised as ready")]
fn index_state_damaged_only_does_not_advertise_ready_tools() {
    let f = fixture();
    let (code, ready) = f.run(&["prompt-block", "--tools"]);
    assert_eq!(code, 0, "{ready}");
    assert!(ready.contains("code_def"), "{ready}");

    incompatible_graph_only(&f);
    let (code, damaged) = f.run(&["prompt-block", "--tools"]);
    assert_eq!(code, 0, "{damaged}");
    assert!(
        !damaged.contains("code_def"),
        "#7162 C04: unreadable graph advertised as ready: {damaged}"
    );
}

#[test]
fn index_state_graph_data_error_preserves_exact_definition() {
    let f = fixture();
    let (code, ready) = f.run(&["def", "make_circle"]);
    assert_eq!(code, 0, "{ready}");
    assert!(ready.contains("exact shapes/geometry.py:26"), "{ready}");

    // SQLite permits a blob in a TEXT column. This keeps the schema and project
    // readable while making the typed file-stamp read fail.
    let graph = rusqlite::Connection::open(&f.graph_db).unwrap();
    assert!(
        graph
            .execute(
                "UPDATE file_hashes SET sha256 = X'00' WHERE project = ?1",
                [&f.project]
            )
            .unwrap()
            > 0
    );
    let (code, out) = f.run(&["def", "make_circle"]);
    assert!(
        code == 0
            && out.contains("exact shapes/geometry.py:26")
            && out.contains("universal layer unavailable"),
        "#7162 C05: graph read error hid the exact answer: {out}"
    );
}

#[test]
fn index_state_status_distinguishes_a_truncated_manifest_from_absence() {
    let f = fixture();
    let (code, ready) = f.run(&["status"]);
    assert_eq!(code, 0, "{ready}");
    assert!(ready.contains("exact: scip-python:shapes: ok"), "{ready}");
    assert!(shapes_store(&f).is_file());

    std::fs::write(f.repo.scip_dir().join("manifest.json"), b"{").unwrap();
    let (code, damaged) = f.run(&["status"]);
    assert!(
        code == 0 && damaged.contains("manifest") && !damaged.contains("no SCIP index yet"),
        "#7162 C06: damaged manifest reported as absent: {damaged}"
    );
}

#[test]
fn worktrees_read_the_main_index_and_tag_their_own_edits() {
    let f = fixture();
    let wt = f.dir.path().join("wt");
    git(
        &f.repo.root,
        &["worktree", "add", "-q", wt.to_str().unwrap()],
    );
    std::fs::write(wt.join("shapes/extra.py"), "Y = make_circle(1)\n").unwrap();
    let (_, out) = f.run_in(&wt, &["refs", "make_circle"], &[]);
    assert!(out.contains("exact shapes/cli.py:9"), "{out}");
    assert!(out.contains("heuristic (text) shapes/extra.py:1"), "{out}");
    assert!(
        !wt.join(".dreamference").exists(),
        "a worktree gets no index of its own"
    );
}

#[test]
fn search_outline_show() {
    let f = fixture();
    let (_, out) = f.run(&["search", "circle"]);
    assert!(
        out.contains("shapes/geometry.py:26  function shapes.geometry.make_circle"),
        "{out}"
    );
    let (_, out) = f.run(&["outline", "shapes/report.py"]);
    assert!(
        out.contains("shapes/report.py:6  function shapes.report.summary (to 9)"),
        "{out}"
    );
    let (_, out) = f.run(&["show", "summary"]);
    assert!(
        out.contains("    9      return circle.area() + square.area()"),
        "{out}"
    );
}

#[test]
fn show_pages_to_the_actual_definition_end() {
    let f = fixture();
    f.write(
        "shapes/report.py",
        &format!(
            "\n\n\n\n\ndef summary():\n{}    return 8675309\n",
            "    pass\n".repeat(448)
        ),
    );
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute("UPDATE nodes SET end_line = 455 WHERE name = 'summary'", [])
        .unwrap();

    let (_, page) = f.run(&["show", "summary", "--offset", "401"]);
    assert!(page.contains("shapes/report.py:6-455"), "{page}");
    assert!(page.contains("  455      return 8675309"), "{page}");

    let mcp_page = mcp_tool(
        &f,
        "code_show",
        serde_json::json!({ "name": "summary", "offset": 401 }),
    );
    assert!(mcp_page.contains("  455      return 8675309"), "{mcp_page}");
}

#[test]
fn a_file_named_from_the_working_directory_or_absolutely_answers() {
    // The model often passes `./x` or the absolute path it sees; `--path` already took both.
    let f = fixture();
    let absolute = f.repo.root.join("shapes/report.py");
    for file in ["./shapes/report.py", absolute.to_str().unwrap()] {
        let (_, out) = f.run(&["outline", file]);
        assert!(
            out.contains("shapes/report.py:6  function shapes.report.summary (to 9)"),
            "{file}: {out}"
        );
    }
    let absolute = f.repo.root.join("shapes/geometry.py:12");
    for location in ["./shapes/geometry.py:12", absolute.to_str().unwrap()] {
        let (_, out) = f.run(&["refs", location]);
        assert!(
            out.contains("refs shapes.geometry.Circle.area"),
            "{location}: {out}"
        );
        assert!(
            out.contains("exact shapes/report.py:9"),
            "{location}: {out}"
        );
    }
}

#[test]
fn search_reaches_into_bodies() {
    // `max` and `shape` occur only inside `largest`'s body: the graph's full-text table (names
    // and documentation) finds nothing for them, and earlier neither did `search`.
    let f = fixture();
    let (_, out) = f.run(&["search", "max", "shape"]);
    assert!(
        out.contains("shapes/report.py:12  function shapes.report.largest  (body: line 13)"),
        "{out}"
    );
    // Case does not matter, and a word that is nowhere finds nothing.
    let (_, out) = f.run(&["search", "MATH.PI"]);
    assert!(
        out.contains("method shapes.geometry.Circle.area  (body: line 13)"),
        "{out}"
    );
    let (_, out) = f.run(&["search", "zzznowhere"]);
    assert!(out.contains("(0 results)"), "{out}");
    // An edit since the snapshot is seen: the files are read as they are now.
    std::fs::write(
        f.repo.root.join("shapes/report.py"),
        "def summary(radius, side):\n    return 'tangerine'\n",
    )
    .unwrap();
    let (_, out) = f.run(&["search", "tangerine"]);
    assert!(out.contains("shapes/report.py"), "{out}");
}

#[test]
fn no_index_says_so() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-code"))
        .args(["refs", "x"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("CBM_CACHE_DIR", dir.path().join("cache"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let said = String::from_utf8_lossy(&out.stdout);
    // Where indexing runs, the command; elsewhere (a Windows client, W8) no command at all.
    if ragon_code::paths::indexing_here() {
        assert!(said.contains("run `ragon-code index`"), "{said}");
    } else {
        assert!(
            said.contains("built on Linux nodes only for now") && !said.contains('`'),
            "{said}"
        );
    }
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-code"))
        .args(["status"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("CBM_CACHE_DIR", dir.path().join("cache"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&status.stdout);
    if ragon_code::paths::indexing_here() {
        assert!(
            said.contains("universal: not built yet (`ragon-code index`)"),
            "{said}"
        );
    } else {
        assert!(
            said.contains(
                "universal: not built yet (the index is built on Linux nodes only for now)"
            ),
            "{said}"
        );
        assert!(
            !said.contains("ragon-admin") && !said.contains("ragon-code index"),
            "{said}"
        );
    }
}

#[test]
fn status_off_linux_names_no_command_that_is_not_there() {
    // A repository whose Python and TypeScript no index covers: on Linux each line says how to build
    // it, and on a system that only reads indexes (W8) none names `ragon-code index` or
    // `ragon-admin code setup`.
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    std::fs::write(
        dir.path().join("main.py"),
        "def greet():\n    return 'hi'\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("package.json"), "{}").unwrap();
    std::fs::write(dir.path().join("index.ts"), "export const x = 1;\n").unwrap();
    git(dir.path(), &["add", "-A"]);
    let repo = ragon_code::paths::Repo::discover(dir.path()).unwrap();
    let context =
        ragon_code::router::Context::load(repo, ragon_code::config::Settings::default()).unwrap();
    let elsewhere = context.status_on(false).join("\n");
    assert!(
        elsewhere
            .contains("universal: not built yet (the index is built on Linux nodes only for now)"),
        "{elsewhere}"
    );
    assert!(
        !elsewhere.contains("ragon-admin code setup") && !elsewhere.contains("`ragon-code index"),
        "{elsewhere}"
    );
    // Nothing executes there, trusted or not: trusting the project would enable nothing.
    assert!(!elsewhere.contains("trust the project"), "{elsewhere}");
    let on_linux = context.status_on(true).join("\n");
    assert!(
        on_linux.contains("universal: not built yet (`ragon-code index`)"),
        "{on_linux}"
    );
}

#[test]
fn the_same_answers_over_mcp() {
    use std::io::Write;
    let f = fixture();
    let mut child = f
        .command(&["mcp"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#).unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
    )
    .unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
    writeln!(stdin, r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"code_refs","arguments":{{"name":"make_circle"}}}}}}"#).unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["serverInfo"]["name"], "ragon-code");
    assert!(lines[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "code_refs"));
    let text = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("exact shapes/cli.py:9"), "{text}");
}

/// One MCP session over stdio, the requests as raw lines; the answers parsed.
fn mcp_session(f: &common::Fixture, requests: &[&[u8]]) -> Vec<serde_json::Value> {
    use std::io::Write;
    let mut child = f
        .command(&["mcp"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for request in requests {
        stdin.write_all(request).unwrap();
        stdin.write_all(b"\n").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// One `tools/call` over `ragon-code mcp`: the text the model reads.
fn mcp_tool(f: &common::Fixture, name: &str, arguments: serde_json::Value) -> String {
    let request = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments } })
    .to_string();
    let lines = mcp_session(f, &[request.as_bytes()]);
    let result = &lines[0]["result"];
    assert!(result["isError"].is_null(), "{result}");
    result["content"][0]["text"].as_str().unwrap().to_string()
}

#[test]
fn the_status_tool_reports_both_layers_over_mcp() {
    let f = fixture();
    let text = mcp_tool(&f, "code_status", serde_json::json!({}));
    assert!(
        text.contains(&format!(
            "universal: codebase-memory, project {}",
            f.project
        )),
        "{text}"
    );
    assert!(text.contains("scip-python"), "{text}");
}

#[test]
fn the_callers_tool_names_the_callers_over_mcp() {
    let f = fixture();
    let text = mcp_tool(
        &f,
        "code_callers",
        serde_json::json!({ "name": "geometry.Circle.area" }),
    );
    assert!(
        text.contains("exact shapes/cli.py:9  in shapes.cli.main"),
        "{text}"
    );
    assert!(
        text.contains("exact shapes/report.py:9  in shapes.report.summary"),
        "{text}"
    );
    // `path` narrows the rows to the one file.
    let narrowed = mcp_tool(
        &f,
        "code_callers",
        serde_json::json!({ "name": "geometry.Circle.area", "path": "shapes/cli.py" }),
    );
    assert!(narrowed.contains("exact shapes/cli.py:9"), "{narrowed}");
    assert!(!narrowed.contains("exact shapes/report.py:9"), "{narrowed}");
}

#[test]
fn the_callees_tool_names_what_a_definition_calls_over_mcp() {
    let f = fixture();
    let text = mcp_tool(&f, "code_callees", serde_json::json!({ "name": "summary" }));
    for callee in [
        "make_circle",
        "geometry.Square",
        "Circle.area",
        "Square.area",
    ] {
        assert!(text.contains(callee), "{callee}: {text}");
    }
}

#[test]
fn the_impl_tool_lists_implementations_over_mcp() {
    let f = fixture();
    let text = mcp_tool(&f, "code_impl", serde_json::json!({ "name": "Shape" }));
    assert!(text.contains("exact geom/src/shapes.rs:7"), "{text}");
    assert!(text.contains("exact geom/src/shapes.rs:23"), "{text}");
}

#[test]
fn the_impact_tool_follows_callers_of_callers_over_mcp() {
    let f = fixture();
    let text = mcp_tool(
        &f,
        "code_impact",
        serde_json::json!({ "name": "make_circle" }),
    );
    assert!(
        text.starts_with("impact shapes.geometry.make_circle"),
        "{text}"
    );
    assert!(text.contains("to depth 3;"), "{text}");
    assert!(
        text.contains("exact shapes/cli.py:8  depth 2: in shapes.cli.main"),
        "{text}"
    );
}

#[test]
fn the_outline_tool_lists_a_files_definitions_over_mcp() {
    let f = fixture();
    let text = mcp_tool(
        &f,
        "code_outline",
        serde_json::json!({ "file": "shapes/report.py" }),
    );
    assert!(
        text.contains("shapes/report.py:6  function shapes.report.summary (to 9)"),
        "{text}"
    );
}

#[test]
fn the_search_tool_finds_a_definition_by_words_over_mcp() {
    let f = fixture();
    let text = mcp_tool(&f, "code_search", serde_json::json!({ "words": "circle" }));
    assert!(
        text.contains("shapes/geometry.py:26  function shapes.geometry.make_circle"),
        "{text}"
    );
}

#[test]
fn the_show_tool_prints_source_and_pages_it_over_mcp() {
    let f = fixture();
    let text = mcp_tool(&f, "code_show", serde_json::json!({ "name": "summary" }));
    assert!(
        text.contains("    9      return circle.area() + square.area()"),
        "{text}"
    );
    // `offset` and `limit` page the body's lines: the second page of one line is line 7.
    let page = mcp_tool(
        &f,
        "code_show",
        serde_json::json!({ "name": "summary", "offset": 1, "limit": 1 }),
    );
    assert!(page.contains("    7  "), "{page}");
    assert!(!page.contains("    9      return"), "{page}");
}

#[test]
fn mcp_survives_a_bad_line_and_reports_a_failed_tool_as_a_tool_error() {
    let f = fixture();
    let lines = mcp_session(
        &f,
        &[
            b"\xff\xfe not text",
            br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"code_nope","arguments":{}}}"#,
            br#"{"jsonrpc":"2.0","id":2,"method":"no/such"}"#,
        ],
    );
    assert_eq!(lines.len(), 2, "{lines:?}");
    // A tool that fails answers with a result the model reads, not "method not found".
    assert_eq!(lines[0]["result"]["isError"], true, "{}", lines[0]);
    let text = lines[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("unknown tool nope"), "{text}");
    assert_eq!(lines[1]["error"]["code"], -32601, "{}", lines[1]);
}

#[test]
fn mcp_says_when_the_index_is_being_built() {
    let f = fixture();
    std::fs::remove_dir_all(f.repo.scip_dir()).unwrap();
    std::fs::remove_file(&f.graph_db).unwrap();
    std::fs::create_dir_all(f.repo.state_dir()).unwrap();
    std::fs::write(f.repo.state_dir().join("code_index.building"), "").unwrap();
    let lines = mcp_session(
        &f,
        &[br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"code_def","arguments":{"name":"make_circle"}}}"#],
    );
    let text = lines[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("being built"), "{text}");
}

#[test]
#[should_panic(expected = "#7162 C03/C09: MCP did not report graph damage as a tool error")]
fn index_state_mcp_distinguishes_absent_building_and_damaged() {
    let f = fixture();
    std::fs::remove_dir_all(f.repo.scip_dir()).unwrap();
    let graph = f.graph_db.with_extension("saved");
    std::fs::rename(&f.graph_db, &graph).unwrap();

    let definition = || {
        let reply = mcp_session(
            &f,
            &[br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"code_def","arguments":{"name":"make_circle"}}}"#],
        );
        let result = &reply[0]["result"];
        (
            result["isError"].as_bool().unwrap_or(false),
            result["content"][0]["text"].as_str().unwrap().to_owned(),
        )
    };
    let (error, absent) = definition();
    assert!(!error && absent.contains("no code index"), "{absent}");

    std::fs::create_dir_all(f.repo.state_dir()).unwrap();
    let marker = f.repo.state_dir().join("code_index.building");
    std::fs::write(&marker, "").unwrap();
    let (error, building) = definition();
    assert!(!error && building.contains("being built"), "{building}");
    std::fs::remove_file(marker).unwrap();

    std::fs::rename(graph, &f.graph_db).unwrap();
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute_batch("CREATE TABLE extra (x);")
        .unwrap();
    let (error, damaged) = definition();
    assert!(
        error && damaged.contains("schema") && damaged.contains("ragon update"),
        "#7162 C03/C09: MCP did not report graph damage as a tool error: {damaged}"
    );
}

#[test]
fn a_definition_without_symbol_information_is_repaired() {
    // Drop every SymbolInformation from the recorded index, as scip-python did for tests/: the
    // repair restores one per defined symbol, and the rest of the index is unchanged.
    let original = std::fs::read(common::fixture_dir().join("stores/shapes.scip")).unwrap();
    let (again, added) =
        ragon_code::scip_store::repair_missing_symbol_information(&original).unwrap();
    assert_eq!(added, 0);
    assert_eq!(again, original);
    let stripped = strip_symbol_information(&original);
    let (fixed, added) =
        ragon_code::scip_store::repair_missing_symbol_information(&stripped).unwrap();
    assert!(added > 5, "{added}");
    assert_eq!(
        ragon_code::scip_store::relationships(&fixed).unwrap().len(),
        0
    );
}

#[test]
fn the_recorded_stores_use_a_rollback_journal_so_reading_one_leaves_no_files() {
    // expt-convert writes WAL mode, and any reader of a WAL database whose directory is writable,
    // even a read-only one, leaves `-shm` and `-wal` beside it: untracked files next to the
    // tracked fixture. Bytes 18 and 19 of the header are 1 for a rollback journal, 2 for WAL.
    let stores = common::fixture_dir().join("stores");
    for entry in std::fs::read_dir(&stores).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "db") {
            continue;
        }
        let header = std::fs::read(&path).unwrap();
        assert_eq!(
            &header[18..20],
            &[1, 1],
            "{} is in WAL mode",
            path.display()
        );
    }
}

fn strip_symbol_information(index: &[u8]) -> Vec<u8> {
    // A tiny rewriter for the test: drop field 3 of each document (field 2 of the index).
    fn varint(b: &[u8], p: &mut usize) -> u64 {
        let mut v = 0;
        let mut s = 0;
        loop {
            let x = b[*p];
            *p += 1;
            v |= u64::from(x & 0x7f) << s;
            if x & 0x80 == 0 {
                return v;
            }
            s += 7;
        }
    }
    fn put(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let x = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(x);
                return;
            }
            out.push(x | 0x80);
        }
    }
    fn fields(b: &[u8]) -> Vec<(u64, &[u8], Vec<u8>)> {
        let mut out = Vec::new();
        let mut p = 0;
        while p < b.len() {
            let start = p;
            let key = varint(b, &mut p);
            match key & 7 {
                0 => {
                    varint(b, &mut p);
                    out.push((key, &b[start..p], Vec::new()));
                }
                2 => {
                    let len = varint(b, &mut p) as usize;
                    out.push((key, &b[start..p + len], b[p..p + len].to_vec()));
                    p += len;
                }
                _ => panic!("unexpected wire type"),
            }
        }
        out
    }
    let mut out = Vec::new();
    for (key, raw, value) in fields(index) {
        if key >> 3 == 2 {
            let mut doc = Vec::new();
            for (k, r, _) in fields(&value) {
                if k >> 3 != 3 {
                    doc.extend_from_slice(r);
                }
            }
            put(&mut out, key);
            put(&mut out, doc.len() as u64);
            out.extend_from_slice(&doc);
        } else {
            out.extend_from_slice(raw);
        }
    }
    out
}

#[test]
fn a_query_during_a_graph_write_waits_for_it() {
    // codebase-memory commits with a rollback journal: a reader meeting the write lock waits (2 s
    // busy timeout) instead of failing (§7.5).
    let f = fixture();
    let writer = rusqlite::Connection::open(&f.graph_db).unwrap();
    writer
        .execute_batch("BEGIN EXCLUSIVE; UPDATE store_meta SET v = v WHERE k = 'mutation_gen';")
        .unwrap();
    let child = f
        .command(&["refs", "make_circle"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(600));
    writer.execute_batch("COMMIT;").unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("exact shapes/cli.py:9"), "{text}");
    assert!(started.elapsed() >= std::time::Duration::from_millis(500));
}

#[test]
fn a_stale_index_of_another_language_does_not_widen_the_answer() {
    // cli.py changed after the Rust snapshot, but the Python store and the graph have both been
    // re-indexed since: a Python name's answer is complete, and says 0 files changed.
    let f = fixture();
    f.append("shapes/cli.py", "\n# edited after the Rust snapshot\n");
    f.commit("edit cli");
    let head = git(&f.repo.root, &["rev-parse", "HEAD"]);
    let stamp = ragon_code::manifest::FileStamp::of(&f.repo.root.join("shapes/cli.py")).unwrap();
    let dir = f.repo.scip_dir();
    let mut manifest = Manifest::load(&dir);
    let python = manifest.runs.get_mut("scip-python:shapes").unwrap();
    python.commit = Some(head.clone());
    python
        .file_hashes
        .insert("shapes/cli.py".into(), stamp.clone());
    manifest.save(&dir).unwrap();
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute(
            "UPDATE file_hashes SET sha256 = ?1, mtime_ns = ?2, size = ?3 WHERE rel_path = 'shapes/cli.py'",
            rusqlite::params![stamp.sha256, stamp.mtime_ns, stamp.size as i64],
        )
        .unwrap();
    let mut graph = ragon_code::manifest::GraphSnapshot::load(&dir).unwrap();
    graph.commit = Some(head);
    graph.save(&dir).unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(out.contains("changed since snapshot: 0 files\n"), "{out}");
    assert!(out.contains("exact shapes/cli.py:9"), "{out}");
    let (_, status) = f.run(&["status"]);
    assert!(
        status.contains("rust-analyzer:geom: ok") && status.contains("1 files changed since"),
        "{status}"
    );
}

#[test]
fn typescript_answers_are_exact() {
    // tsgeom is indexed by scip-typescript 0.4.0, with the configuration ragon-code infers for a
    // package.json without a tsconfig (recorded by scripts/record-fixtures.sh).
    let f = fixture();
    let (_, out) = f.run(&["refs", "makeDisk"]);
    assert!(out.contains("changed since snapshot: 0 files\n"), "{out}");
    for row in [
        "tsgeom/src/main.ts:3",
        "tsgeom/src/main.ts:7",
        "tsgeom/src/report.ts:3",
        "tsgeom/src/report.ts:6",
        "tsgeom/src/shapes.ts:23",
    ] {
        assert!(out.contains(&format!("exact {row}")), "{row}: {out}");
    }
    assert_eq!(rows(&out, "exact").len(), 5, "{out}");
    // A method called through an instance and through a call's result.
    let (_, out) = f.run(&["callers", "Disk.surface"]);
    assert!(out.contains("exact tsgeom/src/report.ts:8"), "{out}");
    assert!(out.contains("exact tsgeom/src/main.ts:7"), "{out}");
    // An interface's implementations, from scip-typescript's relationships.
    let (_, out) = f.run(&["impl", "Figure"]);
    assert!(
        out.contains("exact tsgeom/src/shapes.ts:7")
            && out.contains("exact tsgeom/src/shapes.ts:15"),
        "{out}"
    );
    let (_, out) = f.run(&["def", "describe"]);
    assert!(out.contains("exact tsgeom/src/report.ts:5"), "{out}");
}

#[test]
fn a_typescript_edit_is_searched_by_text() {
    let f = fixture();
    f.append(
        "tsgeom/src/main.ts",
        "console.log(makeDisk(4).surface());\n",
    );
    let (_, out) = f.run(&["refs", "makeDisk"]);
    assert!(
        out.contains("changed since snapshot: 1 files, all searched"),
        "{out}"
    );
    assert!(
        out.contains("heuristic (text) tsgeom/src/main.ts:8"),
        "{out}"
    );
    assert!(out.contains("exact tsgeom/src/report.ts:6"), "{out}");
}

#[test]
fn impact_follows_callers_of_callers() {
    let f = fixture();
    let (code, out) = f.run(&["impact", "make_circle"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.starts_with("impact shapes.geometry.make_circle"),
        "{out}"
    );
    assert!(
        out.contains("to depth 3; text hits and imports are not followed"),
        "{out}"
    );
    // Its own references: two calls, and the imports that a rename would break (scip-python
    // records an import as a read, so it shows as a module-level reference).
    assert!(
        out.contains("exact shapes/report.py:7  depth 1: in shapes.report.summary"),
        "{out}"
    );
    assert!(
        out.contains("exact shapes/cli.py:9  depth 1: in shapes.cli.main"),
        "{out}"
    );
    assert!(
        out.contains("exact shapes/cli.py:3  depth 1: at module level"),
        "{out}"
    );
    // The caller's caller: `main` calls `summary`, which calls `make_circle`.
    assert!(
        out.contains("exact shapes/cli.py:8  depth 2: in shapes.cli.main"),
        "{out}"
    );
    // The definition itself is not its own impact, and nearest rows come first.
    assert!(!out.contains("exact shapes/geometry.py:26"), "{out}");
    let at = |needle: &str| out.find(needle).unwrap();
    assert!(
        at("depth 1: in shapes.report.summary") < at("depth 2: in shapes.cli.main"),
        "{out}"
    );
    assert!(out.contains("changed since snapshot: 0 files"), "{out}");

    // One level is `refs` without the definition.
    let (_, shallow) = f.run(&["impact", "make_circle", "--depth", "1"]);
    assert!(!shallow.contains("depth 2"), "{shallow}");
    assert!(shallow.contains("to depth 1;"), "{shallow}");
}

#[test]
fn impact_lists_a_text_hit_and_does_not_follow_it() {
    let f = fixture();
    // A new caller, and a caller of that caller, both written since the snapshot.
    f.write("shapes/extra.py", "from shapes.geometry import make_circle\n\n\ndef fresh():\n    return make_circle(5.0)\n\n\ndef outer():\n    return fresh()\n");
    let (_, out) = f.run(&["impact", "make_circle"]);
    assert!(
        out.contains(
            "heuristic (text) shapes/extra.py:5  depth 1: changed since snapshot (not followed)"
        ),
        "{out}"
    );
    // `outer` calls `fresh`, but nothing says the text hit belongs to `fresh`: it is not followed.
    assert!(!out.contains("shapes/extra.py:9"), "{out}");
    assert!(
        out.contains("changed since snapshot: 1 files, all searched"),
        "{out}"
    );
}

#[test]
fn impact_of_a_diff_starts_from_every_definition_it_touches() {
    let f = fixture();
    let text = std::fs::read_to_string(f.repo.root.join("shapes/geometry.py")).unwrap();
    f.write(
        "shapes/geometry.py",
        &text.replace(
            "    return Circle(radius)",
            "    return Circle(float(radius))",
        ),
    );
    let (code, out) = f.run(&["impact", "--diff"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("1 changed definitions: shapes.geometry.make_circle"),
        "{out}"
    );
    assert!(
        out.contains("shapes/report.py:7  depth 1: in shapes.report.summary"),
        "{out}"
    );
    assert!(
        out.contains("shapes/cli.py:8  depth 2: in shapes.cli.main"),
        "{out}"
    );
    assert!(out.contains("located by the index's line numbers"), "{out}");
    // A name and --diff together, or neither, is a usage error.
    assert_ne!(f.run(&["impact"]).0, 0);
    assert_ne!(f.run(&["impact", "make_circle", "--diff"]).0, 0);
    // A diff that touches no definition says so.
    f.write("shapes/geometry.py", &text);
    f.write("README.md", "notes\n");
    let (_, out) = f.run(&["impact", "--diff"]);
    assert!(out.contains("touches no definition"), "{out}");
}

#[test]
fn impact_of_a_diff_ignores_the_repository_diff_prefix_settings() {
    // `diff.noprefix` and `diff.mnemonicPrefix` change the `+++` line git prints; the changed
    // definition is found either way.
    let f = fixture();
    let text = std::fs::read_to_string(f.repo.root.join("shapes/geometry.py")).unwrap();
    f.write(
        "shapes/geometry.py",
        &text.replace(
            "    return Circle(radius)",
            "    return Circle(float(radius))",
        ),
    );
    for (key, value) in [("diff.noprefix", "true"), ("diff.mnemonicPrefix", "true")] {
        git(&f.repo.root, &["config", key, value]);
        let (code, out) = f.run(&["impact", "--diff"]);
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("1 changed definitions: shapes.geometry.make_circle"),
            "{key}: {out}"
        );
        git(&f.repo.root, &["config", "--unset", key]);
    }
}

#[test]
fn layers_exact_answers_from_scip_alone() {
    // `RAGON_CODE_LAYERS=exact`: the graph is never read, so nothing is tagged heuristic unless
    // it came from the text search, and `search` and `outline` answer from the SCIP stores.
    let f = fixture();
    let exact = [("RAGON_CODE_LAYERS", "exact")];
    let (_, out) = f.run_env(&["status"], &exact);
    assert!(out.contains("universal: off (layers = exact)"), "{out}");
    let (_, out) = f.run_env(&["search", "circle"], &exact);
    assert!(
        out.contains("shapes/geometry.py:26  function shapes.geometry.make_circle"),
        "{out}"
    );
    assert!(
        out.contains("shapes/geometry.py:6  type shapes.geometry.Circle"),
        "{out}"
    );
    let (_, out) = f.run_env(&["search", "max", "shape"], &exact);
    assert!(
        out.contains("shapes/report.py:12  function shapes.report.largest  (body: line 13)"),
        "{out}"
    );
    let (_, out) = f.run_env(&["outline", "shapes/report.py"], &exact);
    assert!(
        out.contains("shapes/report.py:6  function shapes.report.summary (to 9)"),
        "{out}"
    );
    let (_, out) = f.run_env(&["refs", "make_circle"], &exact);
    assert_eq!(rows(&out, "exact").len(), 6, "{out}");
    assert!(
        rows(&out, "heuristic").is_empty()
            && out.contains("heuristic = text search (layers = exact)"),
        "{out}"
    );
    let (_, out) = f.run_env(&["callers", "geometry.Circle.area"], &exact);
    assert!(
        out.contains("exact shapes/report.py:9  in shapes.report.summary"),
        "{out}"
    );
    // Where SCIP has nothing, the text search stands in and the answer says so.
    let (_, out) = f.run_env(&["def", "nothing_here"], &exact);
    assert!(
        out.contains("layers = exact, so no graph stands in"),
        "{out}"
    );
    f.write(
        "shapes/extra.py",
        "from shapes.geometry import make_circle\n\n\ndef fresh():\n    return make_circle(5.0)\n",
    );
    let (_, out) = f.run_env(&["refs", "make_circle"], &exact);
    assert!(out.contains("heuristic (text) shapes/extra.py:5"), "{out}");
    // The setting also comes from the settings file, and the variable wins over it.
    let config = f.dir.path().join("exact.toml");
    std::fs::write(&config, "ragon_code_layers = \"exact\"\n").unwrap();
    let config = config.to_string_lossy().to_string();
    let (_, out) = f.run_env(
        &["status"],
        &[("DREAMFERENCE_CONFIG_PATH", config.as_str())],
    );
    assert!(out.contains("universal: off (layers = exact)"), "{out}");
    let (_, out) = f.run_env(
        &["status"],
        &[
            ("DREAMFERENCE_CONFIG_PATH", config.as_str()),
            ("RAGON_CODE_LAYERS", "all"),
        ],
    );
    assert!(!out.contains("layers = exact"), "{out}");
}

#[test]
fn version_prints_its_own_version_and_each_pinned_tool() {
    let f = fixture();
    let (code, out) = f.run(&["--version"]);
    assert_eq!(code, 0, "{out}");
    let mut lines = out.lines();
    assert_eq!(
        lines.next(),
        Some(format!("ragon-code {}", env!("CARGO_PKG_VERSION")).as_str())
    );
    for (tool, version) in ragon_code::PINNED_TOOLS {
        assert_eq!(lines.next(), Some(format!("  {tool} {version}").as_str()));
    }
    assert_eq!(lines.next(), None, "{out}");
}

#[test]
fn a_graph_node_that_ends_before_it_starts_does_not_break_a_location_query() {
    // codebase-memory stores lines as signed integers; a negative end is read as 0.
    let f = fixture();
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute(
            "INSERT INTO nodes (project, label, name, qualified_name, file_path, start_line, end_line, properties)
             VALUES (?1, 'Function', 'odd', 'odd', 'shapes/geometry.py', 12, -1, '{}')",
            rusqlite::params![f.project],
        )
        .unwrap();
    let (code, out) = f.run(&["refs", "shapes/geometry.py:12"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("shapes/report.py:9"), "{out}");
}

/// Unix only: Windows cannot hold a file of this name (`a:b.py` is the stream `b.py` of a file
/// `a` there), so there is no such row to keep.
#[test]
#[cfg(not(windows))]
fn text_rows_for_a_graph_only_answer_keep_a_path_with_a_colon() {
    let f = fixture();
    rusqlite::Connection::open(shapes_store(&f))
        .unwrap()
        .execute_batch("CREATE TABLE extra (x);")
        .unwrap();
    f.write("shapes/a:b.py", "from shapes.geometry import make_circle\n");
    f.commit("a file the graph has hashed but has no edge from");
    let stamp = ragon_code::manifest::FileStamp::of(&f.repo.root.join("shapes/a:b.py")).unwrap();
    rusqlite::Connection::open(&f.graph_db)
        .unwrap()
        .execute(
            "INSERT INTO file_hashes VALUES (?1, 'shapes/a:b.py', ?2, ?3, ?4)",
            rusqlite::params![f.project, stamp.sha256, stamp.mtime_ns, stamp.size as i64],
        )
        .unwrap();
    let dir = f.repo.scip_dir();
    let mut graph = ragon_code::manifest::GraphSnapshot::load(&dir).unwrap();
    graph.commit = Some(git(&f.repo.root, &["rev-parse", "HEAD"]));
    graph.save(&dir).unwrap();
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(out.contains("changed since snapshot: 0 files"), "{out}");
    assert!(out.contains("heuristic (text) shapes/a:b.py:1"), "{out}");
}

#[test]
fn an_exact_outline_lists_a_definition_once_when_its_duplicate_is_not_adjacent() {
    // Two definitions over one range, one of them recorded twice: the rows of equal range come
    // back in any order, so the duplicates need not be neighbours.
    let f = fixture();
    let db = rusqlite::Connection::open(shapes_store(&f)).unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE summary AS SELECT r.* FROM defn_enclosing_ranges r
           JOIN global_symbols g ON g.id = r.symbol_id WHERE g.symbol LIKE '%report`/summary().';
         INSERT INTO defn_enclosing_ranges (document_id, symbol_id, start_line, start_char, end_line, end_char)
           SELECT document_id, (SELECT r.symbol_id FROM defn_enclosing_ranges r
             JOIN global_symbols g ON g.id = r.symbol_id WHERE g.symbol LIKE '%report`/largest().'),
             start_line, start_char, end_line, end_char FROM summary;
         INSERT INTO defn_enclosing_ranges (document_id, symbol_id, start_line, start_char, end_line, end_char)
           SELECT document_id, symbol_id, start_line, start_char, end_line, end_char FROM summary;",
    )
    .unwrap();
    let (_, out) = f.run_env(
        &["outline", "shapes/report.py"],
        &[("RAGON_CODE_LAYERS", "exact")],
    );
    assert_eq!(
        out.matches("function shapes.report.summary (to 9)").count(),
        1,
        "{out}"
    );
}

#[test]
fn callers_never_lists_the_definition_line_of_a_changed_file() {
    // The text search over a changed file finds the definition too; it calls nothing.
    let f = fixture();
    let geometry = std::fs::read_to_string(f.repo.root.join("shapes/geometry.py")).unwrap();
    f.write("shapes/geometry.py", &format!("{geometry}\n# touched\n"));
    let (_, out) = f.run(&["callers", "make_circle"]);
    assert!(
        out.contains("exact shapes/cli.py:9  in shapes.cli.main"),
        "{out}"
    );
    assert!(!out.contains("(text) shapes/geometry.py:26"), "{out}");
}

/// A protobuf varint at `at`, which is moved past it.
fn varint(bytes: &[u8], at: &mut usize) -> u64 {
    let mut value = 0;
    for shift in (0..).step_by(7) {
        let byte = bytes[*at];
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            break;
        }
    }
    value
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Sets the SCIP role bits of every occurrence on one line (from 1) of a file in a recorded
/// store, as an indexer that tells imports and writes apart would have written them.
fn set_roles(f: &common::Fixture, file: &str, line: u64, roles: u8) {
    let db = rusqlite::Connection::open(shapes_store(f)).unwrap();
    let chunks: Vec<(i64, Vec<u8>)> = db
        .prepare(
            "SELECT c.id, c.occurrences FROM chunks c JOIN documents d ON d.id = c.document_id
             WHERE d.relative_path LIKE ?1",
        )
        .unwrap()
        .query_map([format!("%{file}")], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut changed = 0;
    for (id, blob) in chunks {
        let document = zstd::decode_all(blob.as_slice()).unwrap();
        let (mut at, mut out) = (0, Vec::new());
        while at < document.len() {
            // Every field of `scip.Document { occurrences }` is length-delimited.
            let tag = varint(&document, &mut at);
            assert_eq!(tag & 7, 2, "unexpected field in a chunk");
            let len = varint(&document, &mut at) as usize;
            let mut occurrence = document[at..at + len].to_vec();
            at += len;
            // Field 1, the packed range, comes first; its first number is the line.
            assert_eq!(occurrence[0], 0x0a, "range is not the first field");
            let mut inner = 1;
            varint(&occurrence, &mut inner);
            if varint(&occurrence, &mut inner) + 1 == line {
                occurrence.extend([0x18, roles]); // symbol_roles; the last value wins
                changed += 1;
            }
            put_varint(&mut out, tag);
            put_varint(&mut out, occurrence.len() as u64);
            out.extend(occurrence);
        }
        let blob = zstd::encode_all(out.as_slice(), 1).unwrap();
        db.execute(
            "UPDATE chunks SET occurrences = ?1 WHERE id = ?2",
            rusqlite::params![blob, id],
        )
        .unwrap();
    }
    assert!(changed > 0, "no occurrence on {file}:{line}");
}

#[test]
fn kind_keeps_only_the_rows_of_that_kind() {
    let f = fixture();
    set_roles(&f, "__init__.py", 3, 2); // Import
    set_roles(&f, "cli.py", 3, 2); // Import
    set_roles(&f, "cli.py", 9, 4); // WriteAccess

    // A changed file, so the answer also holds a text row, which has no kind.
    f.write(
        "shapes/extra.py",
        "from shapes.geometry import make_circle\n",
    );
    let (_, all) = f.run(&["refs", "make_circle"]);
    assert!(all.contains("heuristic (text) shapes/extra.py:1"), "{all}");
    let cases: [(&str, &[&str]); 4] = [
        ("def", &["shapes/geometry.py:26  definition"]),
        (
            "read",
            &["shapes/report.py:3  read", "shapes/report.py:7  read"],
        ),
        ("write", &["shapes/cli.py:9  write"]),
        (
            "import",
            &["shapes/__init__.py:3  import", "shapes/cli.py:3  import"],
        ),
    ];
    for (kind, expected) in cases {
        let (code, out) = f.run(&["refs", "make_circle", "--kind", kind]);
        assert_eq!(code, 0, "{out}");
        let found: Vec<&str> = rows(&out, "exact")
            .iter()
            .map(|row| row.trim_start_matches("exact "))
            .collect();
        assert_eq!(found, expected, "--kind {kind}:\n{out}");
        assert!(!out.contains("shapes/extra.py"), "--kind {kind}:\n{out}");
    }
}

#[test]
fn a_body_search_over_the_byte_bound_is_skipped_and_says_so() {
    // `max` and `shape` occur only inside `largest`'s body, so its row is there through the
    // body search alone.
    let f = fixture();
    let (_, out) = f.run(&["search", "max", "shape"]);
    assert!(
        out.contains("function shapes.report.largest  (body: line 13)"),
        "{out}"
    );
    assert!(!out.contains("bodies were not searched"), "{out}");

    let config = f.dir.path().join("dreamference.toml");
    std::fs::write(&config, "code_index_scan_max_bytes = 1\n").unwrap();
    let bounded = [("DREAMFERENCE_CONFIG_PATH", config.to_str().unwrap())];
    let (code, out) = f.run_env(&["search", "max", "shape"], &bounded);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("bodies were not searched"), "{out}");
    assert!(
        out.contains("rows are name and documentation matches only"),
        "{out}"
    );
    assert!(!out.contains("(body:"), "{out}");
    assert!(!out.contains("shapes.report.largest"), "{out}");
    // Name matches still come back.
    let (_, out) = f.run_env(&["search", "circle"], &bounded);
    assert!(out.contains("make_circle"), "{out}");
    assert!(!out.contains("(body:"), "{out}");
}

#[test]
#[cfg(unix)]
fn colliding_roots_do_not_share_a_graph() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().canonicalize().unwrap();
    let cache = tmp.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let repo = |rel: &str| {
        let root = tmp.join(rel);
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q"]);
        ragon_code::paths::Repo::discover(&root).unwrap().main_root
    };
    let (first, second) = (repo("app-core"), repo("app/core"));
    let name = ragon_code::graph::project_name(&first);
    assert_eq!(name, ragon_code::graph::project_name(&second));
    // The first repository's graph, under the name and root an index run records.
    let db = cache.join(format!("{name}.db"));
    std::fs::copy(common::fixture_dir().join("stores/graph.db"), &db).unwrap();
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    let old: String = conn
        .query_row(
            "SELECT name FROM projects WHERE name NOT LIKE '%::%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    for sql in [
        "UPDATE nodes SET project = ?1 WHERE project = ?2",
        "UPDATE edges SET project = ?1 WHERE project = ?2",
        "UPDATE projects SET name = ?1 WHERE name = ?2",
    ] {
        conn.execute(sql, [&name, &old]).unwrap();
    }
    conn.execute(
        "UPDATE projects SET root_path = ?1 WHERE name = ?2",
        [first.to_str().unwrap(), &name],
    )
    .unwrap();
    drop(conn);
    let run = |cwd: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_ragon-code"))
            .args(args)
            .current_dir(cwd)
            .env("HOME", &tmp)
            .env("CBM_CACHE_DIR", &cache)
            .env("RAGON_CODE_SCRATCH_DIR", tmp.join("scratch"))
            .env_remove("RAGON_CODE_GRAPH_DB")
            .env_remove("RAGON_CODE_PROJECT")
            .env_remove("RAGON_CODE_ROOT")
            .env_remove("RAGON_CODE_STATE_DIR")
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    // Its own repository is answered from it.
    let (code, said) = run(&first, &["def", "summary"]);
    assert_eq!(code, Some(0), "{said}");
    let (code, said) = run(&second, &["def", "summary"]);
    assert_eq!(
        code,
        Some(3),
        "answered from another repository's graph: {said}"
    );
    let (code, said) = run(&second, &["forget"]);
    assert_eq!(code, Some(0), "{said}");
    assert!(db.is_file(), "forget deleted another repository's graph");
    let (code, said) = run(&first, &["forget"]);
    assert_eq!(code, Some(0), "{said}");
    assert!(!db.exists(), "forget kept the repository's own graph");
}
