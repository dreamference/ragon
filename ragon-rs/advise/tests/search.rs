//! Searches that run at the same time: never an older result over a newer one.
use ragon_advise::resolve::recall;
use ragon_advise::search::Search;
use std::path::PathBuf;

fn home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("ragon-advise-search-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    home
}

#[test]
fn an_older_search_never_replaces_what_a_newer_one_found() {
    let home = home("order");
    let (older, newer) = (Search::begin(&home), Search::begin(&home));
    newer.remember("newer");
    older.remember("older");
    assert_eq!(recall(&home).as_deref(), Some("newer"));
    // In the order they began, the later one still wins, and so does every search after it.
    let (older, newer) = (Search::begin(&home), Search::begin(&home));
    older.remember("older");
    assert_eq!(recall(&home).as_deref(), Some("older"));
    newer.remember("newer");
    assert_eq!(recall(&home).as_deref(), Some("newer"));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_newer_search_that_finds_nothing_does_not_hide_an_older_result() {
    let home = home("nothing");
    let older = Search::begin(&home);
    drop(Search::begin(&home));
    older.remember("found");
    assert_eq!(recall(&home).as_deref(), Some("found"));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_damaged_record_is_as_good_as_none() {
    let home = home("damaged");
    std::fs::create_dir_all(&home).unwrap();
    for text in ["", "{\"begun\":", "[1]", "{\"begun\":\"x\",\"stored\":-1}"] {
        std::fs::write(home.join("searches.json"), text).unwrap();
        Search::begin(&home).remember("found");
        assert_eq!(recall(&home).as_deref(), Some("found"), "{text:?}");
        std::fs::remove_file(home.join("node")).unwrap();
    }
    let _ = std::fs::remove_dir_all(home);
}
