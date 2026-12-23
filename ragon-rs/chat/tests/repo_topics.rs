//! `repo-topics.json`: the map from a Telegram chat and repository to its forum topic.

use ragon_chat::store::{is_repo_topic, load_repo_topics, repo_for_topic, repo_topic, repo_topics_path, set_repo_topic};

#[test]
fn a_topic_round_trips_both_ways_and_is_scoped_to_its_chat() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    assert_eq!(repo_topic(dir, 1, "a"), None);
    assert!(!is_repo_topic(dir, 1, 10));
    set_repo_topic(dir, 1, "a", 10);
    set_repo_topic(dir, 2, "a", 20);
    assert_eq!(repo_topic(dir, 1, "a"), Some(10));
    assert_eq!(repo_topic(dir, 2, "a"), Some(20));
    assert_eq!(repo_for_topic(dir, 1, 10).as_deref(), Some("a"));
    assert_eq!(repo_for_topic(dir, 2, 10), None, "another chat's topic id is not this chat's");
    assert!(is_repo_topic(dir, 2, 20));
}

#[test]
fn a_topic_id_belongs_to_one_repo_in_a_chat() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    set_repo_topic(dir, 1, "a", 10);
    set_repo_topic(dir, 1, "b", 10);
    assert_eq!(repo_topic(dir, 1, "a"), None, "the older repo lost the shared topic");
    assert_eq!(repo_for_topic(dir, 1, 10).as_deref(), Some("b"));
    set_repo_topic(dir, 2, "c", 10);
    assert_eq!(repo_topic(dir, 1, "b"), Some(10), "the same id in another chat is untouched");
    assert_eq!(repo_for_topic(dir, 2, 10).as_deref(), Some("c"));
}

#[test]
fn a_repo_name_with_a_colon_keeps_its_whole_name() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    set_repo_topic(dir, 5, "org:repo", 7);
    assert_eq!(repo_for_topic(dir, 5, 7).as_deref(), Some("org:repo"));
}

#[test]
fn the_flat_legacy_shape_is_read_and_the_next_write_nests_it() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(repo_topics_path(dir), r#"{"1:old":4,"1:bad":"x","1:float":1.5}"#).unwrap();
    let map = load_repo_topics(dir);
    assert_eq!(map.len(), 1, "only integer topic IDs are loaded");
    assert_eq!(repo_topic(dir, 1, "float"), None);
    assert_eq!(repo_topic(dir, 1, "old"), Some(4));
    set_repo_topic(dir, 1, "new", 5);
    let text = std::fs::read_to_string(repo_topics_path(dir)).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value["topics"]["1:old"], 4);
    assert_eq!(value["topics"]["1:new"], 5);
}

#[test]
fn a_missing_or_corrupt_file_reads_as_empty_and_the_next_write_repairs_it() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    assert!(load_repo_topics(dir).is_empty());
    std::fs::write(repo_topics_path(dir), "{not json").unwrap();
    assert!(load_repo_topics(dir).is_empty());
    assert_eq!(repo_topic(dir, 1, "a"), None);
    set_repo_topic(dir, 1, "a", 3);
    assert_eq!(repo_topic(dir, 1, "a"), Some(3));
}

#[test]
fn an_array_root_reads_as_empty() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(repo_topics_path(dir), "[1,2]").unwrap();
    assert!(load_repo_topics(dir).is_empty());
}

#[cfg(unix)]
#[test]
fn the_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    set_repo_topic(dir, 1, "a", 3);
    let mode = std::fs::metadata(repo_topics_path(dir)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}
