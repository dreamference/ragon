use super::*;

const DAY: i64 = 86_400;
const T0: i64 = 1_800_000_000;
const LARGE: Option<u64> = Some(1 << 40);

/// A thousandth of the real limits, so that a week of a few nodes is more than fits.
const SMALL: Limits = Limits {
    folder: 10_000_000,
    others: 6_000_000,
    own: 4_000_000,
    log: 1_000_000,
    disk_free: 1 << 30,
};

fn rows(at: i64, nodes: usize) -> Vec<Row> {
    (0..nodes)
        .map(|n| Row {
            node: format!("node-{n}"),
            at,
            health: Health::Healthy,
            values: format!("[{at}.5,{n},0,1,null,null,3,8589934592,0,0.25,0.5,1048576]"),
        })
        .collect()
}

fn bytes(dir: &Path) -> u64 {
    let (own, others) = folder_bytes(dir).unwrap();
    own + others
}

/// A week of rounds and one more. Returns the most the folder ever held.
fn a_week(history: &mut History, dir: &Path, free: impl Fn(i64) -> Option<u64>) -> u64 {
    let mut most = 0;
    // Six nodes are asked every 20 s; ten rounds are one save, to be done in seconds.
    for save in 0..=7 * DAY / 200 {
        let at = T0 + save * 200;
        let save: Vec<Row> = (0..10).flat_map(|n| rows(at + n * 20, 6)).collect();
        history.record(at, &save, free(at)).unwrap();
        most = most.max(bytes(dir));
    }
    most
}

#[test]
fn a_week_and_one_round_keep_the_cap_and_the_horizon_says_what_went() {
    let dir = tempfile::tempdir().unwrap();
    // The monitor's own files take their whole share.
    std::fs::write(dir.path().join("monitor.sqlite"), vec![0; 6_000_000]).unwrap();
    let mut history = History::with_limits(dir.path(), SMALL).unwrap();
    // The disk is nearly full in the middle of the week.
    let pressed = T0 + 2 * DAY..T0 + 4 * DAY;
    let most = a_week(&mut history, dir.path(), |at| {
        if pressed.contains(&at) {
            Some(1)
        } else {
            LARGE
        }
    });
    assert!(most <= SMALL.folder, "{most}");
    assert!(
        most > SMALL.folder / 2,
        "the replay reaches the limit: {most}"
    );
    let horizon = history.horizon("node-0").unwrap().unwrap();
    let last = T0 + 7 * DAY;
    assert!(horizon > last - KEEP_SECS, "the oldest went early");
    assert!(horizon < last - 3600, "and only they: {}", last - horizon);
    assert_eq!(history.horizon("node-9").unwrap(), None);
}

#[test]
fn with_room_a_week_is_kept_and_the_round_after_it_drops_the_oldest() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path()).unwrap();
    for hour in 0..=7 * 24 {
        let at = T0 + hour * 3600;
        history.record(at, &rows(at, 1), LARGE).unwrap();
    }
    assert_eq!(history.horizon("node-0").unwrap(), Some(T0));
    let next = T0 + KEEP_SECS + 20;
    history.record(next, &rows(next, 1), LARGE).unwrap();
    assert_eq!(history.horizon("node-0").unwrap(), Some(T0 + 3600));
}

#[test]
fn on_a_nearly_full_disk_the_database_does_not_grow() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::with_limits(dir.path(), SMALL).unwrap();
    for n in 0..500 {
        history
            .record(T0 + n * 20, &rows(T0 + n * 20, 6), LARGE)
            .unwrap();
    }
    let pages = history.pages("page_count").unwrap();
    for n in 500..1500 {
        let at = T0 + n * 20;
        history
            .record(at, &rows(at, 6), Some(SMALL.disk_free - 1))
            .unwrap();
        assert!(history.pages("page_count").unwrap() <= pages);
    }
    let newest: i64 = history
        .conn
        .query_row("SELECT MAX(ts) FROM rounds", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        newest,
        T0 + 1499 * 20,
        "new rounds take the place of old ones"
    );
}

#[test]
fn a_reader_that_stays_stops_the_writes_and_not_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::with_limits(dir.path(), SMALL).unwrap();
    history.conn.busy_timeout(Duration::ZERO).unwrap();
    history.record(T0, &rows(T0, 6), LARGE).unwrap();
    let reader = Connection::open(dir.path().join(FILE)).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let count: i64 = reader
        .query_row("SELECT COUNT(*) FROM rounds", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 6);
    let mut refused = None;
    for n in 1..3_000 {
        let at = T0 + n * 200;
        let save: Vec<Row> = (0..10).flat_map(|n| rows(at + n * 20, 6)).collect();
        if let Err(error) = history.record(at, &save, LARGE) {
            refused.get_or_insert((n, error.kind()));
        }
        assert!(bytes(dir.path()) <= SMALL.own);
    }
    let (_, kind) = refused.expect("the log reaches its limit");
    assert_eq!(kind, io::ErrorKind::ResourceBusy);
    reader.execute_batch("COMMIT").unwrap();
    let at = T0 + 3_000 * 200;
    history.record(at, &rows(at, 6), LARGE).unwrap();
    assert!(bytes(dir.path()) <= SMALL.own);
}

#[test]
fn a_reader_that_stays_while_rows_expire_does_not_let_the_log_pass_its_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::with_limits(dir.path(), SMALL).unwrap();
    history.conn.busy_timeout(Duration::ZERO).unwrap();
    for n in 0..3_000 {
        let at = T0 + n * 20;
        history.record(at, &rows(at, 6), LARGE).unwrap();
    }
    let reader = Connection::open(dir.path().join(FILE)).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let count = "SELECT COUNT(*) FROM rounds";
    let count = |conn: &Connection| conn.query_row(count, [], |row| row.get::<_, i64>(0));
    assert_eq!(count(&reader).unwrap(), 18_000);
    let log = dir.path().join(format!("{FILE}-wal"));
    let mut refused = 0;
    // Each save finds one more round that is too old.
    for n in 1..3_000 {
        let at = T0 + KEEP_SECS + n * 20;
        if let Err(error) = history.record(at, &rows(at, 6), LARGE) {
            assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
            refused += 1;
        }
        let log = std::fs::metadata(&log).unwrap().len();
        assert!(log <= SMALL.log, "{log} after {n} saves");
    }
    assert!(refused > 0);
    reader.execute_batch("COMMIT").unwrap();
    let at = T0 + KEEP_SECS + 3_000 * 20;
    history.record(at, &rows(at, 6), LARGE).unwrap();
    assert!(history.horizon("node-0").unwrap().unwrap() >= at - KEEP_SECS);
}

#[test]
fn when_the_other_files_grow_the_history_gives_its_room_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::with_limits(dir.path(), SMALL).unwrap();
    for n in 0..4000 {
        history
            .record(T0 + n * 20, &rows(T0 + n * 20, 6), LARGE)
            .unwrap();
    }
    let before = folder_bytes(dir.path()).unwrap().0;
    let others = vec![0; 8_000_000];
    std::fs::write(dir.path().join("monitor.sqlite"), others).unwrap();
    history
        .record(T0 + 80_020, &rows(T0 + 80_020, 6), LARGE)
        .unwrap();
    let after = bytes(dir.path());
    assert!(
        after <= SMALL.folder,
        "{after}, was {before} without the others"
    );
    assert!(history.horizon("node-0").unwrap().unwrap() > T0);
}

/// The size of a week of the largest fleet, from the real row. Slow to write in full, so one day of
/// it is measured.
#[test]
fn the_largest_fleet_fits_its_share_for_the_week() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = History::open(dir.path()).unwrap();
    for n in 0..288 {
        let at = T0 + n * 300;
        history.record(at, &rows(at, 50), LARGE).unwrap();
    }
    let page = history.page * history.pages("page_count").unwrap();
    // Fifty nodes are asked every 30 s: ten times these rounds, seven days.
    let week = page * 10 * 7;
    assert!(week < LIMITS.own - 2 * LIMITS.log, "{week}");
}
