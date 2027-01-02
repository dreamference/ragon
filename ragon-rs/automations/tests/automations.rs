//! Tests of `ragon-automations` through its public API: the same cases as the contract tests of
//! `ragon-rs-automations@1` (`contracts/ragon-rs-automations/v1/tests/contract.rs`), run here
//! against the crate itself.

use std::collections::BTreeMap;
use std::fs;

use chrono::{TimeZone, Utc};
use ragon_automations::{
    ADDITIONAL_CONTEXT_KEY, AutomationCreate, AutomationFile, AutomationInfo, AutomationKind,
    AutomationPatch, AutomationStatus, AutomationStore, CatchUpPolicy, DEFAULT_CATCH_UP_HOURS,
    DEFAULT_HEARTBEAT_FLOOR_MINUTES, DEFAULT_MAX_MINUTES, HEARTBEAT_ENVELOPE_LIMIT,
    MEMORY_WARN_BYTES, NO_FINDINGS_SENTINEL, NightRole, NotifyPolicy, RUN_RETENTION_DAYS,
    RruleFreq, RruleWeekday, RunMode, RunRecord, RunState, SchedulerState, Sidecar, SidecarKind,
    THREAD_SOURCE_AUTOMATION, TRASH_RETENTION_DAYS, TURN_TRIGGER_CRON, TURN_TRIGGER_HEARTBEAT,
    due_between, format_automation_info, format_heartbeat_envelope, has_findings, make_run_id,
    next_due_time, next_occurrences, parse_rrule, validate_automation_id,
    validate_heartbeat_prompt,
};
use tempfile::TempDir;

#[test]
fn old_run_record_outlives_its_worktree() {
    let home = TempDir::new().unwrap();
    let store = AutomationStore::new(home.path());
    let file = AutomationFile::new(AutomationCreate {
        id: Some("daily-check".into()),
        kind: AutomationKind::Cron,
        name: "Daily check".into(),
        prompt: "Check".into(),
        status: AutomationStatus::Active,
        rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0".into(),
        cwds: vec![],
        model: None,
        reasoning_effort: None,
        target_thread_id: None,
        destination: None,
        extra: Default::default(),
    }, 0).unwrap();
    store.create(&file, None).unwrap();
    let checkout = home.path().join("session-worktrees/run-old");
    fs::create_dir_all(&checkout).unwrap();
    let mut record = RunRecord::starting("run-old", "daily-check", 0, 0, None);
    record.state = RunState::Done;
    record.worktree = Some(checkout.to_string_lossy().into_owned());
    store.save_run(&record).unwrap();

    let now = i64::from(RUN_RETENTION_DAYS + 1) * 86_400_000;
    assert_eq!(store.prune_runs(now).unwrap(), 0, "pruning lost a retained checkout's record");
    assert!(store.load_run("daily-check", "run-old").is_ok());
    fs::remove_dir(&checkout).unwrap();
    assert_eq!(store.prune_runs(now).unwrap(), 1);
}

#[test]
fn protocol_constants_match_spec() {
    assert_eq!(THREAD_SOURCE_AUTOMATION, "automation");
    assert_eq!(TURN_TRIGGER_CRON, "automation_cron_scheduled");
    assert_eq!(TURN_TRIGGER_HEARTBEAT, "automation_heartbeat_scheduled");
    assert_eq!(ADDITIONAL_CONTEXT_KEY, "automation_info");
    assert_eq!(NO_FINDINGS_SENTINEL, "NO_FINDINGS");
    assert_eq!(HEARTBEAT_ENVELOPE_LIMIT, 3_600);
}

#[test]
fn format_preserving_round_trip_keeps_comments_order_and_unknown_keys() {
    let fixture = "\
# Upstream desktop scheduled task fixture
version = 1
id = \"morning-triage-a1b2c3\"
kind = \"cron\"
name = \"Morning triage\" # inline comment on name
prompt = \"Check failing nightly jobs.\"
status = \"ACTIVE\"
rrule = \"FREQ=DAILY;BYHOUR=9;BYMINUTE=0\"
cwds = [\"/workspace/project\"]
model = \"custom-local-qwen\"
reasoning_effort = \"medium\"
upstream_future_flag = true
upstream_ui_color = \"amber\"
created_at = 1764000000000
updated_at = 1764000000000
";

    let mut file = AutomationFile::parse(fixture).expect("valid upstream fixture");
    assert_eq!(
        file.extra.get("upstream_future_flag"),
        Some(&toml::Value::Boolean(true))
    );
    assert_eq!(
        file.extra.get("upstream_ui_color"),
        Some(&toml::Value::String("amber".to_owned()))
    );

    // Edit name, then status (§6.3): comments, order, model, rrule prefix style and unknown keys survive.
    file.apply_patch(
        &AutomationPatch {
            name: Some("Updated triage".to_owned()),
            ..AutomationPatch::default()
        },
        1_764_000_060_000,
    )
    .expect("patch name");

    file.apply_patch(
        &AutomationPatch {
            status: Some(AutomationStatus::Paused),
            ..AutomationPatch::default()
        },
        1_764_000_120_000,
    )
    .expect("patch status");

    let out = file.to_toml_string().expect("render edited TOML");
    let expected = fixture
        .replace(
            "name = \"Morning triage\" # inline comment on name",
            "name = \"Updated triage\" # inline comment on name",
        )
        .replace("status = \"ACTIVE\"", "status = \"PAUSED\"")
        .replace("updated_at = 1764000000000", "updated_at = 1764000120000");
    assert_eq!(out, expected);

    // Direct mutation of pub fields on AutomationFile also reconciles into to_toml_string / save_file
    // while preserving comments, order, and unknown keys.
    file.status = AutomationStatus::Active;
    file.prompt = "Check nightly + canary jobs.".to_owned();
    file.updated_at = 1_764_000_180_000;
    let direct_out = file.to_toml_string().expect("render direct field mutation");
    let direct_expected = fixture
        .replace(
            "name = \"Morning triage\" # inline comment on name",
            "name = \"Updated triage\" # inline comment on name",
        )
        .replace(
            "prompt = \"Check failing nightly jobs.\"",
            "prompt = \"Check nightly + canary jobs.\"",
        )
        .replace("updated_at = 1764000000000", "updated_at = 1764000180000");
    assert_eq!(direct_out, direct_expected);
}

#[test]
fn reported_upstream_bugs_stay_fixed() {
    let tmp = TempDir::new().expect("tempdir");
    let store = AutomationStore::new(tmp.path());

    // PAUSED stays PAUSED (#36256) and custom model survives create + update without model (#24007, #23798).
    let created = AutomationFile::new(
        AutomationCreate {
            id: Some("paused-custom-000001".to_owned()),
            kind: AutomationKind::Cron,
            name: "Audit check".to_owned(),
            prompt: "Run lint.".to_owned(),
            status: AutomationStatus::Paused,
            rrule: "FREQ=DAILY;BYHOUR=8;BYMINUTE=30".to_owned(),
            cwds: vec!["/repo/one".to_owned()],
            model: Some("custom/qwen3.8-special".to_owned()),
            reasoning_effort: Some("high".to_owned()),
            target_thread_id: None,
            destination: None,
            extra: BTreeMap::from([(
                "vendor_hint".to_owned(),
                toml::Value::String("keep".to_owned()),
            )]),
        },
        1_764_100_000_000,
    )
    .expect("new automation");
    // New files carry the prefixed RRULE form (§1.2 row 25).
    assert!(created.rrule.starts_with("RRULE:"));
    assert_eq!(created.status, AutomationStatus::Paused);

    store.create(&created, None).expect("store create");
    let loaded = store.load("paused-custom-000001").expect("store load");
    let loaded_file = loaded.file.expect("valid file");
    assert_eq!(loaded_file.status, AutomationStatus::Paused);
    assert_eq!(loaded_file.model.as_deref(), Some("custom/qwen3.8-special"));

    // Update prompt without passing model or status (#39899, #24007, #23798):
    // prompt updates for the next run, PAUSED stays PAUSED, custom model and unknown key survive.
    let updated = store
        .update(
            "paused-custom-000001",
            &AutomationPatch {
                prompt: Some("Run lint and security checks.".to_owned()),
                ..AutomationPatch::default()
            },
            None,
            1_764_100_500_000,
        )
        .expect("store update");
    let updated_file = updated.file.expect("valid updated file");
    assert_eq!(updated_file.status, AutomationStatus::Paused);
    assert_eq!(updated_file.prompt, "Run lint and security checks.");
    assert_eq!(
        updated_file.model.as_deref(),
        Some("custom/qwen3.8-special")
    );
    assert_eq!(
        updated_file.extra.get("vendor_hint"),
        Some(&toml::Value::String("keep".to_owned()))
    );
}

#[test]
fn heartbeat_envelope_and_validation_rules() {
    assert!(validate_automation_id("valid_id-123").is_ok());
    assert!(validate_automation_id("").is_err());
    assert!(validate_automation_id("bad space").is_err());
    assert!(validate_automation_id(&"a".repeat(129)).is_err());

    let env =
        format_heartbeat_envelope("hb-check-01", "2026-12-03T15:00:00Z", "Watch build health.")
            .expect("heartbeat envelope");
    assert_eq!(
        env,
        "<heartbeat>\n  <automation_id>hb-check-01</automation_id>\n  <current_time_iso>2026-12-03T15:00:00Z</current_time_iso>\n  <instructions>\nWatch build health.\n  </instructions>\n</heartbeat>\n"
    );

    // Exact byte match with upstream's vector in history/src/heartbeat_tests.rs (§6.3).
    let upstream_env =
        format_heartbeat_envelope("monitor", "2026-09-23T00:00:00Z", "\n  Monitor only.\n\n")
            .expect("upstream vector");
    assert_eq!(
        upstream_env,
        "<heartbeat>\n  <automation_id>monitor</automation_id>\n  <current_time_iso>2026-09-23T00:00:00Z</current_time_iso>\n  <instructions>\n\n  Monitor only.\n\n\n  </instructions>\n</heartbeat>\n"
    );

    // Oversized heartbeat prompt is refused on save (§1.3 row 36).
    let huge = "x".repeat(3_600);
    assert!(validate_heartbeat_prompt("hb-check-01", &huge).is_err());
    let hb_create = AutomationFile::new(
        AutomationCreate {
            id: Some("hb-check-01".to_owned()),
            kind: AutomationKind::Heartbeat,
            name: "Oversized heartbeat".to_owned(),
            prompt: huge,
            status: AutomationStatus::Active,
            rrule: "RRULE:FREQ=MINUTELY;INTERVAL=15".to_owned(),
            cwds: vec![],
            model: None,
            reasoning_effort: None,
            target_thread_id: Some("thread-1".to_owned()),
            destination: Some("thread".to_owned()),
            extra: BTreeMap::new(),
        },
        1_764_000_000_000,
    );
    assert!(hb_create.is_err());
}

#[test]
fn rrule_parsing_validation_and_due_times() {
    // Both prefixed and unprefixed forms parse (§6.1).
    let r1 = parse_rrule("RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0").expect("prefixed");
    assert!(r1.had_prefix);
    assert_eq!(r1.freq, RruleFreq::Daily);

    let r2 = parse_rrule("FREQ=WEEKLY;BYDAY=MO,WE,FR;BYHOUR=10;BYMINUTE=30").expect("unprefixed");
    assert!(!r2.had_prefix);
    assert_eq!(r2.freq, RruleFreq::Weekly);
    assert_eq!(r2.by_day.len(), 3);
    assert_eq!(r2.by_day[0].weekday, RruleWeekday::Mo);

    // BYSECOND=0 accepted without flag; non-zero BYSECOND rounded and flagged (§6.1).
    let s0 = parse_rrule("FREQ=DAILY;BYHOUR=9;BYMINUTE=0;BYSECOND=0").expect("bysecond 0");
    assert!(!s0.rounded_bysecond);
    let s30 = parse_rrule("FREQ=DAILY;BYHOUR=9;BYMINUTE=0;BYSECOND=30").expect("bysecond 30");
    assert!(s30.rounded_bysecond);

    // Invalid rules refused with no crash (§1.3 row 45, §6.1).
    let err_mon = parse_rrule("FREQ=WEEKLY;BYDAY=MON").expect_err("MON must be rejected");
    assert!(!err_mon.to_string().is_empty());
    assert!(parse_rrule("BYHOUR=9;BYMINUTE=0").is_err());
    assert!(parse_rrule("FREQ=DAILY;UNKNOWN=1").is_err());
    assert!(parse_rrule("FREQ=DAILY;INTERVAL=0").is_err());
    assert!(parse_rrule("FREQ=DAILY;COUNT=2;UNTIL=20270101T000000Z").is_err());
    assert!(parse_rrule("FREQ=WEEKLY;BYDAY=1MO").is_err());
    assert!(parse_rrule("FREQ=WEEKLY;BYMONTHDAY=15").is_err());
    // Non-ASCII invalid RRULE and timezone strings must return Err and never panic (§1.3 row 45, §6.1).
    assert!(parse_rrule("FREQ=WEEKLY;BYDAY=月").is_err());
    assert!(parse_rrule("FREQ=WEEKLY;BYDAY=LÜN").is_err());
    assert!(next_due_time("FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "+12—0", 0, 0, None).is_err());
    assert!(next_due_time("FREQ=DAILY;BYHOUR=9;BYMINUTE=0", "Mars/Olympus", 0, 0, None).is_err());

    // Extreme INTERVAL, impossible dates (Feb 30), and wide anchor/after deltas must never panic or wrap.
    assert_eq!(
        next_due_time("FREQ=DAILY;INTERVAL=200000000", "UTC", 0, 0, None)
            .expect("extreme daily interval"),
        None
    );
    assert_eq!(
        next_occurrences("FREQ=DAILY;INTERVAL=2000000", "UTC", 0, 0, 5, None)
            .expect("daily past year 9999"),
        vec![172_800_000_000_000]
    );
    assert_eq!(
        next_due_time(
            "FREQ=DAILY;INTERVAL=1000;BYMONTH=2;BYMONTHDAY=30",
            "UTC",
            0,
            0,
            None
        )
        .expect("impossible feb 30"),
        None
    );
    assert_eq!(
        next_due_time("FREQ=MONTHLY;INTERVAL=3000000000", "UTC", 0, 0, None)
            .expect("monthly interval > i32::MAX"),
        None
    );
    assert_eq!(
        next_due_time("FREQ=YEARLY;INTERVAL=3000000000", "UTC", 0, 0, None)
            .expect("yearly interval > i32::MAX"),
        None
    );
    assert_eq!(
        next_due_time(
            "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
            "UTC",
            -1_000_000,
            i64::MAX,
            None
        )
        .expect("wide after - anchor"),
        None
    );

    // Multi-year anchor in the past on MINUTELY with BY* filter + heartbeat floor still finds next occurrence,
    // and multi-week due_between window (>10,000 occurrences) retains recent occurrences up to up_to_ms.
    let two_years_ago = Utc
        .with_ymd_and_hms(2024, 1, 1, 9, 0, 0)
        .single()
        .expect("2024")
        .timestamp_millis();
    let now_2026 = Utc
        .with_ymd_and_hms(2026, 12, 1, 8, 59, 0)
        .single()
        .expect("2026")
        .timestamp_millis();
    let min_byhour_due = next_due_time(
        "FREQ=MINUTELY;INTERVAL=1;BYHOUR=9",
        "UTC",
        two_years_ago,
        now_2026,
        Some(DEFAULT_HEARTBEAT_FLOOR_MINUTES),
    )
    .expect("minutely byhour after 2y");
    assert_eq!(
        min_byhour_due,
        Some(
            Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0)
                .single()
                .expect("09:00")
                .timestamp_millis()
        )
    );
    let ten_days_ms = 10 * 24 * 60 * 60_000_i64; // 14,400 1-minute ticks (> 10,000)
    let long_window = due_between(
        "FREQ=MINUTELY;INTERVAL=1",
        "UTC",
        now_2026,
        now_2026,
        now_2026 + ten_days_ms,
        None,
    )
    .expect("10d minutely due_between");
    assert_eq!(long_window.len(), 14_400);
    assert_eq!(long_window.last().copied(), Some(now_2026 + ten_days_ms));

    // Daily 09:00 UTC occurrences.
    let anchor = Utc
        .with_ymd_and_hms(2026, 12, 1, 8, 0, 0)
        .single()
        .expect("ts")
        .timestamp_millis();
    let next3 = next_occurrences(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        "UTC",
        anchor,
        anchor,
        3,
        None,
    )
    .expect("daily next 3");
    assert_eq!(
        next3,
        vec![
            Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0)
                .single()
                .expect("d1")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2026, 12, 2, 9, 0, 0)
                .single()
                .expect("d2")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2026, 12, 3, 9, 0, 0)
                .single()
                .expect("d3")
                .timestamp_millis(),
        ]
    );

    // Minutely INTERVAL=15 for heartbeats and INTERVAL=1 raised to 5-minute floor (§6.1, Q5).
    let hb15 = next_occurrences(
        "FREQ=MINUTELY;INTERVAL=15",
        "UTC",
        anchor,
        anchor,
        3,
        Some(DEFAULT_HEARTBEAT_FLOOR_MINUTES),
    )
    .expect("minutely 15");
    assert_eq!(
        hb15,
        vec![
            anchor + 15 * 60_000,
            anchor + 30 * 60_000,
            anchor + 45 * 60_000
        ]
    );

    let hb_times = next_occurrences(
        "RRULE:FREQ=MINUTELY;INTERVAL=1",
        "UTC",
        anchor,
        anchor,
        2,
        Some(DEFAULT_HEARTBEAT_FLOOR_MINUTES),
    )
    .expect("minutely with floor");
    assert_eq!(hb_times[0] - anchor, 5 * 60_000);
    assert_eq!(hb_times[1] - anchor, 10 * 60_000);

    // 5-minute floor also applies to non-MINUTELY sub-5m rules like FREQ=HOURLY;BYMINUTE=0,1,2,3,4,5.
    let hb_hourly_sub5 = next_occurrences(
        "FREQ=HOURLY;BYMINUTE=0,1,2,3,4,5",
        "UTC",
        anchor,
        anchor,
        2,
        Some(DEFAULT_HEARTBEAT_FLOOR_MINUTES),
    )
    .expect("hourly sub-5m with floor");
    assert_eq!(hb_hourly_sub5[0] - anchor, 5 * 60_000);
    assert_eq!(hb_hourly_sub5[1] - anchor, 60 * 60_000);

    // Non-zero BYSECOND rounds occurrences to the minute (:00) (§6.1).
    let anchor_with_sec = Utc
        .with_ymd_and_hms(2026, 12, 1, 8, 0, 45)
        .single()
        .expect("ts with sec")
        .timestamp_millis();
    let rounded_due = next_due_time(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0;BYSECOND=30",
        "UTC",
        anchor_with_sec,
        anchor_with_sec,
        None,
    )
    .expect("rounded bysecond due");
    assert_eq!(
        rounded_due,
        Some(
            Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0)
                .single()
                .expect("rounded to 09:00:00")
                .timestamp_millis()
        )
    );

    // Weekly MO,WE,FR due times (§6.1): 2026-12-01 is Tuesday -> Wed Dec 2, Fri Dec 4, Mon Dec 7.
    let weekly_mwf = next_occurrences(
        "FREQ=WEEKLY;BYDAY=MO,WE,FR;BYHOUR=10;BYMINUTE=30",
        "UTC",
        anchor,
        anchor,
        3,
        None,
    )
    .expect("weekly MO,WE,FR");
    assert_eq!(
        weekly_mwf,
        vec![
            Utc.with_ymd_and_hms(2026, 12, 2, 10, 30, 0)
                .single()
                .expect("wed")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2026, 12, 4, 10, 30, 0)
                .single()
                .expect("fri")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2026, 12, 7, 10, 30, 0)
                .single()
                .expect("mon")
                .timestamp_millis(),
        ]
    );

    // Docs' monthly 1st example and BYMONTHDAY=-1 (§6.1).
    let monthly_first = next_occurrences(
        "FREQ=MONTHLY;BYMONTHDAY=1;BYHOUR=9;BYMINUTE=0",
        "UTC",
        anchor,
        anchor,
        3,
        None,
    )
    .expect("monthly 1st");
    assert_eq!(
        monthly_first,
        vec![
            Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0)
                .single()
                .expect("dec 1")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2027, 1, 1, 9, 0, 0)
                .single()
                .expect("jan 1")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2027, 2, 1, 9, 0, 0)
                .single()
                .expect("feb 1")
                .timestamp_millis(),
        ]
    );

    let monthly_last = next_occurrences(
        "FREQ=MONTHLY;BYMONTHDAY=-1;BYHOUR=9;BYMINUTE=0",
        "UTC",
        anchor,
        anchor,
        3,
        None,
    )
    .expect("monthly -1");
    assert_eq!(
        monthly_last,
        vec![
            Utc.with_ymd_and_hms(2026, 12, 31, 9, 0, 0)
                .single()
                .expect("dec 31")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2027, 1, 31, 9, 0, 0)
                .single()
                .expect("jan 31")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2027, 2, 28, 9, 0, 0)
                .single()
                .expect("feb 28")
                .timestamp_millis(),
        ]
    );

    // RFC 5545 §3.3.10 WKST=MO vs WKST=SU on biweekly TU,SU starting Tue 1997-08-05 09:00 UTC.
    let wkst_anchor = Utc
        .with_ymd_and_hms(1997, 8, 5, 9, 0, 0)
        .single()
        .expect("1997-08-05")
        .timestamp_millis();
    let parsed_su =
        parse_rrule("FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU").expect("parse wkst=su");
    assert_eq!(parsed_su.wkst, RruleWeekday::Su);
    let wkst_mo = next_occurrences(
        "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO",
        "UTC",
        wkst_anchor,
        wkst_anchor - 1,
        4,
        None,
    )
    .expect("wkst=mo");
    assert_eq!(
        wkst_mo,
        vec![
            Utc.with_ymd_and_hms(1997, 8, 5, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
            Utc.with_ymd_and_hms(1997, 8, 10, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
            Utc.with_ymd_and_hms(1997, 8, 19, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
            Utc.with_ymd_and_hms(1997, 8, 24, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
        ]
    );
    let wkst_su = next_occurrences(
        "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
        "UTC",
        wkst_anchor,
        wkst_anchor - 1,
        4,
        None,
    )
    .expect("wkst=su");
    assert_eq!(
        wkst_su,
        vec![
            Utc.with_ymd_and_hms(1997, 8, 5, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
            Utc.with_ymd_and_hms(1997, 8, 17, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
            Utc.with_ymd_and_hms(1997, 8, 19, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
            Utc.with_ymd_and_hms(1997, 8, 31, 9, 0, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
        ]
    );

    // RFC 5545 YEARLY with BYDAY=20MO (20th Monday of the year, no BYMONTH).
    let y1997 = Utc
        .with_ymd_and_hms(1997, 1, 1, 9, 0, 0)
        .single()
        .expect("1997-01-01")
        .timestamp_millis();
    let monday_20th = next_due_time(
        "FREQ=YEARLY;BYDAY=20MO;BYHOUR=9;BYMINUTE=0",
        "UTC",
        y1997,
        y1997,
        None,
    )
    .expect("yearly 20MO");
    assert_eq!(
        monday_20th,
        Some(
            Utc.with_ymd_and_hms(1997, 5, 19, 9, 0, 0)
                .single()
                .expect("1997-05-19")
                .timestamp_millis()
        )
    );

    // Night Shift monthly D=31 via BYMONTHDAY=28,29,30,31;BYSETPOS=-1 hits Feb 28 (2027) and Feb 29 (2028) (§4.8, §6.1).
    let jan_anchor = Utc
        .with_ymd_and_hms(2027, 1, 1, 2, 0, 0)
        .single()
        .expect("jan 2027")
        .timestamp_millis();
    let feb_non_leap = next_due_time(
        "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1;BYHOUR=2;BYMINUTE=0",
        "UTC",
        jan_anchor,
        Utc.with_ymd_and_hms(2027, 2, 1, 0, 0, 0)
            .single()
            .expect("feb 2027")
            .timestamp_millis(),
        None,
    )
    .expect("feb 2027 last day");
    assert_eq!(
        feb_non_leap,
        Some(
            Utc.with_ymd_and_hms(2027, 2, 28, 2, 0, 0)
                .single()
                .expect("feb 28")
                .timestamp_millis()
        )
    );
    let feb_leap = next_due_time(
        "FREQ=MONTHLY;BYMONTHDAY=28,29,30,31;BYSETPOS=-1;BYHOUR=2;BYMINUTE=0",
        "UTC",
        jan_anchor,
        Utc.with_ymd_and_hms(2028, 2, 1, 0, 0, 0)
            .single()
            .expect("feb 2028")
            .timestamp_millis(),
        None,
    )
    .expect("feb 2028 last day");
    assert_eq!(
        feb_leap,
        Some(
            Utc.with_ymd_and_hms(2028, 2, 29, 2, 0, 0)
                .single()
                .expect("feb 29")
                .timestamp_millis()
        )
    );

    // due_between returns occurrences in (after_ms, up_to_ms].
    let window = due_between(
        "FREQ=HOURLY;INTERVAL=2",
        "UTC",
        anchor,
        anchor,
        anchor + 4 * 3_600_000,
        None,
    )
    .expect("hourly interval 2");
    assert_eq!(window, vec![anchor + 2 * 3_600_000, anchor + 4 * 3_600_000]);

    // COUNT and UNTIL (§6.1).
    let counted = next_occurrences(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0;COUNT=2",
        "UTC",
        anchor,
        anchor,
        5,
        None,
    )
    .expect("count=2");
    assert_eq!(counted.len(), 2);

    let until_res = next_occurrences(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0;UNTIL=20261202T090000Z",
        "UTC",
        anchor,
        anchor,
        5,
        None,
    )
    .expect("until");
    assert_eq!(until_res.len(), 2);

    // Local time and DST (§6.1):
    // 1. Spring forward in America/New_York (2026-03-08: 02:00 EST jumps to 03:00 EDT):
    //    a 02:30 rule on the change day fires at 03:30 EDT == 07:30 UTC (RFC 5545 §3.3.5).
    let spring_anchor = Utc
        .with_ymd_and_hms(2026, 3, 7, 12, 0, 0)
        .single()
        .expect("mar 7")
        .timestamp_millis();
    let spring_due = next_due_time(
        "FREQ=DAILY;BYHOUR=2;BYMINUTE=30",
        "America/New_York",
        spring_anchor,
        spring_anchor,
        None,
    )
    .expect("spring forward due");
    assert_eq!(
        spring_due,
        Some(
            Utc.with_ymd_and_hms(2026, 3, 8, 7, 30, 0)
                .single()
                .expect("03:30 EDT == 07:30 UTC")
                .timestamp_millis()
        )
    );

    // Spring-forward deduplication: BYHOUR=2,3;BYMINUTE=30 on 2026-03-08 maps both civil 02:30 and
    // 03:30 to 07:30 UTC; must emit 07:30 UTC once and not double-count COUNT=2.
    let spring_dedup = next_occurrences(
        "FREQ=DAILY;BYHOUR=2,3;BYMINUTE=30;COUNT=2",
        "America/New_York",
        spring_anchor,
        spring_anchor,
        5,
        None,
    )
    .expect("spring forward dedup");
    assert_eq!(
        spring_dedup,
        vec![
            Utc.with_ymd_and_hms(2026, 3, 8, 7, 30, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2026, 3, 9, 6, 30, 0)
                .single()
                .unwrap()
                .timestamp_millis(),
        ]
    );

    // 2. Fall back in America/New_York (2026-11-01: 01:00..02:00 repeats):
    //    a 01:30 rule fires once on 2026-11-01 (01:30 EDT == 05:30 UTC), then next on 2026-11-02 (01:30 EST == 06:30 UTC).
    let fall_anchor = Utc
        .with_ymd_and_hms(2026, 10, 31, 12, 0, 0)
        .single()
        .expect("oct 31")
        .timestamp_millis();
    let fall_next2 = next_occurrences(
        "FREQ=DAILY;BYHOUR=1;BYMINUTE=30",
        "America/New_York",
        fall_anchor,
        fall_anchor,
        2,
        None,
    )
    .expect("fall back next 2");
    assert_eq!(
        fall_next2,
        vec![
            Utc.with_ymd_and_hms(2026, 11, 1, 5, 30, 0)
                .single()
                .expect("nov 1 01:30 EDT")
                .timestamp_millis(),
            Utc.with_ymd_and_hms(2026, 11, 2, 6, 30, 0)
                .single()
                .expect("nov 2 01:30 EST")
                .timestamp_millis(),
        ]
    );

    // 3. Machine time zone change between two runs (§6.1):
    //    09:00 local in America/New_York (14:00 UTC in Dec) vs Europe/London (09:00 UTC in Dec).
    let run1_ny = next_due_time(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        "America/New_York",
        anchor,
        anchor,
        None,
    )
    .expect("ny run")
    .expect("ny some");
    assert_eq!(
        run1_ny,
        Utc.with_ymd_and_hms(2026, 12, 1, 14, 0, 0)
            .single()
            .expect("dec 1 14:00 UTC")
            .timestamp_millis()
    );
    let run2_lon = next_due_time(
        "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        "Europe/London",
        anchor,
        run1_ny,
        None,
    )
    .expect("london run")
    .expect("london some");
    assert_eq!(
        run2_lon,
        Utc.with_ymd_and_hms(2026, 12, 2, 9, 0, 0)
            .single()
            .expect("dec 2 09:00 UTC")
            .timestamp_millis()
    );
}

/// The owner and the settings are in the sidecar: unread, nothing is written or moved.
#[test]
fn an_unreadable_sidecar_refuses_every_change_and_the_removal() {
    let tmp = TempDir::new().expect("tempdir");
    let store = AutomationStore::new(tmp.path());
    let id = "hand-edited-000001";
    let (toml, sidecar) = (store.automation_toml_path(id), store.sidecar_toml_path(id));
    fs::create_dir_all(toml.parent().unwrap()).expect("mkdir automation");
    fs::create_dir_all(sidecar.parent().unwrap()).expect("mkdir sidecar");
    fs::write(
        &toml,
        "version = 1\nid = \"hand-edited-000001\"\nkind = \"cron\"\nname = \"Hand edited\"\nprompt = \"hi\"\nstatus = \"ACTIVE\"\nrrule = \"FREQ=DAILY;BYHOUR=7;BYMINUTE=0\"\ncwds = [\"/x\"]\ncreated_at = 1000\nupdated_at = 1000\n",
    )
    .expect("write automation");
    fs::write(
        &sidecar,
        "node = \"node-b\"\nmax_minutes = 45\nnotify = \"always\n",
    )
    .expect("write broken sidecar");
    let bytes = || (fs::read(&toml).ok(), fs::read(&sidecar).ok());
    let before = bytes();

    let loaded = store.load(id).expect("load");
    assert!(!loaded.is_valid());
    let mut file = loaded.file.expect("the automation file is good");
    file.name = "Renamed".to_owned();
    let pause = AutomationPatch {
        status: Some(AutomationStatus::Paused),
        ..AutomationPatch::default()
    };
    let refusals = [
        ("save_file", store.save_file(&file).err()),
        (
            "save_sidecar",
            store.save_sidecar(id, &Sidecar::default()).err(),
        ),
        ("update", store.update(id, &pause, None, 2_000).err()),
        ("remove_to_trash", store.remove_to_trash(id, 2_000).err()),
    ];
    for (change, refused) in refusals {
        let why = refused.map(|err| err.to_string()).unwrap_or_default();
        assert!(why.contains("ragon.toml is invalid"), "{change}: {why:?}");
    }
    assert_eq!(bytes(), before);
}

#[test]
fn sidecar_defaults_invalid_files_import_runs_and_trash() {
    let tmp = TempDir::new().expect("tempdir");
    let store = AutomationStore::new(tmp.path().join("ragon-home"));

    // Default sidecar values when ragon.toml is absent (§3.2).
    let def_sc = Sidecar::default();
    assert_eq!(def_sc.effective_run_in(), RunMode::Worktree);
    assert_eq!(def_sc.effective_catch_up(), CatchUpPolicy::Once);
    assert_eq!(def_sc.effective_catch_up_hours(), DEFAULT_CATCH_UP_HOURS);
    assert_eq!(def_sc.effective_notify(), NotifyPolicy::Findings);
    assert_eq!(def_sc.effective_max_minutes(), DEFAULT_MAX_MINUTES);
    assert!(!def_sc.is_night());

    // max_minutes outside 1..=90 rejected (§3.2, §4.9).
    let bad_sc = Sidecar {
        max_minutes: Some(95),
        ..Sidecar::default()
    };
    assert!(bad_sc.validate().is_err());

    // Night kind sidecar round-trips (§3.2, §4.8).
    let night_sc = Sidecar {
        kind: Some(SidecarKind::Night),
        role: Some(NightRole::Window),
        window_end: Some("07:00".to_owned()),
        ..Sidecar::default()
    };
    let sc_toml = night_sc.to_toml_string().expect("sidecar toml");
    let parsed_sc = Sidecar::parse(&sc_toml).expect("parse sidecar");
    assert_eq!(parsed_sc, night_sc);
    assert!(parsed_sc.is_night());

    // Invalid file on disk (including non-ASCII BYDAY) is surfaced with validation_error and never crashes (§1.3 row 45, §3.1).
    let broken_dir = store.automation_dir("broken-mon-000001");
    fs::create_dir_all(&broken_dir).expect("mkdir broken");
    fs::write(
        broken_dir.join("automation.toml"),
        "version = 1\nid = \"broken-mon-000001\"\nkind = \"cron\"\nname = \"Bad day\"\nprompt = \"hi\"\nstatus = \"ACTIVE\"\nrrule = \"FREQ=WEEKLY;BYDAY=月\"\ncwds = [\"/x\"]\ncreated_at = 1000\nupdated_at = 1000\n",
    )
    .expect("write broken");
    let listed = store.list().expect("list with invalid entry");
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].is_valid());
    assert!(!listed[0].is_active());
    assert!(listed[0].validation_error.is_some());

    // Import from ~/.codex/automations copies as PAUSED, leaves original untouched, is idempotent,
    // and an invalid upstream file (e.g. BYDAY=MON) does not abort importing valid siblings (§6.3, Q3, §1.3 row 45).
    let upstream_home = tmp.path().join("codex-home");
    let up_auto_dir = upstream_home.join("automations").join("imported-000001");
    fs::create_dir_all(&up_auto_dir).expect("mkdir upstream");
    let orig_toml = "version = 1\nid = \"imported-000001\"\nkind = \"cron\"\nname = \"Upstream job\"\nprompt = \"Check status.\"\nstatus = \"ACTIVE\"\nrrule = \"RRULE:FREQ=DAILY;BYHOUR=7;BYMINUTE=0\"\ncwds = [\"/x\"]\ncreated_at = 2000\nupdated_at = 2000\n";
    fs::write(up_auto_dir.join("automation.toml"), orig_toml).expect("write upstream toml");
    fs::write(up_auto_dir.join("memory.md"), "prior note\n").expect("write upstream memory");

    let up_bad_dir = upstream_home.join("automations").join("imported-bad-mon");
    fs::create_dir_all(&up_bad_dir).expect("mkdir upstream bad");
    fs::write(
        up_bad_dir.join("automation.toml"),
        "version = 1\nid = \"imported-bad-mon\"\nkind = \"cron\"\nname = \"Broken upstream\"\nprompt = \"hi\"\nstatus = \"ACTIVE\"\nrrule = \"FREQ=WEEKLY;BYDAY=MON\"\ncwds = [\"/x\"]\ncreated_at = 2000\nupdated_at = 2000\n",
    )
    .expect("write upstream bad toml");

    let first_import = store
        .import_from_upstream(&upstream_home, 3_000)
        .expect("first import");
    assert_eq!(
        first_import,
        vec!["imported-000001".to_owned(), "imported-bad-mon".to_owned(),]
    );
    assert_eq!(
        fs::read_to_string(up_auto_dir.join("automation.toml")).expect("orig intact"),
        orig_toml
    );
    let imported_entry = store.load("imported-000001").expect("load imported");
    assert_eq!(
        imported_entry.file.expect("imported file").status,
        AutomationStatus::Paused
    );
    let imported_bad = store.load("imported-bad-mon").expect("load imported bad");
    assert!(!imported_bad.is_valid());
    assert!(!imported_bad.is_active());
    assert_eq!(
        imported_bad.file.expect("lenient parsed bad").status,
        AutomationStatus::Paused
    );
    assert_eq!(
        fs::read_to_string(store.memory_md_path("imported-000001")).expect("imported memory"),
        "prior note\n"
    );
    let second_import = store
        .import_from_upstream(&upstream_home, 4_000)
        .expect("second import");
    assert!(second_import.is_empty());

    // Run records, after_ms filter, and 90-day pruning with pinned retention (§3.2, §4.4, §4.9).
    let old_unpinned = RunRecord {
        ended_at_ms: Some(1_000_000),
        state: RunState::Done,
        findings: true,
        report_eligible: false,
        final_message: Some("Found 1 regression.".to_owned()),
        ..RunRecord::starting(
            "run-old-unpinned",
            "imported-000001",
            900_000,
            900_100,
            None,
        )
    };
    let mut old_pinned = RunRecord::starting(
        "run-old-pinned",
        "imported-000001",
        950_000,
        950_100,
        Some("node-a".to_owned()),
    );
    old_pinned.ended_at_ms = Some(1_100_000);
    old_pinned.state = RunState::Done;
    old_pinned.pinned = true;

    let now_ms = 1_100_000 + i64::from(RUN_RETENTION_DAYS + 1) * 86_400_000;
    let recent_skip = RunRecord::skipped(
        "run-recent-skip",
        "imported-000001",
        now_ms - 60_000,
        now_ms - 59_000,
        None,
        "benchmark running",
    );
    assert!(recent_skip.archived);

    store.save_run(&old_unpinned).expect("save old unpinned");
    store.save_run(&old_pinned).expect("save old pinned");
    store.save_run(&recent_skip).expect("save recent skip");

    let recent_only = store
        .list_runs(None, Some(now_ms - 120_000))
        .expect("list runs after");
    assert_eq!(recent_only.len(), 1);
    assert_eq!(recent_only[0].run_id, "run-recent-skip");

    let pruned = store.prune_runs(now_ms).expect("prune old runs");
    assert_eq!(pruned, 1);
    assert!(
        store
            .load_run("imported-000001", "run-old-unpinned")
            .is_err()
    );
    assert!(store.load_run("imported-000001", "run-old-pinned").is_ok());

    // Scheduler state round-trip (§3.2).
    let mut sched = SchedulerState {
        last_tick_ms: Some(now_ms),
        next_due_ms: BTreeMap::new(),
    };
    sched
        .next_due_ms
        .insert("imported-000001".to_owned(), Some(now_ms + 3_600_000));
    store
        .save_scheduler_state(&sched)
        .expect("save scheduler.json");
    assert_eq!(
        store.load_scheduler_state().expect("load scheduler.json"),
        sched
    );

    // Findings & automation_info helpers (§1.3 row 40, §4.4 step 8, §4.9).
    assert!(!has_findings(false, ""));
    assert!(!has_findings(false, "Checked everything.\nNO_FINDINGS\n"));
    assert!(has_findings(true, "NO_FINDINGS"));
    assert!(has_findings(false, "Found broken link in docs."));

    let mem_path = store
        .ensure_memory_file("imported-000001")
        .expect("ensure memory");
    let info_text = format_automation_info(&AutomationInfo {
        automation_id: "imported-000001",
        name: "Upstream job",
        run_id: "run-1",
        scheduled_time_iso: "2026-12-03T07:00:00Z",
        memory_path: &mem_path,
        memory_bytes: MEMORY_WARN_BYTES + 10,
    });
    assert!(info_text.contains("imported-000001"));
    assert!(info_text.contains("NO_FINDINGS"));
    assert!(info_text.contains("memory.md"));

    let gen_run_id = make_run_id(now_ms);
    validate_automation_id(&gen_run_id).expect("generated run id is valid");
    let found_pinned = store
        .find_run("run-old-pinned")
        .expect("find run by run_id alone");
    assert_eq!(found_pinned.automation_id, "imported-000001");

    // Trash removal moves both folders and prunes after 30 days (§3.2).
    let trash_entry = store
        .remove_to_trash("imported-000001", now_ms)
        .expect("remove to trash");
    assert!(trash_entry.exists());
    assert!(store.load("imported-000001").is_err());
    assert_eq!(
        store.prune_trash(now_ms + 86_400_000).expect("keep <30d"),
        0
    );
    let after_31d = now_ms + i64::from(TRASH_RETENTION_DAYS + 1) * 86_400_000;
    assert_eq!(store.prune_trash(after_31d).expect("prune >30d"), 1);
    assert!(!trash_entry.exists());
}

#[test]
fn night_sidecar_validation_anchor_and_local_date_helpers() {
    use ragon_automations::{local_date_iso, resolve_anchor_ms};

    for bad in [
        Sidecar {
            window_end: Some("25:00".to_owned()),
            ..Sidecar::default()
        },
        Sidecar {
            window_end: Some("7:00".to_owned()),
            ..Sidecar::default()
        },
        Sidecar {
            best_of: Some(0),
            ..Sidecar::default()
        },
        Sidecar {
            anchor: Some("not-a-date".to_owned()),
            ..Sidecar::default()
        },
        Sidecar {
            last_queued: Some("2026-02-30".to_owned()),
            ..Sidecar::default()
        },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }

    let valid = Sidecar {
        kind: Some(SidecarKind::Night),
        role: Some(NightRole::Template),
        test: Some("pytest -q".to_owned()),
        best_of: Some(3),
        anchor: Some("2026-12-05".to_owned()),
        last_queued: Some("2026-12-02".to_owned()),
        ..Sidecar::default()
    };
    valid.validate().expect("valid night template sidecar");

    let dec5_utc = Utc
        .with_ymd_and_hms(2026, 12, 5, 0, 0, 0)
        .single()
        .expect("dec5")
        .timestamp_millis();
    assert_eq!(
        resolve_anchor_ms(&valid, "UTC", dec5_utc + 123_456).expect("date anchor"),
        dec5_utc
    );

    let night_no_anchor = Sidecar {
        kind: Some(SidecarKind::Night),
        role: Some(NightRole::Window),
        window_end: Some("07:00".to_owned()),
        ..Sidecar::default()
    };
    assert_eq!(
        resolve_anchor_ms(&night_no_anchor, "UTC", dec5_utc + 47_321).expect("minute truncated"),
        dec5_utc
    );
    assert_eq!(
        resolve_anchor_ms(&Sidecar::default(), "UTC", dec5_utc + 47_321).expect("plain"),
        dec5_utc + 47_321
    );
    assert_eq!(
        local_date_iso(dec5_utc + 23 * 3_600_000, "+02:00").expect("local date"),
        "2026-12-06"
    );
}

#[test]
fn heartbeat_target_thread_envelope_floor_and_no_findings_vectors() {
    // Matches upstream `history/src/heartbeat_tests.rs` exact byte preservation.
    let instructions = "\n  Monitor only.\n\n";
    let envelope = format_heartbeat_envelope("monitor", "2026-09-23T00:00:00Z", instructions)
        .expect("upstream vector envelope");
    assert_eq!(
        envelope,
        format!(
            "<heartbeat>\n  <automation_id>monitor</automation_id>\n  <current_time_iso>2026-09-23T00:00:00Z</current_time_iso>\n  <instructions>\n{instructions}\n  </instructions>\n</heartbeat>\n"
        )
    );

    // Invalid target_thread_id shapes (path traversal, remote URI, whitespace/control, >128 chars) are refused.
    for bad_tid in [
        "",
        "   ",
        " thr-1",
        "thr-1\n",
        "../other-thread",
        "a/b",
        "a\\b",
        ".",
        "..",
        "remote://node-b/thr-1",
        &"t".repeat(129),
    ] {
        let res = AutomationFile::new(
            AutomationCreate {
                id: Some("hb-bad".to_owned()),
                kind: AutomationKind::Heartbeat,
                name: "Bad target".to_owned(),
                prompt: "Check thread.".to_owned(),
                status: AutomationStatus::Active,
                rrule: "FREQ=MINUTELY;INTERVAL=5".to_owned(),
                cwds: Vec::new(),
                model: None,
                reasoning_effort: None,
                target_thread_id: Some(bad_tid.to_owned()),
                destination: Some("thread".to_owned()),
                extra: BTreeMap::new(),
            },
            1_764_000_000_000,
        );
        assert!(res.is_err(), "expected invalid target_thread_id {bad_tid:?}");
    }

    // 1-minute upstream RRULE is accepted in the file and raised to the 5-minute floor on Ragon (Q5, §4.9).
    let anchor = Utc
        .with_ymd_and_hms(2026, 12, 6, 10, 0, 0)
        .single()
        .expect("anchor")
        .timestamp_millis();
    let due = next_occurrences(
        "RRULE:FREQ=MINUTELY;INTERVAL=1",
        "UTC",
        anchor,
        anchor,
        3,
        Some(DEFAULT_HEARTBEAT_FLOOR_MINUTES),
    )
    .expect("5-min floor occurrences");
    assert_eq!(
        due,
        vec![anchor + 5 * 60_000, anchor + 10 * 60_000, anchor + 15 * 60_000]
    );

    // NO_FINDINGS sentinel rules (§4.4 step 8).
    assert!(!has_findings(false, ""));
    assert!(!has_findings(false, "NO_FINDINGS"));
    assert!(!has_findings(false, "Checked queue; all clear.\nNO_FINDINGS\n"));
    assert!(has_findings(true, "NO_FINDINGS"));
    assert!(has_findings(false, "NO_FINDINGS_EXTRA"));
    assert!(has_findings(false, "NO_FINDINGS\nActually found an error."));
}

/// Vectors on which the runner still differs from the preview. It refuses a `DTSTART` line, and it
/// keeps the seconds of the creation time, which the preview drops.
const RUNNER_DIFFERS: [&str; 5] = [
    "rfc5545_daily_count_10",
    "rfc5545_weekly_interval_2_mo_we_fr_until",
    "hourly_interval_2_expand_byminute_non_aligned_anchor",
    "daily_count_3_created_after_slot_with_seconds",
    "explicit_dtstart_with_tzid",
];

#[test]
#[ignore = "bug #5869: the scheduler still inherits seconds in an hourly BYMINUTE expansion"]
fn hourly_byminute_expansion_matches_the_preview() {
    // The desktop preview asserts this same vector against expected_utc.
    let doc: serde_json::Value = serde_json::from_str(include_str!(
        "../../vectors/automations/rrule_vectors.json"
    ))
    .expect("shared recurrence vectors");
    let vector = doc["vectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "hourly_interval_2_expand_byminute_non_aligned_anchor")
        .expect("hourly expansion vector");
    let millis = |value: &serde_json::Value| {
        chrono::DateTime::parse_from_rfc3339(value.as_str().unwrap())
            .unwrap()
            .timestamp_millis()
    };
    let rule = vector["rrule"].as_str().unwrap();
    let zone = vector["timezone"].as_str().unwrap();
    let created = millis(&vector["created_at"]);
    let after = millis(&vector["after"]);
    let expected: Vec<_> = vector["expected_utc"]
        .as_array()
        .unwrap()
        .iter()
        .map(millis)
        .collect();
    let limit = vector["limit"].as_u64().unwrap() as usize;

    // As in the original desktop regression, both explicit seconds rules already agree.
    for seconds in [0, 27] {
        let explicit = format!("{rule};BYSECOND={seconds}");
        assert_eq!(
            next_occurrences(&explicit, zone, created, after, limit, None).unwrap(),
            expected
        );
    }
    assert_eq!(
        next_occurrences(rule, zone, created, after, limit, None).unwrap(),
        expected
    );

    // A stored cursor after the old first occurrence must not replay that occurrence.
    let old_first_due = expected[0] + created.rem_euclid(60_000);
    assert_eq!(
        next_occurrences(rule, zone, created, old_first_due, limit - 1, None).unwrap(),
        expected[1..]
    );
}

/// The vectors that the preview of the Scheduled form is tested against (`desktop/ui/src/rrule.ts`):
/// a rule must run when its preview said it would.
#[test]
fn the_shared_rrule_vectors_match_the_runner() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../vectors/automations/rrule_vectors.json"
    );
    let doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).expect("vector file")).expect("json");
    let millis = |value: &serde_json::Value| {
        chrono::DateTime::parse_from_rfc3339(value.as_str().expect("time"))
            .expect("RFC 3339")
            .timestamp_millis()
    };
    let run = |vector: &serde_json::Value, limit: usize| {
        next_occurrences(
            vector["rrule"].as_str().expect("rrule"),
            vector["timezone"].as_str().expect("timezone"),
            millis(&vector["created_at"]),
            millis(&vector["after"]),
            limit,
            vector["floor_minutes"].as_u64().map(|floor| floor as u32),
        )
    };
    let vectors = doc["vectors"].as_array().expect("vectors");
    assert!(vectors.len() >= 30);
    let (mut differs, mut wrong) = (Vec::new(), Vec::new());
    for vector in vectors {
        let expected: Vec<i64> = vector["expected_utc"]
            .as_array()
            .expect("expected_utc")
            .iter()
            .map(millis)
            .collect();
        let limit = vector["limit"].as_u64().expect("limit") as usize;
        let name = vector["name"].as_str().expect("name");
        match run(vector, limit) {
            Ok(got) if got == expected => {}
            _ if RUNNER_DIFFERS.contains(&name) => differs.push(name),
            other => wrong.push(format!("{name}: {other:?}, not {expected:?}")),
        }
    }
    for vector in doc["invalid"].as_array().expect("invalid") {
        if let Ok(got) = run(vector, 5) {
            wrong.push(format!("{}: accepted, {got:?}", vector["name"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(
        differs, RUNNER_DIFFERS,
        "a listed vector now matches: take it off the list"
    );
}

/// One turn of a chat has one answerer: the heartbeat's run or a person's client, whoever claims it
/// first (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §5).
#[test]
fn a_turn_is_claimed_by_the_run_or_by_a_person_never_by_both() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    fs::create_dir_all(store.automation_dir("beat")).unwrap();
    let fresh = |id: &str| {
        let run = RunRecord::starting(id, "beat", 1, 1, None);
        store.save_run(&run).unwrap();
        run
    };

    // The person first: the run is refused, and no older copy of its record undoes that.
    let mut run = fresh("run-1");
    assert!(store.claim_turn_for_person("beat", "run-1", "t1").unwrap());
    assert!(store.claim_turn_for_person("beat", "run-1", "t1").unwrap(), "a second tab");
    run.state = RunState::Running;
    store.save_run(&run).unwrap();
    assert!(!store.claim_turn(&mut run, "t1").unwrap());
    assert_eq!(run.turn_id, None);
    let saved = store.load_run("beat", "run-1").unwrap();
    assert_eq!((saved.turn_id, saved.state), (None, RunState::Running));
    assert!(saved.person_turns.keys().eq(["t1"]));
    // Another turn is still the run's to claim.
    assert!(store.claim_turn(&mut run, "t2").unwrap());

    // The run first: the person is refused, also after an older copy was saved.
    let (mut run, older) = (fresh("run-2"), fresh("run-2"));
    assert!(store.claim_turn(&mut run, "t1").unwrap());
    store.save_run(&older).unwrap();
    assert!(!store.claim_turn_for_person("beat", "run-2", "t1").unwrap());
    assert!(store.claim_turn_for_person("beat", "run-2", "t9").unwrap());
    assert_eq!(store.load_run("beat", "run-2").unwrap().turn_id.as_deref(), Some("t1"));

    // Both at the same moment.
    for n in 0..50 {
        let id = format!("race-{n}");
        let mut run = fresh(&id);
        let start = std::sync::Barrier::new(2);
        let (person, heartbeat) = std::thread::scope(|scope| {
            let person = scope.spawn(|| {
                start.wait();
                store.claim_turn_for_person("beat", &id, "t1").unwrap()
            });
            start.wait();
            let heartbeat = store.claim_turn(&mut run, "t1").unwrap();
            (person.join().unwrap(), heartbeat)
        });
        assert!(person != heartbeat, "{id}: person {person}, heartbeat {heartbeat}");
    }
}

/// A claim whose request reached nobody is taken back in the step that wrote it; any other stays.
#[test]
fn a_persons_claim_is_taken_back_only_when_its_own_delivery_failed() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    fs::create_dir_all(store.automation_dir("beat")).unwrap();
    let fresh = |id: &str| {
        let run = RunRecord::starting(id, "beat", 1, 1, None);
        store.save_run(&run).unwrap();
        run
    };
    let give = |runs: &[(&str, &str)], token: &str, got: bool| {
        store.give_turn_to_person(runs, "t1", token, || got).unwrap()
    };

    // Nobody got it: every run may claim the turn, and an older copy does not bring the claim back.
    let (_, _) = (fresh("run-1"), fresh("run-2"));
    let both = [("beat", "run-1"), ("beat", "run-2")];
    let mut copy = None;
    let given = store.give_turn_to_person(&both, "t1", "a", || {
        copy = Some(store.load_run("beat", "run-1").unwrap());
        false
    });
    assert!(!given.unwrap());
    let mut copy = copy.unwrap();
    assert!(copy.person_turns.contains_key("t1"), "claimed before the delivery");
    store.save_run(&copy).unwrap();
    assert!(store.claim_turn(&mut copy, "t1").unwrap());
    assert!(store.claim_turn(&mut store.load_run("beat", "run-2").unwrap(), "t1").unwrap());

    // Another client got it before: its claim outlives the delivery that failed.
    let mut run = fresh("run-3");
    assert!(give(&[("beat", "run-3")], "a", true));
    assert!(!give(&[("beat", "run-3")], "b", false));
    assert!(!store.claim_turn(&mut run, "t1").unwrap());

    // Another client took the claim during the delivery, past a lock that kept nobody out.
    let mut run = fresh("run-4");
    let path = store.run_record_path("beat", "run-4");
    let given = store.give_turn_to_person(&[("beat", "run-4")], "t1", "a", || {
        let mut taken = store.load_run("beat", "run-4").unwrap();
        taken.person_turns.insert("t1".to_owned(), "b".to_owned());
        fs::write(&path, serde_json::to_vec(&taken).unwrap()).unwrap();
        false
    });
    assert!(!given.unwrap());
    assert!(!store.claim_turn(&mut run, "t1").unwrap());

    // One of the runs has the turn: nothing is delivered and nothing stays claimed.
    let (_, mut owner) = (fresh("run-5"), fresh("run-6"));
    assert!(store.claim_turn(&mut owner, "t1").unwrap());
    let runs = [("beat", "run-5"), ("beat", "run-6")];
    assert!(!store.give_turn_to_person(&runs, "t1", "a", || panic!("delivered")).unwrap());
    assert!(store.load_run("beat", "run-5").unwrap().person_turns.is_empty());
}

/// The run that comes while the delivery fails waits for the outcome instead of being refused.
#[test]
fn a_run_never_sees_a_persons_claim_that_is_taken_back() {
    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    fs::create_dir_all(store.automation_dir("beat")).unwrap();
    let mut run = RunRecord::starting("run-1", "beat", 1, 1, None);
    store.save_run(&run).unwrap();
    let (store, run) = (&store, &mut run);
    std::thread::scope(|scope| {
        let mut runner = None;
        let given = store.give_turn_to_person(&[("beat", "run-1")], "t1", "a", || {
            runner = Some(scope.spawn(move || store.claim_turn(run, "t1").unwrap()));
            std::thread::sleep(std::time::Duration::from_millis(200));
            false
        });
        assert!(!given.unwrap());
        assert!(runner.unwrap().join().unwrap());
    });
}

#[test]
fn au4_attempts_default_to_one_unless_best_of_is_set() {
    let plain = Sidecar::default();
    assert!(Sidecar::parse("best_of = 33").is_err());
    assert!(Sidecar::parse("best_of = 32").is_ok());
    assert_eq!(plain.effective_attempts(), 1);
    assert_eq!(Sidecar { best_of: Some(4), ..plain.clone() }.effective_attempts(), 4);
}

/// The child of the next test: takes the store's lock, says so and keeps it until it is killed.
#[test]
#[ignore = "started by a_second_process_waits_for_the_lock_and_a_killed_holder_leaves_none"]
fn lock_holder_process() {
    let home = std::path::PathBuf::from(std::env::var_os("RAGON_TEST_LOCK_HOME").unwrap());
    let store = AutomationStore::new(&home);
    let _ = store.give_turn_to_person(&[("beat", "run-1")], "t1", "a", || {
        fs::write(home.join("held"), "").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(60));
        true
    });
}

#[test]
fn a_second_process_waits_for_the_lock_and_a_killed_holder_leaves_none() {
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};

    let dir = TempDir::new().unwrap();
    let store = AutomationStore::new(dir.path());
    fs::create_dir_all(store.automation_dir("beat")).unwrap();
    let mut run = RunRecord::starting("run-1", "beat", 1, 1, None);
    store.save_run(&run).unwrap();
    let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "lock_holder_process", "--ignored"])
        .env("RAGON_TEST_LOCK_HOME", dir.path())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !dir.path().join("held").exists() && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let held = dir.path().join("held").exists();

    let (claimed, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || claimed.send(store.claim_turn(&mut run, "t2").unwrap()));
    let while_held = outcome.recv_timeout(Duration::from_millis(500));
    holder.kill().unwrap();
    holder.wait().unwrap();
    assert!(held, "the other process never took the lock");
    assert_eq!(while_held, Err(RecvTimeoutError::Timeout), "the lock kept nobody out");
    assert_eq!(outcome.recv_timeout(Duration::from_secs(30)), Ok(true), "the lock outlived its holder");
}

#[test]
fn monthly_ordinal_weekday_intersects_negative_month_days() {
    let ms = |y, mo, d, h| Utc.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap().timestamp_millis();
    let anchor = ms(2025, 1, 1, 0);
    let next = |rule: &str, after| next_due_time(rule, "UTC", anchor, after, None).unwrap();

    // -1 and -8 are 24 and 31 January 2025; only the 31st is the month's last Friday.
    let monthly = "FREQ=MONTHLY;BYMONTHDAY=-1,-8;BYDAY=-1FR;BYHOUR=9;BYMINUTE=0";
    assert_eq!(next(monthly, anchor), Some(ms(2025, 1, 31, 9)));
    assert_eq!(next(monthly, ms(2025, 1, 31, 9)), Some(ms(2025, 2, 28, 9)));

    // A yearly rule without BYMONTH counts the weekday in the year (RFC 5545): 2025 and 2026 end
    // on a last Friday that is neither of these month days.
    let yearly = "FREQ=YEARLY;BYMONTHDAY=-1,-8;BYDAY=-1FR;BYHOUR=9;BYMINUTE=0";
    assert_eq!(next(yearly, anchor), Some(ms(2027, 12, 31, 9)));
}

#[test]
fn next_due_for_counted_minutely_rule_beyond_initial_scan() {
    let ms = |h, m, s| Utc.with_ymd_and_hms(2025, 1, 1, h, m, s).unwrap().timestamp_millis();
    let rule = "FREQ=MINUTELY;INTERVAL=5;COUNT=100";
    let next = |after| next_due_time(rule, "UTC", ms(0, 0, 0), after, None).unwrap();
    assert_eq!(next(ms(3, 0, 0)), Some(ms(3, 5, 0)));
    // The hundredth time is 08:15.
    assert_eq!(next(ms(8, 10, 0)), Some(ms(8, 15, 0)));
    assert_eq!(next(ms(8, 15, 0)), None);

    // Rounded to the minute, the first grid point lies before the anchor and is not counted.
    let rounded = "FREQ=MINUTELY;INTERVAL=5;COUNT=100;BYSECOND=0";
    let next = |after| next_due_time(rounded, "UTC", ms(0, 0, 30), after, None).unwrap();
    assert_eq!(next(ms(8, 15, 0)), Some(ms(8, 20, 0)));
    assert_eq!(next(ms(8, 20, 0)), None);
}
