//! The searches beside a session: one at a time, not at every start, and never an older result over a
//! newer one.
use ragon_advise::resolve::recall;
use ragon_advise::search::{RETRY_AFTER, Search, claim, hold};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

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
fn starts_search_once_until_the_wait_is_over_or_a_node_is_paired() {
    let home = home("claim");
    let start = SystemTime::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let paired = Some(start - Duration::from_secs(60));
    assert!(claim(&home, paired, start));
    assert!(!claim(&home, paired, at(1)) && !claim(&home, None, at(2)));
    // A node paired since then is looked for at the next start, once.
    assert!(claim(&home, Some(at(3)), at(4)));
    assert!(!claim(&home, Some(at(3)), at(5)));
    let later = at(4) + RETRY_AFTER;
    assert!(claim(&home, Some(at(3)), later) && !claim(&home, Some(at(3)), later));
    // A clock set back does not stop the search for long.
    assert!(claim(&home, paired, start));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_start_does_not_search_while_another_search_runs() {
    let home = home("running");
    let running = hold(&home).unwrap();
    assert!(hold(&home).is_none());
    assert!(!claim(&home, None, SystemTime::now()));
    drop(running);
    // The refused start recorded nothing, so the next one searches.
    assert!(claim(&home, None, SystemTime::now()));
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_damaged_record_is_as_good_as_none() {
    let home = home("damaged");
    std::fs::create_dir_all(&home).unwrap();
    for text in ["", "{\"begun\":", "[1]", "{\"begun\":\"x\",\"stored\":-1,\"started_ms\":null}"] {
        std::fs::write(home.join("searches.json"), text).unwrap();
        assert!(claim(&home, None, SystemTime::now()), "{text:?}");
        std::fs::write(home.join("searches.json"), text).unwrap();
        Search::begin(&home).remember("found");
        assert_eq!(recall(&home).as_deref(), Some("found"), "{text:?}");
        std::fs::remove_file(home.join("node")).unwrap();
    }
    let _ = std::fs::remove_dir_all(home);
}
