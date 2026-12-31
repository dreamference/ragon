//! What post-processing a converted store holds in memory. The supervisor runs it outside the
//! indexers' memory cap, so it must not grow with the index.
//!
//! One test, in a file of its own: the counters below are the whole process's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// The system's allocator, counting the bytes in use and their highest value.
struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(live, Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        System.dealloc(at, layout)
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

const DOCUMENTS: usize = 80;
const SYMBOLS_EACH: usize = 500;
/// Less than any one of these alone: the symbols' names, the relationships, the `.scip` file.
const BOUND: usize = 8 << 20;

fn symbol(n: usize) -> String {
    format!("scip-rust cargo pkg 0.1.0 {}/S{n}#", "module".repeat(50))
}

/// A length-delimited protobuf field.
fn field(number: u8, bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![(number << 3) | 2];
    let mut len = bytes.len();
    while len > 0x7f {
        out.push(len as u8 | 0x80);
        len >>= 7;
    }
    out.push(len as u8);
    out.extend_from_slice(bytes);
    out
}

#[test]
#[should_panic(expected = "post-processing held")] // bug #6746
fn postprocess_does_not_hold_the_index_or_its_symbols_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let (db, scip) = (dir.path().join("index.db"), dir.path().join("index.scip"));
    let stores = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/fixtures/code_index/stores"
    );
    std::fs::copy(format!("{stores}/geom.db"), &db).unwrap();
    let mut conn = rusqlite::Connection::open(&db).unwrap();
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    let tx = conn.transaction().unwrap();
    tx.execute("DELETE FROM global_symbols", []).unwrap();
    let mut file = std::fs::File::create(&scip).unwrap();
    for document in 0..DOCUMENTS {
        let mut symbols = Vec::new();
        for n in document * SYMBOLS_EACH..(document + 1) * SYMBOLS_EACH {
            tx.execute(
                "INSERT INTO global_symbols (id, symbol) VALUES (?1, ?2)",
                rusqlite::params![n as i64, symbol(n)],
            )
            .unwrap();
            // SymbolInformation { symbol = 1, relationships = 4 { symbol = 1, is_implementation = 3 } }
            let mut relationship = field(1, symbol(n + 1).as_bytes());
            relationship.extend([3 << 3, 1]);
            let mut info = field(1, symbol(n).as_bytes());
            info.extend(field(4, &relationship));
            symbols.extend(field(3, &info));
        }
        file.write_all(&field(2, &symbols)).unwrap();
    }
    // Index.external_symbols, the last field: one symbol the store has and one it has not.
    for (from, to) in [(0, 2), (DOCUMENTS * SYMBOLS_EACH, 0)] {
        let mut info = field(1, symbol(from).as_bytes());
        info.extend(field(4, &field(1, symbol(to).as_bytes())));
        file.write_all(&field(3, &info)).unwrap();
    }
    tx.commit().unwrap();
    drop((conn, file));
    let size = std::fs::metadata(&scip).unwrap().len() as usize;
    assert!(size > 3 * BOUND, "the index is only {size} bytes");

    // SQLite allocates for itself: its own count is added, so nothing hides there.
    unsafe { rusqlite::ffi::sqlite3_memory_highwater(1) };
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    ragon_code::scip_store::postprocess(&db, &scip).unwrap();
    let held = PEAK.load(Relaxed) - before
        + unsafe { rusqlite::ffi::sqlite3_memory_highwater(0) } as usize;

    let conn = rusqlite::Connection::open(&db).unwrap();
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, usize>(0)).unwrap();
    let all = DOCUMENTS * SYMBOLS_EACH;
    assert_eq!(
        count("SELECT count(*) FROM ragon_names WHERE name = 'S' || symbol_id"),
        all
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM ragon_relationships r JOIN global_symbols g ON g.symbol = r.target
             WHERE g.id = r.symbol_id + 1 AND is_implementation AND NOT is_reference"
        ),
        all - 1 // the last one's target is not in the store
    );
    assert_eq!(count("SELECT count(*) FROM ragon_relationships"), all + 1);
    println!("post-processing a {size}-byte index held {held} bytes");
    assert!(
        held < BOUND,
        "post-processing held {held} bytes for a {size}-byte index"
    );
}
