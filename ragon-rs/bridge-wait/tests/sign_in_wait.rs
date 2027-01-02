use std::fs;
use std::sync::Barrier;
use std::thread;

use ragon_bridge_wait::{Pairing, WaitCode, WaitStore, back_line, wait_line};

use WaitCode::{SignInAfterReset, SignInAfterUpdate, SignInEnded};

const CHAT: &str = "telegram:42";
const START: u64 = 20_000;

fn pairing() -> Pairing {
    Pairing::new("account-a", &[65; 24])
}

#[test]
fn workers_and_restart_share_one_hour_across_reasons() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let start = Barrier::new(2);
    let mut initial = thread::scope(|scope| {
        let send = |code| {
            let store = WaitStore::new(path);
            let start = &start;
            scope.spawn(move || {
                start.wait();
                store.reserve(CHAT, &pairing(), code, START).unwrap()
            })
        };
        [send(SignInAfterUpdate), send(SignInAfterReset)].map(|worker| worker.join().unwrap())
    });
    initial.sort();
    assert_eq!(
        initial,
        [false, true],
        "one of two workers reserves the hour"
    );
    for elapsed in [1, 120, 3599] {
        assert!(
            !WaitStore::new(path)
                .reserve(CHAT, &pairing(), SignInEnded, START + elapsed)
                .unwrap(),
            "a newly opened store keeps the reservation"
        );
    }
    assert!(
        WaitStore::new(path)
            .reserve(CHAT, &pairing(), SignInEnded, START + 3600)
            .unwrap()
    );
    assert!(
        WaitStore::new(path)
            .reserve("matrix:42", &pairing(), SignInEnded, START + 3600)
            .unwrap()
    );
}

#[test]
fn recovery_survives_restart_until_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let store = || WaitStore::new(dir.path());
    assert!(
        store()
            .reserve(CHAT, &pairing(), SignInEnded, START)
            .unwrap()
    );
    {
        let attempt = store().pending(CHAT, &pairing()).unwrap();
        assert!(attempt.is_some(), "a wait creates a recovery line");
    }
    let retry = store()
        .pending(CHAT, &pairing())
        .unwrap()
        .expect("keep it across restart");
    store().delivered(retry).unwrap();
    assert!(
        store().pending(CHAT, &pairing()).unwrap().is_none(),
        "remove after acceptance"
    );
}

#[test]
fn recovery_acknowledgement_does_not_remove_a_newer_wait() {
    let dir = tempfile::tempdir().unwrap();
    let store = WaitStore::new(dir.path());
    assert!(store.reserve(CHAT, &pairing(), SignInEnded, START).unwrap());
    let old = store.pending(CHAT, &pairing()).unwrap().unwrap();
    assert!(
        store
            .reserve(CHAT, &pairing(), SignInAfterReset, START + 3600)
            .unwrap()
    );
    store.delivered(old).unwrap();
    assert!(store.pending(CHAT, &pairing()).unwrap().is_some());
}

#[test]
fn account_and_pairing_bound_rows_can_be_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let store = WaitStore::new(dir.path());
    let other_account = Pairing::new("account-b", &[65; 24]);
    let other_pairing = Pairing::new("account-a", &[66; 24]);
    assert!(store.reserve(CHAT, &pairing(), SignInEnded, START).unwrap());
    assert!(store.pending(CHAT, &other_account).unwrap().is_none());
    assert!(store.pending(CHAT, &other_pairing).unwrap().is_none());
    assert!(
        store
            .reserve(CHAT, &other_account, SignInEnded, START)
            .unwrap()
    );
    assert!(
        store
            .reserve(CHAT, &other_pairing, SignInEnded, START)
            .unwrap()
    );
    store.discard(CHAT, &pairing()).unwrap();
    assert!(
        store.pending(CHAT, &other_pairing).unwrap().is_some(),
        "ignore stale unpair"
    );
    store.discard(CHAT, &other_pairing).unwrap();
    assert!(store.pending(CHAT, &other_pairing).unwrap().is_none());
    assert!(
        store
            .reserve(CHAT, &other_pairing, SignInEnded, START)
            .unwrap()
    );
}

#[test]
fn backwards_clock_restarts_the_hour_without_indefinite_suppression() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    assert!(
        WaitStore::new(path)
            .reserve(CHAT, &pairing(), SignInEnded, START)
            .unwrap()
    );
    for now in [10, 11, 3609] {
        assert!(
            !WaitStore::new(path)
                .reserve(CHAT, &pairing(), SignInEnded, now)
                .unwrap()
        );
    }
    assert!(
        WaitStore::new(path)
            .reserve(CHAT, &pairing(), SignInEnded, 3610)
            .unwrap()
    );
}

#[test]
fn damaged_record_is_replaced_once_and_the_replacement_counts() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("sign-in-wait.json"), b"[{").unwrap();
    assert!(
        WaitStore::new(dir.path())
            .reserve(CHAT, &pairing(), SignInEnded, START)
            .unwrap()
    );
    assert!(
        !WaitStore::new(dir.path())
            .reserve(CHAT, &pairing(), SignInAfterReset, START + 1)
            .unwrap()
    );
}

#[test]
fn record_bytes_contain_only_the_five_wait_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sign-in-wait.json");
    let message = "This is fixture prose that must never reach the record.";
    let _sentence = wait_line(SignInAfterReset, message, None, None);
    assert!(
        WaitStore::new(dir.path())
            .reserve(CHAT, &pairing(), SignInAfterReset, START)
            .unwrap()
    );
    let bytes = fs::read(&path).unwrap();
    assert!(
        !bytes
            .windows(message.len())
            .any(|part| part == message.as_bytes())
    );
    assert!(!bytes.windows(24).any(|part| part == [65; 24]));
    let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(record["cooldown"].as_array().unwrap().is_empty());
    let row = record["waiting"][0].as_object().unwrap();
    assert_eq!(row.len(), 5);
    assert_eq!(row["conversation_id"], CHAT);
    assert_eq!(row["user_id"], "account-a");
    assert_eq!(row["code"], "sign_in_after_reset");
    assert_eq!(row["time"], START);
    let hash = row["pairing_hash"].as_str().unwrap();
    assert!(hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn fixed_english_lines_match_the_spec() {
    assert_eq!(
        wait_line(SignInAfterUpdate, "", None, None),
        "I cannot answer yet: after an update, you need to sign in to Ragon again on the computer this bridge runs on."
    );
    assert_eq!(
        wait_line(SignInAfterReset, "", None, None),
        "I cannot answer yet: your password was reset, so sign in to Ragon on the computer this bridge runs on with the password from your administrator."
    );
    assert_eq!(
        wait_line(SignInEnded, "", None, None),
        "I cannot answer yet: your sign-in has ended, so sign in to Ragon again on the computer this bridge runs on. If your password does not work, ask your administrator."
    );
    assert_eq!(
        back_line(None),
        "I can answer again. Please send your question once more."
    );
}

#[test]
fn script_then_messenger_then_node_then_english_select_the_lines() {
    for (locale, prefix) in [
        ("pt_PT.UTF-8", "Ainda não"),
        ("ES-mx", "Aún no"),
        ("de-DE", "Ich kann"),
        ("fr", "Je ne peux"),
        ("ko", "아직"),
        ("zh", "我暂时"),
    ] {
        for code in [SignInAfterUpdate, SignInAfterReset, SignInEnded] {
            let local = wait_line(code, "", None, Some(locale));
            assert!(local.starts_with(prefix), "all wait reasons use {locale}");
            assert_eq!(wait_line(code, "hello", Some(locale), Some("en")), local);
        }
        assert_ne!(back_line(Some(locale)), back_line(None));
    }
    let line = |text, messenger, node| wait_line(SignInEnded, text, messenger, node);
    assert_eq!(
        line("질문", Some("zh"), Some("pt")),
        line("", None, Some("ko"))
    );
    assert_eq!(
        line("𠀀", Some("ko"), Some("es")),
        line("", None, Some("zh"))
    );
    assert_eq!(
        line("mixed 漢 한", Some("zh"), None),
        line("", None, Some("ko"))
    );
    assert_eq!(line("", Some("ru"), Some("fr")), line("", None, Some("fr")));
    assert_eq!(line("", None, Some("C")), line("", None, None));
    assert_eq!(back_line(Some("unsupported")), back_line(None));
}

#[test]
fn damage_does_not_reopen_the_hour_for_previously_reserved_conversations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let store = WaitStore::new(path);
    for chat in [CHAT, "matrix:43"] {
        assert!(
            store.reserve(chat, &pairing(), SignInEnded, START).unwrap(),
            "seed a reservation"
        );
    }
    fs::write(path.join("sign-in-wait.json"), b"[{").unwrap();
    let recovered = WaitStore::new(path);
    for chat in [CHAT, "matrix:43"] {
        assert!(
            !recovered
                .reserve(chat, &pairing(), SignInEnded, START + 1)
                .unwrap()
        );
        assert!(recovered.pending(chat, &pairing()).unwrap().is_some());
    }
    assert!(
        recovered
            .reserve(CHAT, &pairing(), SignInEnded, START + 3600)
            .unwrap()
    );
}

#[test]
fn acknowledged_recovery_keeps_cooldown_without_another_back_line() {
    let dir = tempfile::tempdir().unwrap();
    let store = WaitStore::new(dir.path());
    assert!(
        store.reserve(CHAT, &pairing(), SignInEnded, START).unwrap(),
        "seed the wait"
    );
    let recovery = store.pending(CHAT, &pairing()).unwrap().expect("back line");
    assert_eq!(
        store.pending(CHAT, &pairing()).err().unwrap().kind(),
        std::io::ErrorKind::WouldBlock
    );
    store.delivered(recovery).unwrap();
    assert!(
        WaitStore::new(dir.path())
            .pending(CHAT, &pairing())
            .unwrap()
            .is_none()
    );
    assert!(
        !store
            .reserve(CHAT, &pairing(), SignInAfterReset, START + 1)
            .unwrap()
    );
    assert!(
        store
            .reserve(CHAT, &pairing(), SignInAfterReset, START + 3600)
            .unwrap()
    );

    store
        .delivered(store.pending(CHAT, &pairing()).unwrap().unwrap())
        .unwrap();
    store.discard(CHAT, &pairing()).unwrap();
    assert!(
        store
            .reserve(CHAT, &pairing(), SignInEnded, START + 3601)
            .unwrap()
    );
}

#[test]
fn a_group_reservation_counts_the_hour_without_creating_a_back_line() {
    let dir = tempfile::tempdir().unwrap();
    let store = WaitStore::new(dir.path());
    assert_eq!(
        ragon_bridge_wait::GENERIC_LINE,
        "I cannot answer at the moment."
    );
    assert!(
        store
            .reserve_group(CHAT, &pairing(), SignInEnded, START)
            .unwrap(),
        "the first group wait reserves a generic line"
    );
    assert!(
        !WaitStore::new(dir.path())
            .reserve_group(CHAT, &pairing(), SignInAfterReset, START + 1)
            .unwrap()
    );
    assert!(store.pending(CHAT, &pairing()).unwrap().is_none());
    assert!(
        store
            .reserve_group(CHAT, &pairing(), SignInAfterReset, START + 3600)
            .unwrap()
    );
}

#[test]
fn japanese_text_is_not_answered_in_chinese() {
    for (text, messenger) in [
        ("今日は会議がありますか？", Some("ja")),
        ("東京のホテル", Some("ja")),
        ("東京ホテル", None),
        ("東京ﾎﾃﾙ", Some("zh")),
        ("東京会議", Some("ja-JP")),
    ] {
        for node in [None, Some("de")] {
            assert_eq!(
                wait_line(SignInEnded, text, messenger, node),
                wait_line(SignInEnded, "", messenger, node),
                "{text}"
            );
        }
    }
}

#[test]
fn the_group_line_uses_the_same_language_selection_as_the_wait_lines() {
    // Exercise the existing group text before the locale-aware function exists.
    let generic_line = |_, _, _| ragon_bridge_wait::GENERIC_LINE;
    let english = "I cannot answer at the moment.";
    for (locale, expected) in [
        ("en", english),
        ("pt", "De momento, não posso responder."),
        ("es", "No puedo responder en este momento."),
        ("de", "Ich kann gerade nicht antworten."),
        ("fr", "Je ne peux pas répondre pour le moment."),
        ("ko", "지금은 답변할 수 없습니다."),
        ("zh", "我暂时无法回答。"),
    ] {
        assert_eq!(generic_line("", Some(locale), Some("en")), expected, "{locale}");
        assert_eq!(generic_line("", None, Some(locale)), expected, "{locale}");
    }
    assert_eq!(generic_line("", Some("ja"), None), english);
    assert_eq!(generic_line("질문", Some("zh"), Some("de")), "지금은 답변할 수 없습니다.");
    assert_eq!(generic_line("問題", Some("ko"), Some("de")), "我暂时无法回答。");
    assert_eq!(generic_line("東京のホテル", Some("ja"), Some("de")), "Ich kann gerade nicht antworten.");
}

#[test]
fn the_german_reset_line_closes_its_relative_clause() {
    assert!(wait_line(SignInAfterReset, "", None, Some("de")).contains("gegeben hat, bei Ragon"));
}

#[cfg(unix)]
#[test]
fn an_unwritable_state_folder_hands_out_no_back_line() {
    // Not meaningful as root, which ignores the folder mode.
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let store = WaitStore::new(dir.path());
    assert!(store.reserve(CHAT, &pairing(), SignInEnded, START).unwrap());
    drop(store.pending(CHAT, &pairing()).unwrap()); // creates the lock file
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
    let refused = store.pending(CHAT, &pairing());
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(refused, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied));
    assert!(store.pending(CHAT, &pairing()).unwrap().is_some());
}
